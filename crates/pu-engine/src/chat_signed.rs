//! Questions in a chat that the person answers on their phone with a
//! signature (HAND-5.3, `own_tools/signed.rs`). The chat only says that there
//! is one: a yes takes the signature, and everything else can only refuse.

use std::sync::{Arc, OnceLock};

use pu_core::conversation::{
    Decision, Event, OptionKind, PERSON_SIGNED, RequestKind, RequestOption, RequestStatus,
    RuntimeRequest,
};
use tokio::sync::oneshot;

use super::person::{MOST, NO, ends};
use super::{ChatError, ChatSession, DriverError, Effect, Inner};
use crate::own_tools::person::WITHIN;
use crate::own_tools::signed::{Ask, How, Question, Said};

/// One that waits for its answer.
pub(super) struct Asked {
    request: RuntimeRequest,
    question: Question,
    machine: String,
    answer: oneshot::Sender<Said>,
}

impl Asked {
    /// Whether the chat may show `request`: it is this one, to the letter.
    pub(super) fn is(&self, request: &RuntimeRequest) -> bool {
        self.request == *request
    }

    /// Shows it as over, and says in the chat what came of it.
    fn end(&mut self, said: &Said, how: Option<How>) -> [Effect; 2] {
        let (entry, machine) = (&self.question.entry, &self.machine);
        let what = match (said, how) {
            // The tool has the last word on it.
            (Said::Yes(_), _) => "Your answer was sent from your phone",
            (Said::No, _) => "You didn't allow this",
            (Said::Nobody, Some(How::Window)) => "This was answered on that computer",
            (Said::Nobody, Some(How::Time)) => {
                "Nobody answered in 10 minutes, so this wasn't allowed"
            }
            (Said::Nobody, Some(How::Stopped)) => {
                "Agents were stopped on that computer, so this wasn't done"
            }
            (Said::Nobody, Some(How::Locked)) => {
                "That computer was locked, so this can't be done now"
            }
            (Said::Nobody, Some(How::Gone) | None) => "This question ended before you answered it",
        };
        let text = format!("{what}: a question of `{entry}` on {machine}");
        let request = &mut self.request;
        request.status = match said {
            Said::Yes(_) | Said::No => RequestStatus::Resolved,
            Said::Nobody => RequestStatus::Cancelled,
        };
        // A phone that shows it closes it for this.
        request.reason = Some(what.into());
        let note = ChatSession::notice(&request.id, request.turn_id.clone(), text);
        let request = request.clone();
        [Effect::event(Event::Request { request }), note]
    }
}

/// Ends a question that nobody waits for any more.
struct Withdraws {
    chat: Arc<ChatSession>,
    id: String,
    how: Arc<OnceLock<How>>,
}

impl Drop for Withdraws {
    fn drop(&mut self) {
        let (chat, id) = (Arc::clone(&self.chat), std::mem::take(&mut self.id));
        let how = self.how.get().copied();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move {
                let mut inner = chat.inner.lock().await;
                chat.end_signed(&mut inner, &id, Said::Nobody, how);
            });
        }
    }
}

fn request(
    question: &Question,
    machine: &str,
    turn_id: Option<String>,
    id: String,
) -> RuntimeRequest {
    let entry = &question.entry;
    RuntimeRequest {
        id,
        turn_id,
        item_id: None,
        kind: RequestKind::Tool,
        // Nothing in it is the question's: only the phone can show all of it.
        title: format!("An agent needs your leave on {machine}"),
        detail: format!(
            "Answer on a phone that is connected to `{entry}` there, or in its own window on that computer. Here you can only say no.\nMachine: {machine}\nAsked by: {entry}{}",
            ends(WITHIN)
        ),
        reason: None,
        options: vec![RequestOption {
            id: NO.into(),
            label: "Don't allow".into(),
            kind: OptionKind::Deny,
        }],
        questions: Vec::new(),
        status: RequestStatus::Pending,
        server: None,
        url: None,
    }
}

impl ChatSession {
    /// Put a question to the person's phones, and wait until it is over.
    /// Dropped, it is withdrawn.
    pub(crate) async fn ask_signed(self: &Arc<Self>, ask: Ask, machine: &str) {
        let Ask {
            question,
            mut answer,
            how,
        } = ask;
        let id = format!("{PERSON_SIGNED}{}", crate::engine_state::new_id("rq"));
        let (tell, told) = oneshot::channel();
        {
            let mut inner = self.inner.lock().await;
            let open = inner.person_questions.len() + inner.signed_questions.len();
            if inner.shutting_down || open >= MOST {
                return;
            }
            let snapshot = inner.conversation.snapshot();
            let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
            let turn = turn.map(|turn| turn.id.clone());
            let request = request(&question, machine, turn, id.clone());
            inner.signed_questions.push(Asked {
                request: request.clone(),
                question,
                machine: machine.to_owned(),
                answer: tell,
            });
            self.run(&mut inner, vec![Effect::event(Event::Request { request })]);
        }
        let withdraws = Withdraws {
            chat: Arc::clone(self),
            id,
            how,
        };
        tokio::select! {
            biased;
            said = told => {
                let _ = answer.send(said.unwrap_or(Said::Nobody));
            }
            () = answer.closed() => {}
        }
        drop(withdraws);
    }

    /// The question that `id` stands in for, and the machine it is about.
    pub(crate) async fn signed(&self, id: &str) -> Result<(Question, String), ChatError> {
        let inner = self.inner.lock().await;
        let mut all = inner.signed_questions.iter();
        let asked = all.find(|asked| asked.request.id == id);
        asked
            .map(|asked| (asked.question.clone(), asked.machine.clone()))
            .ok_or_else(|| DriverError::UnknownRequest(id.to_owned()).into())
    }

    /// The person's yes to the question `id`: what they allow, their phone's
    /// key and its signature. A wrong one leaves the question open.
    pub(crate) async fn sign(
        &self,
        id: &str,
        (allow, key, signature): (&str, &str, &str),
    ) -> Result<(), ChatError> {
        let mut inner = self.inner.lock().await;
        let mut all = inner.signed_questions.iter();
        let asked = all.find(|asked| asked.request.id == id);
        let asked = asked.ok_or_else(|| DriverError::UnknownRequest(id.to_owned()))?;
        let yes = asked.question.yes(allow, key, signature);
        let yes = yes.ok_or_else(|| {
            ChatError::InvalidState(
                "The signature isn't right for this question, or this phone isn't connected to that computer. The question is still open.".into(),
            )
        })?;
        self.end_signed(&mut inner, id, Said::Yes(yes), None);
        Ok(())
    }

    /// The answer `decision` to the question `id`, which can only be a no.
    pub(super) fn refuse_signed(
        &self,
        inner: &mut Inner,
        id: &str,
        decision: &Decision,
    ) -> Result<(), ChatError> {
        if !inner.signed_questions.iter().any(|it| it.request.id == id) {
            return Err(DriverError::UnknownRequest(id.to_owned()).into());
        }
        if decision.option_id.as_deref() != Some(NO) {
            return Err(ChatError::InvalidState(
                "A yes to this takes a phone that is connected to that computer.".into(),
            ));
        }
        self.end_signed(inner, id, Said::No, None);
        Ok(())
    }

    /// What came of the question `id`, unless something already has.
    fn end_signed(&self, inner: &mut Inner, id: &str, said: Said, how: Option<How>) {
        let mut all = inner.signed_questions.iter_mut();
        let Some(asked) = all.find(|asked| asked.request.id == id) else {
            return;
        };
        let effects = asked.end(&said, how);
        // Only what is among them can be shown, so it goes after that.
        self.run(inner, effects.into());
        let mut ended = inner
            .signed_questions
            .extract_if(.., |asked| asked.request.id == id);
        if let Some(asked) = ended.next() {
            let _ = asked.answer.send(said);
        }
    }

    /// [`Self::withdraw_unseen`], for these.
    pub(super) fn withdraw_unseen_signed(&self, inner: &mut Inner) {
        if inner.signed_questions.is_empty() {
            return;
        }
        let shown: Vec<_> = {
            let requests = &inner.conversation.snapshot().requests;
            requests.iter().map(|request| request.id.clone()).collect()
        };
        let unseen: Vec<_> = inner
            .signed_questions
            .extract_if(.., |asked| {
                asked.request.status == RequestStatus::Pending && !shown.contains(&asked.request.id)
            })
            .collect();
        let notes: Vec<_> = unseen
            .into_iter()
            .map(|mut asked| {
                let [_, note] = asked.end(&Said::Nobody, None);
                let _ = asked.answer.send(Said::Nobody);
                note
            })
            .collect();
        if !notes.is_empty() {
            self.run(inner, notes);
        }
    }
}
