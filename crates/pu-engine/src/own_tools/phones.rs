//! The phones that sign the person's answers for a tool (HAND-5.3,
//! `signed.rs`). The tool keeps them, and only the person at its computer lets
//! one in: here their messages are only passed on, so what is said here is a
//! word and no proof.

use std::time::Duration;

use pu_core::protocol::Response;
use serde::Deserialize;
use serde_json::json;

use super::{OwnTools, refused, why};

const CONNECT: &str = "dev.thirdhand/connect";
const PHONES: &str = "dev.thirdhand/phones";

/// The person looks at a code for 5 minutes at the most.
const CONNECT_WITHIN: Duration = Duration::from_secs(5 * 60 + 15);
const LIST_WITHIN: Duration = Duration::from_secs(10);
/// The longest key that is passed on. One of P-256 has 87 characters.
const LONGEST_KEY: usize = 100;
/// The longest name of a phone.
const LONGEST_NAME: usize = 40;
/// The most phones one computer has, with room for a later version.
const MOST_PHONES: usize = 64;

#[derive(Deserialize)]
struct Connected {
    connected: bool,
    #[serde(default)]
    kept: bool,
    why: Option<String>,
}

#[derive(Deserialize)]
struct Phones {
    keys: Vec<String>,
}

impl OwnTools {
    /// Ask the tool `entry` to take answers from the phone whose public key is
    /// `key`. Ends once the person has looked at its code there.
    pub async fn connect_phone(&self, entry: &str, key: &str, name: &str) -> Response {
        if key.len() > LONGEST_KEY || name.chars().count() > LONGEST_NAME {
            return refused("INVALID_REQUEST", "the key or the name is too long");
        }
        let asks = json!({"key": key, "name": name});
        match self
            .asked::<Connected>(entry, CONNECT, asks, CONNECT_WITHIN)
            .await
        {
            Ok(said) => Response::OwnToolPhone {
                connected: said.connected,
                kept: said.connected && said.kept,
                // Words of a program, so never as long as it likes.
                why: said.why.map(|why| super::clean::line(&why, LONGEST_NAME)),
            },
            Err(refusal) => *refusal,
        }
    }

    /// The IDs of the keys of the phones that can answer for the tool `entry`.
    pub async fn phones(&self, entry: &str) -> Response {
        match self
            .asked::<Phones>(entry, PHONES, json!({}), LIST_WITHIN)
            .await
        {
            Ok(mut said) => {
                said.keys.truncate(MOST_PHONES);
                said.keys.retain(|key| key.len() <= LONGEST_KEY);
                Response::OwnToolPhones { keys: said.keys }
            }
            Err(refusal) => *refusal,
        }
    }

    async fn asked<T: serde::de::DeserializeOwned>(
        &self,
        entry: &str,
        method: &str,
        params: serde_json::Value,
        limit: Duration,
    ) -> Result<T, super::Refusal> {
        let tool = self.get(entry)?.tool;
        if tool.off {
            let off = format!("`{}` is turned off", tool.name);
            return Err(Box::new(refused("TOOL_OFF", off)));
        }
        let no = |why: String| Box::new(refused("TOOL_FAILED", why));
        let server = self.server(&tool, None, false).await;
        let server = server.map_err(|failure| no(why(&tool, &failure)))?;
        // Nothing else has a use for a phone.
        if !server.uses_computer() {
            return Err(no(format!("`{}` takes no answers from a phone", tool.name)));
        }
        let said = server.ask(method, params, limit).await;
        let said = said.map_err(|why| no(format!("`{}` took no phone: {why}", tool.name)))?;
        serde_json::from_value(said).map_err(|_| {
            no(format!(
                "`{}` gave an answer that PurePoint doesn't understand",
                tool.name
            ))
        })
    }
}
