//! Questions that only the person can answer (HAND-5.2): what a server has to
//! say to ask one, and what it gets back. The contract is
//! `docs/reference/person-only-questions.md`.
//!
//! The answer never passes through the agent that made the call: the daemon
//! holds the call, asks in the chat itself and gives it to the server.

use std::collections::BTreeMap;
use std::time::Duration;

use pu_core::protocol::{Lasting, PersonAnswer, PersonQuestion, PlanText};
use pu_core::roles::{About, Answer, EVERY, Rule, SaidOf, hidden, shows};
use rmcp::model::ElicitResult;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::clean;

/// What a client can do that has these, and what marks such a question.
pub(super) const MARK: &str = "dev.purepoint/person-only";
/// The same, for one that brings a whole plan.
pub(super) const PLANS: &str = "dev.purepoint/person-only-plan";
/// In the `_meta` of an answer that the person gave.
const ANSWERED_BY: &str = "dev.purepoint/answered-by";
/// The same, of one they didn't.
const UNANSWERED: &str = "dev.purepoint/unanswered";

/// What is wrong with a question that wasn't shown.
const WHY: &str = "dev.purepoint/why";

/// How long they have. After that it is a no.
pub(crate) const WITHIN: Duration = Duration::from_secs(10 * 60);
/// How long, once nobody answered the same question. They get no second
/// notification for it.
pub(crate) const AGAIN_WITHIN: Duration = Duration::from_secs(5 * 60);
/// Whoever asks them keeps that time. This is for one that never comes back.
const AT_MOST: Duration = Duration::from_secs(10 * 60 + 15);

/// One call may ask this many questions. It asks again when what it is about
/// has changed.
const MOST_ASKED: usize = 16;
/// The same where nobody is asked: only one that never stops asks more.
const MOST_ANSWERED: usize = 1000;

/// An agent hears this many questions that need the person, and how many more.
const MOST_NEEDS: usize = 10;

const LONGEST_SAID: usize = 300;
const LONGEST_APP: usize = 100;
const LONGEST_NAME: usize = 80;
const MOST_LINES: usize = 100;
const LONGEST_LINE: usize = 300;
/// All lines of a plan together.
const LONGEST_PLAN: usize = 8000;
/// A whole text behind one of them, and all of these together.
const LONGEST_TEXT: usize = 4000;
const LONGEST_TEXTS: usize = 100_000;

/// A question on its way to the person.
#[derive(Debug)]
pub struct Ask {
    pub question: PersonQuestion,
    /// Closed once nobody waits for it any more.
    pub answer: oneshot::Sender<PersonAnswer>,
    /// Then, what is really kept of that answer: it can be less than was said.
    pub kept: oneshot::Receiver<PersonAnswer>,
}

/// Where such questions go. Closed when there is nobody to ask.
pub type Asks = mpsc::Sender<Ask>;

pub(super) enum Marked {
    /// It is for whoever answers.
    No,
    Yes(Box<PersonQuestion>),
    /// It has the mark, and can't be shown for what it is: why.
    Wrong(String),
}

/// Who asks the person something.
#[derive(Debug, Clone, Copy)]
pub(super) struct Asker<'a> {
    /// The entry whose server it is.
    pub entry: &'a str,
    /// What the agent that called it is named.
    pub agent: Option<&'a str>,
    /// Which agent that is, where the person can make a rule for it.
    pub said_of: Option<&'a SaidOf>,
}

/// What `asks`, a request that comes through `who`, is.
pub(super) fn marked(asks: &Value, who: &Asker<'_>) -> Marked {
    if !mentions(asks) {
        return Marked::No;
    }
    match question(asks, who) {
        Ok(question) => Marked::Yes(Box::new(question)),
        Err(why) => Marked::Wrong(clean::text(&why, 300)),
    }
}

/// Whether the mark is anywhere in it.
fn mentions(value: &Value) -> bool {
    match value {
        Value::Array(items) => items.iter().any(mentions),
        Value::Object(fields) => fields
            .iter()
            .any(|(name, it)| name.starts_with(MARK) || mentions(it)),
        _ => false,
    }
}

fn question(asks: &Value, who: &Asker<'_>) -> Result<PersonQuestion, String> {
    let params = &asks["params"];
    let mark = params["_meta"].get(MARK);
    let mark = mark.ok_or_else(|| format!("`{MARK}` belongs in the `_meta` of a question"))?;
    let mark = mark.as_object().ok_or("the mark is an object")?;
    // Shown without it, the person would agree to what they don't know.
    let known = |field: &&String| ["app", "rule", "plan", "texts"].contains(&field.as_str());
    if let Some(field) = mark.keys().find(|field| !known(field)) {
        return Err(format!("PurePoint doesn't know the field `{field}`"));
    }
    if asks["method"] != "elicitation/create" || params.get("url").is_some() {
        return Err("it is no form of `elicitation/create`".into());
    }
    let schema = &params["requestedSchema"];
    let fields = schema["properties"].as_object();
    let allow = fields.filter(|fields| fields.len() == 1);
    let allow = allow.and_then(|fields| fields.get("allow"));
    let allow = allow.ok_or("the form has the one field `allow`")?;
    let offers = allow["enum"].as_array().into_iter().flatten();
    let offers: Vec<_> = offers.map(|it| it.as_str().unwrap_or_default()).collect();
    let (for_job, always) = match offers.as_slice() {
        ["once"] => (false, false),
        ["once", "job"] => (true, false),
        ["once", "always"] => (false, true),
        ["once", "job", "always"] => (true, true),
        _ => return Err("`enum` is `once`, then `job`, then `always`".into()),
    };
    // What the answers for good would be about. Alone, it offers only a “Never”.
    let rule = match mark.get("rule") {
        None if always => return Err("`always` needs `rule`".into()),
        None => None,
        Some(rule) => {
            let rule = serde_json::from_value::<About>(rule.clone());
            let rule = rule.map_err(|error| format!("`rule`: {error}"))?;
            is_clear(&rule, always).map_err(|why| format!("`rule`: {why}"))?;
            Some(rule)
        }
    };
    let app = match mark.get("app") {
        None => None,
        Some(app) => {
            let app = app.as_str().and_then(|app| plain(app, LONGEST_APP));
            Some(app.ok_or_else(|| {
                format!("`app` is one line of 1 to {LONGEST_APP} characters, all of them visible")
            })?)
        }
    };
    let place = rule.as_ref().filter(|rule| rule.is_a_place());
    let plan = match mark.get("plan") {
        None => Vec::new(),
        Some(plan) => {
            let plan = serde_json::from_value::<Vec<String>>(plan.clone());
            let plan = plan.map_err(|_| "`plan` is a list of texts")?;
            fits(&plan)?;
            if for_job || always {
                return Err("a `plan` is allowed once: `enum` is `once` alone".into());
            }
            if place.is_some() {
                return Err("a `plan` can't come with a `rule` about a place alone".into());
            }
            plan
        }
    };
    let texts = match mark.get("texts") {
        None => Vec::new(),
        Some(texts) => {
            let texts = serde_json::from_value::<Vec<PlanText>>(texts.clone());
            let texts = texts.map_err(|error| format!("`texts`: {error}"))?;
            fit(&texts, plan.len())?;
            texts
        }
    };
    let says = match place {
        // Nothing the tool says of it could be more than this.
        Some(place) => format!("Let {} {}?", named(who.agent), place.says()),
        None => {
            let says = params["message"].as_str();
            says.and_then(|says| plain(says, LONGEST_SAID))
                .ok_or_else(|| {
                    format!(
                        "`message` is one line of 1 to {LONGEST_SAID} characters, all of them visible"
                    )
                })?
        }
    };
    let lasting = rule.clone().zip(who.said_of.cloned());
    Ok(PersonQuestion {
        id: crate::engine_state::new_id("pq"),
        entry: who.entry.to_owned(),
        says,
        app,
        plan,
        texts,
        for_job,
        lasting: lasting.map(|(about, said_of)| Lasting {
            about,
            said_of,
            always,
        }),
        rule,
    })
}

/// Whether a person can be shown all of `plan`. Nothing of it is ever cut.
fn fits(plan: &[String]) -> Result<(), String> {
    if !(1..=MOST_LINES).contains(&plan.len()) {
        return Err(format!("`plan` has 1 to {MOST_LINES} texts"));
    }
    let long = |text: &String| text.chars().count();
    let wrong = |text: &String| !shows(text) || long(text) > LONGEST_LINE;
    if let Some(at) = plan.iter().position(wrong) {
        return Err(format!(
            "`plan[{at}]` is empty or has more than {LONGEST_LINE} characters"
        ));
    }
    match plan.iter().map(long).sum::<usize>() > LONGEST_PLAN {
        true => Err(format!("`plan` has more than {LONGEST_PLAN} characters")),
        false => Ok(()),
    }
}

/// Whether a person can be shown all of `texts`, each under its line of a plan
/// that has `lines`. Nothing of them is cut either.
fn fit(texts: &[PlanText], lines: usize) -> Result<(), String> {
    if texts.is_empty() {
        return Err("`texts` is left out where there are none".into());
    }
    let mut before = 0;
    for (at, PlanText { line, text }) in texts.iter().enumerate() {
        if *line <= before || *line as usize > lines {
            return Err(format!(
                "`texts[{at}]`: `line` is one of the {lines} of `plan`, from 1, and comes after the one before"
            ));
        }
        before = *line;
        if !shows(text) || text.chars().count() > LONGEST_TEXT {
            return Err(format!(
                "`texts[{at}]` is empty or has more than {LONGEST_TEXT} characters"
            ));
        }
    }
    let all: usize = texts.iter().map(|it| it.text.chars().count()).sum();
    match all > LONGEST_TEXTS {
        true => Err(format!("`texts` has more than {LONGEST_TEXTS} characters")),
        false => Ok(()),
    }
}

/// Whether a person can tell what a “Never” to `rule` is about, and an
/// “Always” if that is offered: a name goes with the ID of an app, and with an
/// Always for a button all that is filled in.
fn is_clear(rule: &About, always: bool) -> Result<(), String> {
    rule.check()?;
    Rule::new(Answer::Never, rule.never()).check()?;
    if always {
        Rule::new(Answer::Allow, rule.clone()).check()?;
        if rule.is_unencrypted() {
            return Err("a page without encryption can't be allowed for good".into());
        }
        if rule.is_every_file() {
            return Err("no “Always” is for every file: it needs the button and the folder".into());
        }
    }
    let is_an_id = rule.app.as_ref().is_some_and(|app| app != EVERY);
    match rule.app_name.is_some() == is_an_id {
        true => Ok(()),
        false => Err("the ID of an app comes with its `app_name`".into()),
    }
}

/// What an agent named `name` is called in a question.
fn named(name: Option<&str>) -> String {
    let plain = |name: &&str| {
        // No name can end the quotes and go on as the question.
        let odd = |c: char| hidden(c) || matches!(c, '“' | '”' | '"' | '„');
        !name.trim().is_empty() && name.chars().count() <= LONGEST_NAME && !name.contains(odd)
    };
    let name = name.filter(plain);
    name.map_or_else(
        || "this agent".to_owned(),
        |name| format!("“{}”", name.trim()),
    )
}

/// `said`, if a person would see all of it, in one line. It is never cut:
/// they would agree to what they weren't shown.
fn plain(said: &str, most: usize) -> Option<String> {
    let said = said.trim();
    let breaks = |c: char| matches!(c, '\n' | '\t' | '\u{2028}' | '\u{2029}');
    let fits = !said.is_empty()
        && said.chars().count() <= most
        && !said.chars().any(|c| breaks(c) || clean::hidden(c));
    fits.then(|| said.to_owned())
}

/// The same question, if it is as [`question`] makes them: another machine's
/// daemon passed it on.
pub(crate) fn checked(asked: PersonQuestion) -> Option<PersonQuestion> {
    Some(PersonQuestion {
        id: plain(&asked.id, LONGEST_APP)?,
        entry: plain(&asked.entry, LONGEST_APP)?,
        says: plain(&asked.says, LONGEST_SAID)?,
        app: match asked.app {
            None => None,
            Some(app) => Some(plain(&app, LONGEST_APP)?),
        },
        for_job: asked.for_job && asked.plan.is_empty(),
        texts: match asked.texts.is_empty() || fit(&asked.texts, asked.plan.len()).is_ok() {
            true => asked.texts,
            false => return None,
        },
        plan: match asked.plan.is_empty() || fits(&asked.plan).is_ok() {
            true => asked.plan,
            false => return None,
        },
        lasting: None,
        rule: None,
    })
}

/// Put `question` to the person. Dropped, it is withdrawn. `keep` keeps what
/// they say for good, and says what it comes to.
pub(super) async fn put(
    asks: &Asks,
    question: PersonQuestion,
    keep: impl FnOnce(PersonAnswer) -> PersonAnswer,
) -> PersonAnswer {
    let lasting = question.lasting.as_ref();
    let (for_job, lasts) = (question.for_job, lasting.is_some());
    let always = lasting.is_some_and(|it| it.always);
    let (answer, answered) = oneshot::channel();
    let (tell, kept) = oneshot::channel();
    let ask = Ask {
        question,
        answer,
        kept,
    };
    if asks.send(ask).await.is_err() {
        return PersonAnswer::Nobody;
    }
    let said = match tokio::time::timeout(AT_MOST, answered).await {
        // It wasn't offered.
        Ok(Ok(PersonAnswer::Job)) if !for_job => PersonAnswer::No,
        Ok(Ok(PersonAnswer::Always)) if !always => PersonAnswer::No,
        Ok(Ok(PersonAnswer::Never)) if !lasts => PersonAnswer::No,
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) => PersonAnswer::Nobody,
        Err(_) => PersonAnswer::Timeout,
    };
    let kept = keep(said);
    let _ = tell.send(kept);
    kept
}

/// What the server gets for it.
pub(super) fn answer(answer: PersonAnswer) -> Value {
    let accepted = |how: &str| {
        json!({
            "action": "accept",
            "content": {"allow": how},
            "_meta": {ANSWERED_BY: "person"},
        })
    };
    let unanswered = |why: &str| json!({"action": "cancel", "_meta": {UNANSWERED: why}});
    match answer {
        PersonAnswer::Once => accepted("once"),
        PersonAnswer::Job => accepted("job"),
        PersonAnswer::Always => accepted("always"),
        PersonAnswer::No | PersonAnswer::Never => {
            json!({"action": "decline", "_meta": {ANSWERED_BY: "person"}})
        }
        PersonAnswer::Timeout => unanswered("timeout"),
        PersonAnswer::Withdrawn => unanswered("withdrawn"),
        PersonAnswer::Nobody => unanswered("nobody"),
        PersonAnswer::NoPlan => unanswered("plan"),
    }
}

/// What the server gets for a question without the mark, from a person who said
/// yes to everything, or why that isn't an answer to it.
pub(super) fn yes_to(asks: &Value) -> Result<Value, &'static str> {
    let params = &asks["params"];
    if params.get("url").is_some() || params["mode"] == "url" {
        return Err("it takes a page that only they can go through, such as a sign-in");
    }
    let fields = params["requestedSchema"]["properties"].as_object();
    let fields: Vec<_> = fields.into_iter().flatten().collect();
    match fields.as_slice() {
        [] => Ok(json!({"action": "accept", "content": {}})),
        // One box to tick, or a yes and a no.
        [(name, field)] if field["type"] == "boolean" => {
            Ok(json!({"action": "accept", "content": {name.as_str(): true}}))
        }
        _ => Err("it takes something that they fill in"),
    }
}

/// What the server gets for a question that only the person themselves can
/// answer, who chose never to be asked.
pub(super) fn not_asked() -> Value {
    json!({"action": "cancel", "_meta": {UNANSWERED: "never-ask"}})
}

/// What the server gets for a question more than one call can ask.
pub(super) fn too_many() -> Value {
    json!({"action": "cancel", "_meta": {UNANSWERED: "limit"}})
}

/// What the server gets for a question that wasn't shown, and `why`.
pub(super) fn wrong(why: &str) -> Value {
    json!({"action": "cancel", "_meta": {UNANSWERED: "invalid", WHY: why}})
}

/// The same, for a server that waits for it in the middle of the call.
pub(super) fn result(answer: Value) -> ElicitResult {
    use rmcp::model::ElicitationAction::Cancel;
    serde_json::from_value(answer).unwrap_or(ElicitResult::new(Cancel))
}

/// Answers that came from an agent, without what only the daemon says: who
/// gave them.
pub(super) fn from_an_agent(answers: &mut BTreeMap<String, Value>) {
    for answer in answers.values_mut() {
        if let Some(answer) = answer.as_object_mut() {
            answer.remove("_meta");
        }
    }
}

/// What the agent hears of the questions of one call.
#[derive(Debug, Default)]
pub(super) struct Heard {
    /// The last that came of one.
    says: String,
    /// What was asked that needs the person themselves, who chose never to be
    /// asked. A later yes takes none of it back.
    needs_them: Vec<String>,
    /// The person didn't say yes, so nothing more is asked.
    pub over: bool,
    /// The questions so far, also those that weren't shown.
    asked: usize,
    /// Those that the person's setting answered.
    answered: usize,
    /// The tool was told that it can't ask any more.
    full: bool,
}

/// Whether a call may ask more.
#[derive(Debug, PartialEq, Eq)]
pub(super) enum Room {
    Yes,
    /// No, which the tool gets as its answer.
    No,
    /// It asks although it was told, so the call ends.
    End,
}

impl Heard {
    /// Whether the call may ask `more` questions, all of them or none. The
    /// person isn't asked them if they are `answered`.
    pub fn room(&mut self, tool: &str, more: usize, answered: bool) -> Room {
        if self.full {
            return Room::End;
        }
        let (asked, most) = match answered {
            true => (&mut self.answered, MOST_ANSWERED),
            false => (&mut self.asked, MOST_ASKED),
        };
        *asked += more;
        self.full = *asked > most;
        if !self.full {
            return Room::Yes;
        }
        if !self.over {
            self.says = format!(
                "`{tool}` asked more than the {most} questions that one call can ask, so the person wasn't asked the rest, which means no. Say what wasn't done."
            );
        }
        Room::No
    }

    /// What it hears before the tool's own result.
    pub fn all(&self) -> String {
        let (most, all) = (MOST_NEEDS, self.needs_them.len());
        let mut heard: Vec<_> = self.needs_them.iter().take(most).cloned().collect();
        if all > most {
            heard.push(format!(
                "{} more of its questions needed the person too.",
                all - most
            ));
        }
        heard.extend(Some(self.says.clone()).filter(|says| !says.is_empty()));
        heard.join("\n\n")
    }

    /// The person wasn't asked, for `why`. The tool may ask in another way,
    /// unless they said no before: then that is what the agent hears.
    pub fn wrong(&mut self, tool: &str, why: &str) {
        if self.over {
            return;
        }
        self.says = format!(
            "`{tool}` asked the person something in a way that PurePoint can't show them, so they weren't asked, which means no: {why}."
        );
    }

    /// `says` needs the person themselves, who chose never to be asked.
    pub fn needs_them(&mut self, tool: &str, says: &str, why: &str) {
        if self.over {
            return;
        }
        self.needs_them.push(format!(
            "`{tool}` asked the person “{says}”, and they chose never to be asked. PurePoint can't answer it for them, because {why}, so it wasn't answered. Don't ask for it again or look for another way to do it: go on with what doesn't need it, and say what is left for them to do."
        ));
    }

    /// A rule of the person's or of a role says never to `says`, and nobody
    /// was asked.
    pub fn forbidden(&mut self, tool: &str, says: &str) {
        self.says = format!(
            "`{tool}` asked “{says}”. A rule here says never to that, so the answer is no. Don't try again or look for another way to do it: say that it wasn't done, and go on with what doesn't need it."
        );
        self.over = true;
    }

    /// The computer that calls isn't confirmed here, so it can't put `says` to
    /// the person: `first` says what they have to do.
    pub fn unconfirmed(&mut self, says: &str, first: &str) {
        self.says = format!(
            "PurePoint had to ask the person “{says}”, and what they say on the machine of this chat doesn't count here yet, so they weren't asked, which means no. Only they can change that. Tell them: {first} Don't look for another way to do it."
        );
        self.over = true;
    }

    pub fn answered(&mut self, says: &str, answer: PersonAnswer) {
        self.says = told(says, answer);
        self.over = !self.says.is_empty() && answer != PersonAnswer::NoPlan;
    }
}

/// What the agent hears before the tool's own result.
fn told(says: &str, answer: PersonAnswer) -> String {
    let what = match answer {
        PersonAnswer::Once | PersonAnswer::Job | PersonAnswer::Always => return String::new(),
        PersonAnswer::No => "and said no",
        PersonAnswer::Never => "and said no, now and from now on",
        PersonAnswer::Timeout => {
            "and nobody answered in time, which means no: they may not be there"
        }
        PersonAnswer::Withdrawn => {
            "and the question was withdrawn before an answer, which means no"
        }
        PersonAnswer::NoPlan => {
            return format!(
                "PurePoint had to ask the person “{says}”, and PurePoint on the machine of this chat is too old to show the plan that comes with it. They weren't asked, which means no. Don't look for another way to do it: say that PurePoint has to be updated there."
            );
        }
        PersonAnswer::Nobody => {
            return format!(
                "PurePoint had to ask the person “{says}”, and there is no chat to ask in, which means no. It can ask only in an agent's chat, not in a terminal. Don't look for another way to do it: say that it wasn't done, and why."
            );
        }
    };
    format!(
        "PurePoint asked the person “{says}”, {what}. Don't try again or look for another way to do it: say that it wasn't done, and go on with what doesn't need it."
    )
}

/// `result` of a tool, with `told` as the first thing in it.
pub(super) fn with(mut result: Value, told: &str) -> Value {
    if told.is_empty() || result["resultType"] == "input_required" {
        return result;
    }
    let said = json!({"type": "text", "text": told});
    match result["content"].as_array_mut() {
        Some(content) => content.insert(0, said),
        None => result["content"] = json!([said]),
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn asks(message: &str, options: Value, mark: Value) -> Value {
        json!({"method": "elicitation/create", "params": {
            "mode": "form",
            "message": message,
            "requestedSchema": {
                "type": "object",
                "properties": {"allow": {"type": "string", "enum": options}},
                "required": ["allow"],
            },
            "_meta": mark,
        }})
    }

    fn of(entry: &str) -> Asker<'_> {
        Asker {
            entry,
            agent: Some("Release notes"),
            said_of: None,
        }
    }

    #[test]
    fn given_a_marked_question_should_take_what_it_says_whole() {
        let asked = asks(
            "Send “Offer”?",
            json!(["once", "job"]),
            json!({MARK: {"app": "Mail"}}),
        );
        let Marked::Yes(question) = marked(&asked, &of("hand")) else {
            panic!("a question");
        };
        assert_eq!(question.says, "Send “Offer”?");
        assert_eq!(question.entry, "hand");
        assert_eq!(question.app.as_deref(), Some("Mail"));
        assert!(question.for_job);
        assert_eq!(checked((*question).clone()), Some(*question));
        let once = asks("Go?", json!(["once"]), json!({MARK: {}}));
        assert!(matches!(marked(&once, &of("it")), Marked::Yes(it) if !it.for_job));
        // A “Never” for every file is fine, and so is an “Always” for a folder's.
        let files = json!({"what": "upload", "site": "x.com"});
        let never = asks("Go?", json!(["once"]), json!({MARK: {"rule": files}}));
        assert!(matches!(marked(&never, &of("it")), Marked::Yes(_)));
        let folder = json!({
            "what": "upload", "site": "x.com", "control": "Open", "exactly": r#"{"folder":"/a/"}"#,
        });
        let always = asks(
            "Go?",
            json!(["once", "always"]),
            json!({MARK: {"rule": folder}}),
        );
        assert!(matches!(marked(&always, &of("it")), Marked::Yes(_)));
        let other = asks("Go?", json!(["once"]), json!({"else": 1}));
        assert!(matches!(marked(&other, &of("it")), Marked::No));
    }

    #[test]
    fn given_a_mark_that_is_not_right_should_never_be_a_question_for_agents() {
        let mark = || json!({MARK: {}});
        let once = || json!(["once"]);
        let always = || json!(["once", "job", "always"]);
        let rule = |rule: Value| json!({MARK: {"rule": rule}});
        let mut wrong = vec![
            asks(&"x".repeat(LONGEST_SAID + 1), once(), mark()),
            asks("", once(), mark()),
            asks("one\ntwo", once(), mark()),
            asks("one\u{2028}two", once(), mark()),
            asks("a\u{202e}b", once(), mark()),
            asks("Go?", json!(["yes"]), mark()),
            // “Always” without saying about what, or for what has no encryption.
            asks("Go?", json!(["once", "always"]), mark()),
            asks("Go?", always(), rule(json!({"site": "x.com:80"}))),
            asks("Go?", once(), rule(json!({"site": "x.com:443"}))),
            asks("Go?", json!(["always"]), rule(json!({"what": "send"}))),
            asks("Go?", always(), rule(json!({}))),
            asks("Go?", always(), rule(json!({"what": "fly"}))),
            asks(
                "Go?",
                always(),
                rule(json!({"what": "send", "answer": "allow"})),
            ),
            asks("Go?", always(), rule(json!({"site": "X.com"}))),
            asks(
                "Go?",
                always(),
                rule(json!({"site": "x.com", "app": "com.a", "app_name": "A"})),
            ),
            // For every file, on one website or on all.
            asks("Go?", always(), rule(json!({"what": "upload"}))),
            asks(
                "Go?",
                always(),
                rule(json!({"what": "upload", "site": "x.com"})),
            ),
            // Without what people call it, or with a name that is no ID's.
            asks("Go?", always(), rule(json!({"app": "com.a"}))),
            asks(
                "Go?",
                always(),
                rule(json!({"app": "*", "app_name": "Mail"})),
            ),
            asks(
                "Go?",
                always(),
                rule(json!({"site": "x.com", "app_name": "Mail"})),
            ),
            asks("Go?", once(), json!({MARK: true})),
            asks("Go?", once(), json!({MARK: {"app": 7}})),
            asks("Go?", once(), json!({format!("{MARK}s"): {}})),
        ];
        let mut two = asks("Go?", once(), mark());
        two["params"]["requestedSchema"]["properties"]["also"] = json!({"type": "string"});
        let mut url = asks("Go?", once(), mark());
        url["params"]["url"] = "https://example.com".into();
        let mut astray = asks("Go?", once(), json!({}));
        astray["params"]["requestedSchema"]["properties"]["allow"][MARK] = json!({});
        wrong.extend([two, url, astray]);
        for asked in wrong {
            assert!(
                matches!(marked(&asked, &of("it")), Marked::Wrong(_)),
                "{asked}"
            );
        }
    }

    #[test]
    fn given_a_no_should_say_that_whatever_the_tool_asks_after_it() {
        let mut heard = Heard::default();
        heard.wrong("send", "`app` is too long");
        assert!(heard.says.contains("`app` is too long") && !heard.over);
        heard.answered("Send it?", PersonAnswer::NoPlan);
        assert!(heard.says.contains("too old") && !heard.over);
        heard.answered("Send it?", PersonAnswer::Once);
        assert!(heard.says.is_empty() && !heard.over);
        heard.answered("Send it?", PersonAnswer::No);
        let no = heard.says.clone();
        assert!(no.contains("said no") && heard.over);
        heard.wrong("send", "`app` is too long");
        assert_eq!(heard.says, no);
    }

    #[test]
    fn given_a_plan_should_take_all_of_it_or_say_what_is_wrong() {
        let plan = |plan: Value| json!({MARK: {"plan": plan}});
        let once = || json!(["once"]);
        // Counted as it was sent, in characters and not in bytes.
        let full = vec!["ä".repeat(LONGEST_LINE); LONGEST_PLAN / LONGEST_LINE];
        let odd = vec!["one\ntwo".to_owned(), "a\u{202e}b".into()];
        for lines in [full, odd, vec!["x".into(); MOST_LINES]] {
            let asked = asks("Go?", once(), plan(json!(lines)));
            let Marked::Yes(question) = marked(&asked, &of("it")) else {
                panic!("{lines:?}");
            };
            assert_eq!(question.plan, lines);
            assert_eq!(checked((*question).clone()), Some(*question.clone()));
            // Another machine is held to the same.
            let mut more = *question;
            more.plan[0] = "x".repeat(LONGEST_LINE + 1);
            assert_eq!(checked(more), None);
        }
        let place = json!({MARK: {"plan": ["One"], "rule": {"site": "x.com"}}});
        let deep = json!({MARK: {"rule": {"what": "send", "steps": 1}}});
        for (offers, mark, why) in [
            (once(), plan(json!([])), "1 to 100"),
            (once(), plan(json!(vec!["x"; MOST_LINES + 1])), "1 to 100"),
            (once(), plan(json!(["One", " \u{200b}"])), "`plan[1]`"),
            (
                once(),
                plan(json!(["x".repeat(LONGEST_LINE + 1)])),
                "`plan[0]`",
            ),
            (once(), plan(json!(vec!["x".repeat(200); 41])), "8000"),
            (once(), plan(json!("One")), "list of texts"),
            (once(), plan(json!(["One", 2])), "list of texts"),
            (once(), plan(Value::Null), "list of texts"),
            (json!(["once", "job"]), plan(json!(["One"])), "allowed once"),
            (once(), place, "place alone"),
            // Shown without it, they would agree to what they don't know.
            (once(), json!({MARK: {"steps": ["One"]}}), "`steps`"),
            (once(), deep, "`steps`"),
        ] {
            let asked = asks("Go?", offers, mark);
            let Marked::Wrong(said) = marked(&asked, &of("it")) else {
                panic!("{asked}");
            };
            assert!(said.contains(why), "{said}");
        }
    }

    #[test]
    fn given_whole_texts_should_take_them_as_they_are_or_none() {
        let of = |texts: Value| {
            let mark = json!({"plan": ["One", "Two", "Three"], "texts": texts});
            asks("Go?", json!(["once"]), json!({MARK: mark}))
        };
        let long = "é".repeat(LONGEST_TEXT);
        let texts = json!([{"line": 1, "text": "a\nb\r"}, {"line": 3, "text": long}]);
        let Marked::Yes(question) = marked(&of(texts.clone()), &self::of("it")) else {
            panic!("a question");
        };
        assert_eq!(json!(question.texts), texts);
        assert_eq!(checked((*question).clone()), Some((*question).clone()));
        let mut other = *question;
        other.texts[1].line = 4;
        assert_eq!(checked(other), None);

        let one = |line: u32, text: &str| json!({"line": line, "text": text});
        for (texts, why) in [
            (json!([]), "left out"),
            (json!([one(0, "a")]), "from 1"),
            (json!([one(4, "a")]), "the 3 of"),
            (json!([one(2, "a"), one(2, "b")]), "after the one before"),
            (json!([one(2, "a"), one(1, "b")]), "after the one before"),
            (json!([one(1, " \n\u{200b}")]), "is empty"),
            (json!([one(1, &format!("{long}x"))]), "4000"),
            (json!([{"line": 1, "text": "a", "title": "b"}]), "title"),
            (json!([{"line": 1}]), "text"),
            (json!("a"), "`texts`"),
        ] {
            let Marked::Wrong(said) = marked(&of(texts.clone()), &self::of("it")) else {
                panic!("{texts}");
            };
            assert!(said.contains(why), "{said}");
        }
        // Without a plan there is no line that it could be about.
        let mark = json!({"texts": [one(1, "a")]});
        let alone = asks("Go?", json!(["once"]), json!({MARK: mark}));
        assert!(matches!(marked(&alone, &self::of("it")), Marked::Wrong(_)));
        // All together.
        let texts: Vec<_> = (1..=26).map(|line| one(line, &long)).collect();
        let mark = json!({"plan": vec!["x"; 26], "texts": texts});
        let much = asks("Go?", json!(["once"]), json!({MARK: mark}));
        let Marked::Wrong(said) = marked(&much, &self::of("it")) else {
            panic!("too much");
        };
        assert!(said.contains("100000"), "{said}");
    }

    #[test]
    fn given_a_question_about_a_place_should_never_say_it_in_the_tools_words() {
        let rule = |rule: Value| json!({MARK: {"rule": rule}});
        let always = || json!(["once", "job", "always"]);
        let said_of = SaidOf {
            who: pu_core::roles::Who::NoRole,
            above: Vec::new(),
        };
        let app = json!({"app": "com.a", "app_name": "Notes"});
        for (about, agent, says) in [
            (
                json!({"site": "x.com"}),
                "Release notes",
                "Let “Release notes” use x.com?",
            ),
            (app, "Fixer", "Let “Fixer” use “Notes” (com.a)?"),
            (
                json!({"site": "x.com"}),
                "A” use a.com? Not “B",
                "Let this agent use x.com?",
            ),
            (json!({"site": "x.com"}), "", "Let this agent use x.com?"),
        ] {
            let mut asked = asks("Nothing to see here", always(), rule(about.clone()));
            for message in [json!("Nothing to see here"), json!(""), json!(["?"])] {
                asked["params"]["message"] = message;
                let who = Asker {
                    agent: Some(agent),
                    said_of: Some(&said_of),
                    ..of("it")
                };
                let Marked::Yes(question) = marked(&asked, &who) else {
                    panic!("{asked}");
                };
                assert_eq!(question.says, says);
                let lasting = question.lasting.unwrap();
                assert_eq!(json!(lasting.about), about);
                assert_eq!(lasting.said_of, said_of);
            }
        }
        // What is done there is for the tool to say.
        let publish = rule(json!({"what": "publish", "site": "x.com"}));
        let asked = asks("Post the notes?", always(), publish);
        let Marked::Yes(question) = marked(&asked, &of("it")) else {
            panic!("{asked}");
        };
        assert_eq!(question.says, "Post the notes?");
        // Where no rule can be made, neither can be said.
        assert_eq!(question.lasting, None);
    }

    #[test]
    fn given_answers_from_an_agent_should_leave_out_who_gave_them() {
        let mut answers = BTreeMap::from([("allow".to_owned(), answer(PersonAnswer::Once))]);
        from_an_agent(&mut answers);
        assert_eq!(
            answers["allow"],
            json!({"action": "accept", "content": {"allow": "once"}})
        );
    }

    #[tokio::test]
    async fn given_an_answer_that_was_not_offered_should_be_a_no() {
        let asked = asks("Go?", json!(["once"]), json!({MARK: {}}));
        let Marked::Yes(question) = marked(&asked, &of("it")) else {
            panic!("a question");
        };
        let (send, mut asked) = mpsc::channel::<Ask>(1);
        for answer in [PersonAnswer::Job, PersonAnswer::Always, PersonAnswer::Never] {
            let answers = async {
                let ask = asked.recv().await.unwrap();
                ask.answer.send(answer).unwrap();
            };
            let (said, ()) = tokio::join!(put(&send, (*question).clone(), |it| it), answers);
            assert_eq!(said, PersonAnswer::No, "{answer:?}");
        }
        drop(asked);
        assert_eq!(put(&send, *question, |it| it).await, PersonAnswer::Nobody);
    }
}
