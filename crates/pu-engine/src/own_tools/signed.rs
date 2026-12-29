//! Questions that the person answers on their phone with a signature
//! (HAND-5.3): thirdhand on Windows, where it can't tell whether an answer in
//! a chat is the person's. thirdhand writes the question, the phone signs the
//! answer, and thirdhand checks that. The daemon only carries both. The
//! contract is part 7 of `docs/questions.md` in thirdhand.
//!
//! No agent gets such a question, and “Never ask me” doesn't answer it.

use std::collections::VecDeque;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use base64::Engine as _;
use base64::prelude::BASE64_URL_SAFE_NO_PAD as BASE64;
use pu_core::protocol::PhoneSaid;
use ring::signature::{ECDSA_P256_SHA256_FIXED, UnparsedPublicKey};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::{Digest as _, Sha256};
use tokio::sync::{mpsc, oneshot, watch};

/// What a client can do that has this. Only a connection that belongs to one
/// chat names it.
pub(super) const SIGNS: &str = "dev.purepoint/signed-question";
/// In the `_meta` of a question: the question itself, as it was signed for.
const QUESTION: &str = "dev.thirdhand/question";
/// Beside it: the phones that can answer.
const KEYS: &str = "dev.thirdhand/keys";
/// In the `_meta` of an answer.
const SIGNED: &str = "dev.thirdhand/signed";
/// The same, for a question that is over.
const ENDED: &str = "dev.thirdhand/ended";
/// In the `data` of an error: it took this for no answer, and the question is
/// still open.
const REFUSED: &str = "dev.thirdhand/refused";
/// Says that one is.
pub(super) const ENDED_NOW: &str = "notifications/dev.thirdhand/ended";

/// The most bytes a question has.
const LONGEST: usize = 16_384;
/// The most phones that one computer takes answers from.
const MOST_KEYS: usize = 16;
/// The longest ID of a question that is remembered as over.
const LONGEST_ID: usize = 100;
/// How many of them.
const MOST_OVER: usize = 16;
/// What comes before the question and the answer in what a phone signs.
const SIGNS_FOR: &[u8] = b"dev.thirdhand/answer/1\0";
/// thirdhand ends it after 10 minutes. This is for one that never does.
const AT_MOST: Duration = Duration::from_secs(10 * 60 + 15);

/// One on its way to the person's phones.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Question {
    /// The entry whose server asks.
    pub entry: String,
    /// thirdhand's name for it.
    id: String,
    /// As it came, in base64url. Nobody writes it anew.
    pub text: String,
    /// The IDs of the phones' keys.
    pub keys: Vec<String>,
    offers: Vec<String>,
    hash: [u8; 32],
}

/// A phone's answer: `allow`, its public key and its signature for that.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Yes {
    allow: String,
    key: String,
    signature: String,
}

/// What came of a question.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Said {
    Yes(Yes),
    No,
    /// It can't be answered here any more, or never could.
    Nobody,
}

impl From<Said> for PhoneSaid {
    fn from(said: Said) -> Self {
        match said {
            Said::Yes(yes) => Self::Yes {
                allow: yes.allow,
                key: yes.key,
                signature: yes.signature,
            },
            Said::No => Self::No,
            Said::Nobody => Self::Nobody,
        }
    }
}

/// How a question ended without an answer from here.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum How {
    /// In thirdhand's own window.
    Window,
    Time,
    Stopped,
    Locked,
    /// Some other way, or the call that asked is over. By a phone's answer
    /// too: thirdhand says `phone` once it took that, before the step. It
    /// means answered, and neither allowed nor done.
    Gone,
}

impl How {
    pub fn word(self) -> &'static str {
        match self {
            Self::Window => "window",
            Self::Time => "time",
            Self::Stopped => "stopped",
            Self::Locked => "locked",
            Self::Gone => "gone",
        }
    }

    pub fn of(word: &str) -> Self {
        match word {
            "window" => Self::Window,
            "time" => Self::Time,
            "stopped" => Self::Stopped,
            "locked" => Self::Locked,
            _ => Self::Gone,
        }
    }

    /// What the agent hears if nothing comes of its call after this. `None` if
    /// the step may still be done.
    pub(super) fn ends_the_call(self) -> Option<String> {
        let why = match self {
            Self::Time => "The person was asked and didn't answer in time.",
            Self::Stopped => "Stopped by the person.",
            Self::Locked => "The computer was locked before the person answered.",
            Self::Window | Self::Gone => return None,
        };
        Some(format!("{why} {NOTHING_DONE}"))
    }
}

/// Follows why a question ended without a yes.
const NOTHING_DONE: &str =
    "Nothing was done at that step. The steps before it may have been done, so look first.";

/// Whether `error` says that the question it is about goes on.
pub(super) fn is_refusal(error: &rmcp::ErrorData) -> bool {
    (error.data.as_ref()).is_some_and(|data| data[REFUSED] == true)
}

/// One that was put to the person: what it takes to say that it is over.
pub(super) struct Put {
    pub id: String,
    /// What the call names its answer by.
    pub name: String,
    /// The newest there is.
    pub state: Option<String>,
    /// The request that brought it: the tool knows an agent that stops by this
    /// one, whatever was sent since.
    pub open: Option<super::server::Open>,
    /// The tool was told that this heard of its end.
    pub heard: bool,
    /// Nothing waits for its end any longer than this.
    pub until: tokio::time::Instant,
}

impl Put {
    /// The question that `open` brought, which the call names `name`.
    pub fn new(
        question: &Question,
        name: String,
        state: Option<String>,
        open: Option<super::server::Open>,
    ) -> Self {
        Self {
            id: question.id.clone(),
            name,
            state,
            open,
            heard: false,
            until: tokio::time::Instant::now() + AT_MOST,
        }
    }

    /// Completes once it is over. Until then it is the person's time that
    /// passes, also when an answer is out: one that is wrong ends nothing, and
    /// the tool says nothing of it.
    pub async fn over(&self, over: &Over) {
        let _ = tokio::time::timeout_at(self.until, over.of(&self.id)).await;
    }

    /// The same, with what thirdhand gets for that.
    pub async fn ended(&self, over: &Over) -> Value {
        match tokio::time::timeout_at(self.until, over.of(&self.id)).await {
            Ok(_) => ended(&self.id),
            Err(_) => cancel(),
        }
    }

    /// What the agent hears if the connection went while nothing was sent for
    /// this question.
    pub fn lost(&self, over: &Over) -> String {
        let how = over.how(&self.id).and_then(How::ends_the_call);
        how.unwrap_or_else(|| format!("thirdhand ended while its question waited. {NOTHING_DONE}"))
    }
}

/// One to put to the person.
#[derive(Debug)]
pub struct Ask {
    pub question: Question,
    /// Closed once nobody waits for it any more.
    pub answer: oneshot::Sender<Said>,
    /// Why, set before that.
    pub how: Arc<OnceLock<How>>,
}

/// Where such questions go.
pub type Asks = mpsc::Sender<Ask>;

/// Only what the daemon has to know of a question. The phone reads the rest.
#[derive(Deserialize)]
struct Known {
    id: String,
    offers: Vec<String>,
}

/// Whether `asks`, a request, is such a question, however wrong.
pub(super) fn is_one(asks: &Value) -> bool {
    let meta = asks["params"]["_meta"].as_object();
    meta.is_some_and(|meta| meta.contains_key(QUESTION) || meta.contains_key(KEYS))
}

/// The question in `asks`, which `entry` asks. `is_public` says whether a text
/// has nothing in it that would have to be taken out: this can't be, since the
/// signature is for all of it.
pub(super) fn question(
    asks: &Value,
    entry: &str,
    is_public: impl Fn(&str) -> bool,
) -> Result<Question, String> {
    let meta = &asks["params"]["_meta"];
    if asks["method"] != "elicitation/create" {
        return Err("it is no `elicitation/create`".into());
    }
    let keys: Vec<String> = serde_json::from_value(meta[KEYS].clone())
        .map_err(|_| format!("`{KEYS}` is a list of texts"))?;
    let text = meta[QUESTION].as_str().unwrap_or_default();
    read(text, keys, entry, is_public)
}

/// The question that travels as `text`, to the phones with these `keys`.
pub fn read(
    text: &str,
    keys: Vec<String>,
    entry: &str,
    is_public: impl Fn(&str) -> bool,
) -> Result<Question, String> {
    // Before it is read: four letters are three bytes.
    if text.len() > LONGEST.div_ceil(3) * 4 {
        return Err("it is too long".into());
    }
    let bytes = BASE64
        .decode(text)
        .map_err(|_| "it isn't clean base64url")?;
    if bytes.len() > LONGEST {
        return Err("it is too long".into());
    }
    let is_an_id = |key: &String| BASE64.decode(key).is_ok_and(|key| key.len() == 32);
    if !(1..=MOST_KEYS).contains(&keys.len()) || !keys.iter().all(is_an_id) {
        return Err(format!("`{KEYS}` has 1 to {MOST_KEYS} IDs of keys"));
    }
    let said = std::str::from_utf8(&bytes).map_err(|_| "it isn't UTF-8")?;
    let read: Value = serde_json::from_str(said).map_err(|_| "it isn't JSON")?;
    if !is_public(said) || !all_public(&read, &is_public) {
        return Err("one of the tool's saved values is in it".into());
    }
    let known: Known =
        serde_json::from_str(said).map_err(|_| "it lacks its `id` or its `offers`")?;
    if known.id.is_empty() || known.id.len() > LONGEST_ID {
        return Err("its `id` is empty or too long".into());
    }
    Ok(Question {
        entry: entry.to_owned(),
        id: known.id,
        text: text.to_owned(),
        keys,
        offers: known.offers,
        hash: Sha256::digest(&bytes).into(),
    })
}

/// Whether all texts in `value` are, as a person reads them.
fn all_public(value: &Value, is_public: &impl Fn(&str) -> bool) -> bool {
    match value {
        Value::String(text) => is_public(text),
        Value::Array(items) => items.iter().all(|it| all_public(it, is_public)),
        Value::Object(fields) => fields
            .iter()
            .all(|(name, it)| is_public(name) && all_public(it, is_public)),
        _ => true,
    }
}

impl Question {
    pub fn id(&self) -> &str {
        &self.id
    }

    /// What another daemon says that the person answered to it. That one
    /// checked the signature, and the tool does.
    pub fn answered(&self, said: PhoneSaid) -> Said {
        match said {
            PhoneSaid::Yes {
                allow,
                key,
                signature,
            } if self.offers.contains(&allow) && self.keys.contains(&key) => Said::Yes(Yes {
                allow,
                key,
                signature,
            }),
            PhoneSaid::No => Said::No,
            PhoneSaid::Yes { .. } | PhoneSaid::Nobody => Said::Nobody,
        }
    }

    /// The answer `allow` to it, if the phone with this public `key` signed
    /// just that and is one of those that can. thirdhand checks it all again:
    /// here it keeps a wrong one from using up the one try.
    pub fn yes(&self, allow: &str, key: &str, signature: &str) -> Option<Yes> {
        let number = match allow {
            "once" => 1,
            "job" => 2,
            _ => return None,
        };
        let point = BASE64.decode(key).ok()?;
        let id = BASE64.encode(Sha256::digest(&point));
        let is_theirs = point.len() == 65 && point[0] == 4 && self.keys.contains(&id);
        if !is_theirs || !self.offers.iter().any(|it| it == allow) {
            return None;
        }
        let said = [SIGNS_FOR, &self.hash, &[number]].concat();
        let right = UnparsedPublicKey::new(&ECDSA_P256_SHA256_FIXED, point);
        let bytes = BASE64.decode(signature).ok()?;
        right.verify(&said, &bytes).ok()?;
        Some(Yes {
            allow: allow.to_owned(),
            key: id,
            signature: signature.to_owned(),
        })
    }
}

/// The questions of one connection that thirdhand said are over.
#[derive(Debug)]
pub(super) struct Over(watch::Sender<VecDeque<(String, How)>>);

impl Default for Over {
    fn default() -> Self {
        Self(watch::Sender::new(VecDeque::new()))
    }
}

impl Over {
    /// It says so of one.
    pub fn note(&self, params: Option<&Value>) {
        let text = |name| params.and_then(|it| it[name].as_str());
        let (Some(id), Some(how)) = (text("id"), text("how")) else {
            return;
        };
        if id.len() > LONGEST_ID {
            return;
        }
        self.0.send_modify(|over| {
            over.push_back((id.to_owned(), How::of(how)));
            if over.len() > MOST_OVER {
                over.pop_front();
            }
        });
    }

    /// How this one ended, if it did.
    pub fn how(&self, id: &str) -> Option<How> {
        Self::find(&self.0.borrow(), id)
    }

    fn find(over: &VecDeque<(String, How)>, id: &str) -> Option<How> {
        let mut all = over.iter();
        all.find(|(it, _)| it == id).map(|(_, how)| *how)
    }

    /// Completes once this one is, however early that was said.
    async fn of(&self, id: &str) -> How {
        let mut over = self.0.subscribe();
        loop {
            let how = Self::find(&over.borrow_and_update(), id);
            if let Some(how) = how {
                return how;
            }
            if over.changed().await.is_err() {
                return std::future::pending().await;
            }
        }
    }
}

/// Put `question` to the person, and what thirdhand gets for it.
pub(super) async fn put(asks: Option<&Asks>, question: Question, over: &Over) -> Value {
    let Some(asks) = asks else { return cancel() };
    let id = question.id.clone();
    let (answer, answered) = oneshot::channel();
    let how = Arc::new(OnceLock::new());
    let ask = Ask {
        question,
        answer,
        how: Arc::clone(&how),
    };
    if asks.send(ask).await.is_err() {
        return cancel();
    }
    tokio::select! {
        biased;
        // One that was given just now goes first: thirdhand settles which of
        // the two counts.
        said = answered => match said.unwrap_or(Said::Nobody) {
            Said::Yes(yes) => json!({
                "action": "accept",
                "content": {"allow": yes.allow},
                "_meta": {SIGNED: {"key": yes.key, "signature": yes.signature}},
            }),
            Said::No => json!({"action": "decline"}),
            Said::Nobody => cancel(),
        },
        it = over.of(&id) => {
            let _ = how.set(it);
            ended(&id)
        }
        () = tokio::time::sleep(AT_MOST) => {
            let _ = how.set(How::Time);
            cancel()
        }
    }
}

/// It heard that `id` is over. thirdhand keeps what came of it for that.
fn ended(id: &str) -> Value {
    json!({"action": "cancel", "_meta": {ENDED: id}})
}

/// Whether `said` is that.
pub(super) fn says_ended(said: &Value) -> bool {
    said["_meta"].get(ENDED).is_some()
}

/// Nobody answers it, which ends it.
pub(super) fn cancel() -> Value {
    json!({"action": "cancel"})
}

/// The example of part 7, whose signature was made with OpenSSL.
#[cfg(test)]
pub(crate) mod example {
    pub const Q: &str = r#"{"v":1,"id":"AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8","computer":"Office PC","heading":"An agent wants to do this in Notes:","words":["Click “Tidy up”.","Window: Notes","The program that asks says it is for: Release notes","“Allow for up to 12 hours” is for this button, also with other things filled in, and for everything that asks through the same connection. It ends sooner when that closes.","1 phone can answer on this PC."],"offers":["once","job"],"seconds":600,"ends":1798502400}"#;
    pub const ID: &str = "AAECAwQFBgcICQoLDA0ODxAREhMUFRYXGBkaGxwdHh8";
    pub const KEY: &str =
        "BK_zAKXBczeZBhH_-8CKAaA4i0qdLwgbcT62t99VKSeKiQ5CRrYr6K3zBJVMKX5zYW0dpnaj_I2SYlsSV5my0B0";
    pub const KEY_ID: &str = "kau9L4tyjceMnbE_P56Mu6VyD1sHl-f5yoYT5T0_PPI";
    pub const SIGNATURE: &str =
        "rnpvsoENlyoRAiKI7GV--vpAEzd-pT3NEJ2rLSZUhqZgJ193sw-Kmnd98O3Be6Eqafse5FgfryTmcXP6E6va4Q";
}

#[cfg(test)]
#[path = "signed_tests.rs"]
mod tests;
