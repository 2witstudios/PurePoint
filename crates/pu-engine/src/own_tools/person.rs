//! Questions that only the person can answer (HAND-5.2): what a server has to
//! say to ask one, and what it gets back. The contract is
//! `docs/reference/person-only-questions.md`.
//!
//! The answer never passes through the agent that made the call: the daemon
//! holds the call, asks in the chat itself and gives it to the server.

use std::collections::BTreeMap;
use std::time::Duration;

use pu_core::protocol::{PersonAnswer, PersonQuestion};
use rmcp::model::ElicitResult;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};

use super::clean;

/// What a client can do that has these, and what marks such a question.
pub(super) const MARK: &str = "dev.purepoint/person-only";
/// In the `_meta` of an answer that the person gave.
const ANSWERED_BY: &str = "dev.purepoint/answered-by";
/// The same, of one they didn't.
const UNANSWERED: &str = "dev.purepoint/unanswered";

/// How long they have. After that it is a no.
pub(crate) const WITHIN: Duration = Duration::from_secs(10 * 60);
/// Whoever asks them keeps that time. This is for one that never comes back.
const AT_MOST: Duration = Duration::from_secs(10 * 60 + 15);

/// One call may be asked about this often. It asks again when what it is
/// about has changed.
pub(super) const ROUNDS: usize = 16;

const LONGEST_SAID: usize = 300;
const LONGEST_APP: usize = 100;

/// A question on its way to the person.
#[derive(Debug)]
pub struct Ask {
    pub question: PersonQuestion,
    /// Closed once nobody waits for it any more.
    pub answer: oneshot::Sender<PersonAnswer>,
}

/// Where such questions go. Closed when there is nobody to ask.
pub type Asks = mpsc::Sender<Ask>;

pub(super) enum Marked {
    /// It is for whoever answers.
    No,
    Yes(PersonQuestion),
    /// It has the mark, and can't be shown for what it is.
    Wrong,
}

/// What `asks`, a request of the entry `who`, is.
pub(super) fn marked(asks: &Value, who: &str) -> Marked {
    if !mentions(asks) {
        return Marked::No;
    }
    question(asks, who).map_or(Marked::Wrong, Marked::Yes)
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

fn question(asks: &Value, who: &str) -> Option<PersonQuestion> {
    let params = &asks["params"];
    let mark = params["_meta"].get(MARK)?.as_object()?;
    if asks["method"] != "elicitation/create" || params.get("url").is_some() {
        return None;
    }
    let schema = &params["requestedSchema"];
    let fields = schema["properties"].as_object()?;
    let allow = fields.get("allow").filter(|_| fields.len() == 1)?;
    let for_job = match allow["enum"].as_array()?.as_slice() {
        [once] if once == "once" => false,
        [once, job] if once == "once" && job == "job" => true,
        _ => return None,
    };
    let app = match mark.get("app") {
        None => None,
        Some(app) => Some(plain(app.as_str()?, LONGEST_APP)?),
    };
    Some(PersonQuestion {
        id: crate::engine_state::new_id("pq"),
        entry: who.to_owned(),
        says: plain(params["message"].as_str()?, LONGEST_SAID)?,
        app,
        for_job,
    })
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
        for_job: asked.for_job,
    })
}

/// Put `question` to the person. Dropped, it is withdrawn.
pub(super) async fn put(asks: &Asks, question: PersonQuestion) -> PersonAnswer {
    let for_job = question.for_job;
    let (answer, answered) = oneshot::channel();
    if asks.send(Ask { question, answer }).await.is_err() {
        return PersonAnswer::Nobody;
    }
    match tokio::time::timeout(AT_MOST, answered).await {
        // It wasn't offered.
        Ok(Ok(PersonAnswer::Job)) if !for_job => PersonAnswer::No,
        Ok(Ok(answer)) => answer,
        Ok(Err(_)) => PersonAnswer::Nobody,
        Err(_) => PersonAnswer::Timeout,
    }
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
        PersonAnswer::No => json!({"action": "decline", "_meta": {ANSWERED_BY: "person"}}),
        PersonAnswer::Timeout => unanswered("timeout"),
        PersonAnswer::Withdrawn => unanswered("withdrawn"),
        PersonAnswer::Nobody => unanswered("nobody"),
    }
}

/// The same, for a server that waits for it in the middle of the call.
pub(super) fn result(said: PersonAnswer) -> ElicitResult {
    use rmcp::model::ElicitationAction::Cancel;
    serde_json::from_value(answer(said)).unwrap_or(ElicitResult::new(Cancel))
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

/// What the agent hears before the tool's own result.
pub(super) fn told(says: &str, answer: PersonAnswer) -> String {
    let what = match answer {
        PersonAnswer::Once | PersonAnswer::Job => return String::new(),
        PersonAnswer::No => "and said no",
        PersonAnswer::Timeout => "and didn't answer in 10 minutes, which means no",
        PersonAnswer::Withdrawn => {
            "and the question was withdrawn before an answer, which means no"
        }
        PersonAnswer::Nobody => {
            return format!(
                "PurePoint had to ask the person “{says}”, and this agent has no chat to ask in, which means no. Don't look for another way to do it: tell whoever started you."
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

    #[test]
    fn given_a_marked_question_should_take_what_it_says_whole() {
        let asked = asks(
            "Send “Offer”?",
            json!(["once", "job"]),
            json!({MARK: {"app": "Mail"}}),
        );
        let Marked::Yes(question) = marked(&asked, "hand") else {
            panic!("a question");
        };
        assert_eq!(question.says, "Send “Offer”?");
        assert_eq!(question.entry, "hand");
        assert_eq!(question.app.as_deref(), Some("Mail"));
        assert!(question.for_job);
        assert_eq!(checked(question.clone()), Some(question));
        let once = asks("Go?", json!(["once"]), json!({MARK: {}}));
        assert!(matches!(marked(&once, "it"), Marked::Yes(it) if !it.for_job));
        let other = asks("Go?", json!(["once"]), json!({"else": 1}));
        assert!(matches!(marked(&other, "it"), Marked::No));
    }

    #[test]
    fn given_a_mark_that_is_not_right_should_never_be_a_question_for_agents() {
        let mark = || json!({MARK: {}});
        let once = || json!(["once"]);
        let mut wrong = vec![
            asks(&"x".repeat(LONGEST_SAID + 1), once(), mark()),
            asks("", once(), mark()),
            asks("one\ntwo", once(), mark()),
            asks("one\u{2028}two", once(), mark()),
            asks("a\u{202e}b", once(), mark()),
            asks("Go?", json!(["yes"]), mark()),
            asks("Go?", json!(["once", "always"]), mark()),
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
            assert!(matches!(marked(&asked, "it"), Marked::Wrong), "{asked}");
        }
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
        let Marked::Yes(question) = marked(&asked, "it") else {
            panic!("a question");
        };
        let (send, mut asked) = mpsc::channel::<Ask>(1);
        let answers = async {
            let ask = asked.recv().await.unwrap();
            ask.answer.send(PersonAnswer::Job).unwrap();
        };
        let (said, ()) = tokio::join!(put(&send, question.clone()), answers);
        assert_eq!(said, PersonAnswer::No);
        drop(asked);
        assert_eq!(put(&send, question).await, PersonAnswer::Nobody);
    }
}
