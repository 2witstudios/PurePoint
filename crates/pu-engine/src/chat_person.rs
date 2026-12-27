//! Questions in a chat that only the person can answer (HAND-5.2). The daemon
//! asks them itself, for a tool that the chat's agent called: the agent's own
//! process never hears of them, and can neither ask, change nor answer one.

use std::collections::HashMap;
use std::sync::Arc;

use pu_core::conversation::{
    Decision, Event, ItemBody, ItemStatus, NoticeLevel, OptionKind, PERSON_ONLY, RequestKind,
    RequestOption, RequestStatus, RuntimeRequest, is_person_only,
};
use pu_core::protocol::{PersonAnswer, PersonQuestion};
use tokio::sync::oneshot;

use super::{ChatError, ChatSession, DriverError, Effect, Inner};

/// The most that one chat asks at a time.
const MOST: usize = 8;

/// One that waits for its answer. Whoever takes it out of
/// [`Inner::person_questions`] says what came of it.
pub(super) struct Asked {
    /// As it is shown, to the letter.
    request: RuntimeRequest,
    says: String,
    answer: oneshot::Sender<PersonAnswer>,
}

/// What wasn't allowed since the person's message `since`. An agent that asks
/// for the same again gets the same answer, or it could go on asking until
/// they press the wrong button.
#[derive(Default)]
pub(super) struct Refused {
    since: Option<String>,
    /// By what the card says, all of it.
    cards: HashMap<(String, String), PersonAnswer>,
}

/// See [`ChatSession::last_from_person`].
pub(super) fn last_from(inner: &Inner) -> Option<String> {
    use pu_core::conversation::SenderSource::{ManagedAgent, Trigger, UnresolvedAgent};
    let mut items = inner.conversation.snapshot().items.iter().rev();
    let last = items.find(|item| {
        let source = item.sender.as_ref().map(|sender| sender.source);
        matches!(item.body, ItemBody::UserMessage { .. })
            && !matches!(source, Some(ManagedAgent | UnresolvedAgent | Trigger))
    })?;
    Some(last.id.clone())
}

/// Withdraws a question that nobody waits for any more.
struct Withdraws {
    chat: Arc<ChatSession>,
    id: Option<String>,
}

impl Drop for Withdraws {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let chat = Arc::clone(&self.chat);
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { chat.end_question(&id, PersonAnswer::Withdrawn).await });
        }
    }
}

/// Whether `request` may be shown: an agent's own can't look like the
/// daemon's, nor say anything else in the place of one.
pub(super) fn may_show(inner: &Inner, request: &RuntimeRequest) -> bool {
    !is_person_only(&request.id)
        || inner
            .person_questions
            .iter()
            .any(|asked| asked.request == *request)
}

fn request(
    question: &PersonQuestion,
    machine: &str,
    turn_id: Option<String>,
    id: String,
) -> RuntimeRequest {
    let option = |id: &str, label: &str, kind| RequestOption {
        id: id.into(),
        label: label.into(),
        kind,
    };
    let mut options = vec![option("once", "Allow once", OptionKind::AllowOnce)];
    if question.for_job {
        options.push(option(
            "job",
            "Allow for this job",
            OptionKind::AllowSession,
        ));
    }
    options.push(option("no", "Don't allow", OptionKind::Deny));
    let app = question.app.iter().map(|app| format!("App: {app}\n"));
    let detail: String = app
        .chain([format!("Machine: {machine}\nAsked by: {}", question.entry)])
        .collect();
    RuntimeRequest {
        id,
        turn_id,
        item_id: None,
        kind: RequestKind::Tool,
        title: question.says.clone(),
        detail,
        reason: None,
        options,
        questions: Vec::new(),
        status: RequestStatus::Pending,
        server: None,
        url: None,
    }
}

impl ChatSession {
    /// The turn that runs now.
    pub(crate) async fn running_turn(&self) -> Option<String> {
        let inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
        turn.map(|turn| turn.id.clone())
    }

    /// Ask the person `question`, about something on `machine`, and wait for
    /// what they say. Dropped, the question is withdrawn.
    pub(crate) async fn ask_person(
        self: &Arc<Self>,
        question: &PersonQuestion,
        machine: &str,
    ) -> PersonAnswer {
        let id = format!("{PERSON_ONLY}{}", crate::engine_state::new_id("rq"));
        let (answer, answered) = oneshot::channel();
        let mut withdraws = {
            let mut inner = self.inner.lock().await;
            if inner.shutting_down || inner.person_questions.len() >= MOST {
                return PersonAnswer::Withdrawn;
            }
            let snapshot = inner.conversation.snapshot();
            let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
            let turn = turn.map(|turn| turn.id.clone());
            let request = request(question, machine, turn, id.clone());
            let since = last_from(&inner);
            if inner.person_refused.since != since {
                inner.person_refused = Refused {
                    since,
                    ..Refused::default()
                };
            }
            let card = (request.title.clone(), request.detail.clone());
            if let Some(answer) = inner.person_refused.cards.get(&card) {
                return *answer;
            }
            inner.person_questions.push(Asked {
                request: request.clone(),
                says: question.says.clone(),
                answer,
            });
            let shown = Effect::event(Event::Request { request });
            self.run(&mut inner, vec![shown]);
            Withdraws {
                chat: Arc::clone(self),
                id: Some(id.clone()),
            }
        };
        let within = crate::own_tools::person::WITHIN;
        let mut answered = std::pin::pin!(answered);
        let said = match tokio::time::timeout(within, &mut answered).await {
            Ok(said) => said,
            Err(_) => {
                // One that was given just now still counts.
                self.end_question(&id, PersonAnswer::Timeout).await;
                answered.as_mut().await
            }
        };
        withdraws.id = None;
        said.unwrap_or(PersonAnswer::Withdrawn)
    }

    /// The person's answer to the question `id`.
    pub(super) fn answer_question(
        &self,
        inner: &mut Inner,
        id: &str,
        decision: &Decision,
    ) -> Result<(), ChatError> {
        let unknown = || DriverError::UnknownRequest(id.to_owned());
        let mut all = inner.person_questions.iter();
        let asked = all.find(|asked| asked.request.id == id);
        let asked = asked.ok_or_else(unknown)?;
        let chosen = decision.option_id.as_deref().unwrap_or_default();
        let offered = asked.request.options.iter().any(|it| it.id == chosen);
        let answer = match chosen {
            "once" if offered => PersonAnswer::Once,
            "job" if offered => PersonAnswer::Job,
            "no" if offered => PersonAnswer::No,
            _ => {
                return Err(ChatError::InvalidState(
                    "Choose one of the answers that this question offers.".into(),
                ));
            }
        };
        self.end(inner, id, answer);
        Ok(())
    }

    async fn end_question(&self, id: &str, answer: PersonAnswer) {
        let mut inner = self.inner.lock().await;
        self.end(&mut inner, id, answer);
    }

    /// `answer` is what came of the question `id`, unless something already
    /// has.
    fn end(&self, inner: &mut Inner, id: &str, answer: PersonAnswer) {
        let mut all = inner.person_questions.iter_mut();
        let Some(asked) = all.find(|asked| asked.request.id == id) else {
            return;
        };
        asked.request.status = match answer {
            PersonAnswer::Once | PersonAnswer::Job | PersonAnswer::No => RequestStatus::Resolved,
            _ => RequestStatus::Cancelled,
        };
        let request = asked.request.clone();
        let card = (request.title.clone(), request.detail.clone());
        let shown = Effect::event(Event::Request { request });
        let note = Self::note(asked, answer);
        if matches!(answer, PersonAnswer::No | PersonAnswer::Timeout) {
            inner.person_refused.cards.insert(card, answer);
        }
        self.run(inner, vec![shown, note]);
        // Showing it as ended is no reason to withdraw it: that comes last.
        let mut ended = inner
            .person_questions
            .extract_if(.., |asked| asked.request.id == id);
        if let Some(asked) = ended.next() {
            let _ = asked.answer.send(answer);
        }
    }

    /// What stays in the chat of a question.
    fn note(asked: &Asked, answer: PersonAnswer) -> Effect {
        let what = match answer {
            PersonAnswer::Once => "You allowed this once",
            PersonAnswer::Job => "You allowed this for the job",
            PersonAnswer::No => "You didn't allow this",
            PersonAnswer::Timeout => "Nobody answered in 10 minutes, so this wasn't allowed",
            PersonAnswer::Withdrawn | PersonAnswer::Nobody => {
                "This was withdrawn before you answered, so it wasn't allowed"
            }
        };
        let mut item = pu_core::conversation::Item::new(
            format!("note:{}", asked.request.id),
            asked.request.turn_id.clone(),
            ItemStatus::Completed,
            ItemBody::Notice {
                level: NoticeLevel::Info,
                text: format!("{what}: {}", asked.says),
            },
        );
        item.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        Effect::event(Event::Item { item })
    }

    /// Withdraw what the chat no longer shows: the turn it was asked in is
    /// over, or the chat went on with another session.
    pub(super) fn withdraw_unseen(&self, inner: &mut Inner) {
        if inner.person_questions.is_empty() {
            return;
        }
        let shown: Vec<_> = {
            let requests = &inner.conversation.snapshot().requests;
            requests.iter().map(|request| request.id.clone()).collect()
        };
        let unseen: Vec<_> = inner
            .person_questions
            .extract_if(.., |asked| {
                asked.request.status == RequestStatus::Pending && !shown.contains(&asked.request.id)
            })
            .collect();
        let notes: Vec<_> = unseen
            .iter()
            .map(|asked| Self::note(asked, PersonAnswer::Withdrawn))
            .collect();
        for asked in unseen {
            let _ = asked.answer.send(PersonAnswer::Withdrawn);
        }
        if !notes.is_empty() {
            self.run(inner, notes);
        }
    }
}
