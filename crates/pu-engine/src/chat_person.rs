//! Questions in a chat that only the person can answer (HAND-5.2). The daemon
//! asks them itself, for a tool that the chat's agent called: the agent's own
//! process never hears of them, and can neither ask, change nor answer one.

use std::collections::HashMap;
use std::sync::{Arc, OnceLock};
use std::time::Duration;

use pu_core::conversation::{
    Decision, Event, ItemBody, ItemStatus, NoticeLevel, OptionKind, PERSON_ONLY, PERSON_PLAN,
    RequestKind, RequestOption, RequestStatus, RuntimeRequest, is_person_only, is_person_plan,
};
use pu_core::protocol::{Lasting, PersonAnswer, PersonQuestion, PlanText};
use pu_core::roles::visible;
use tokio::sync::oneshot;
use tokio::time::Instant;

use super::{ChatError, ChatSession, DriverError, Effect, Inner};
use crate::own_tools::person::{AGAIN_WITHIN, WITHIN};

/// The most that one chat asks at a time.
pub(super) const MOST: usize = 8;

/// One that waits for its answer. Whoever takes it out of
/// [`Inner::person_questions`] says what came of it.
pub(super) struct Asked {
    /// As the chat has it, to the letter: one with a plan is only stood in for.
    request: RuntimeRequest,
    /// The question itself, and its plan.
    card: RuntimeRequest,
    plan: Vec<String>,
    texts: Vec<PlanText>,
    /// What the card says of itself, without when it ends.
    said: Card,
    since: Instant,
    /// Asked again after nobody answered, so that they get no second
    /// notification: the ID of the one they got it for.
    again: Option<String>,
    /// Why nobody waits for the answer any more, if that is known.
    gone: Option<Gone>,
    /// Nobody waits for it, whether or not it is known why.
    dropped: bool,
    answer: oneshot::Sender<PersonAnswer>,
}

/// Why nobody waits for an answer any more.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum Gone {
    /// The agent ended its call.
    HungUp,
    /// The person turned on “Never ask me” on this machine.
    NeverAsks,
}

/// Set before a question is dropped, where it is known.
pub(crate) type WhyGone = Arc<OnceLock<Gone>>;

/// A question that ran out: nobody answered in time, or the agent gave up
/// before that.
#[derive(Default)]
struct RanOut {
    /// The last one that they got a notification for.
    notified: String,
    times: u8,
    open: Duration,
    /// Also once more without a notification.
    over: bool,
}

impl RanOut {
    /// Whether they had their chance to see it. One that an agent gave up at
    /// once has shown them nothing yet.
    fn was_seen(&self) -> bool {
        self.times > 1 || self.open >= AGAIN_WITHIN
    }
}

/// What wasn't allowed since the person's message `since`. An agent that asks
/// for the same again gets the same answer, or it could go on asking until
/// they press the wrong button.
#[derive(Default)]
pub(super) struct Refused {
    since: Option<String>,
    /// By what the card says, all of it.
    cards: HashMap<Card, PersonAnswer>,
    /// Until they answer anything here.
    ran_out: HashMap<Card, RanOut>,
}

/// The title, the details, the plan and the texts behind it.
type Card = (String, String, Vec<String>, Vec<PlanText>);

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
    why: WhyGone,
}

impl Drop for Withdraws {
    fn drop(&mut self) {
        let Some(id) = self.id.take() else { return };
        let chat = Arc::clone(&self.chat);
        let why = self.why.get().copied();
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            runtime.spawn(async move { chat.no_longer_awaited(&id, why).await });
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
        || inner.signed_questions.iter().any(|asked| asked.is(request))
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
    let lasting = question.lasting.as_ref();
    let labels = lasting.map(labels);
    if let Some((always, _)) = labels.filter(|_| lasting.is_some_and(|it| it.always)) {
        options.push(option(ALWAYS, always, OptionKind::AllowAlways));
    }
    options.push(option(NO, "Don't allow", OptionKind::Deny));
    if let Some((_, never)) = labels {
        options.push(option(NEVER, never, OptionKind::Deny));
    }
    let app = question.app.iter().map(|app| format!("App: {app}\n"));
    let detail: String = app
        .chain([format!("Machine: {machine}\nAsked by: {}", question.entry)])
        .chain(lasting.map(lasts))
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

/// What the chat has in the place of `card`, which brings a plan. An app that
/// doesn't know plans shows it as it is, and so do `pu`, an agent's tools and
/// notifications.
fn stand_in(card: &RuntimeRequest) -> RuntimeRequest {
    let no = |option: &RequestOption| option.id == NO;
    RuntimeRequest {
        title: "Will you look at a plan?".into(),
        detail: "Only a PurePoint app that is up to date can show it.".into(),
        options: card.options.iter().filter(|it| no(it)).cloned().collect(),
        ..card.clone()
    }
}

/// `request` as `device` shows it: what stands in for a plan says where
/// PurePoint is too old.
pub(crate) fn shown_on(request: &mut RuntimeRequest, device: &str) {
    if is_person_plan(&request.id) {
        request.detail = format!(
            "PurePoint on “{device}” is too old to show this question: it brings a whole plan. Update PurePoint there, or answer on another device whose PurePoint is up to date."
        );
    }
}

/// The answer that only refuses, for now.
pub(super) const NO: &str = "no";
/// The answers that make a rule.
const ALWAYS: &str = "always";
const NEVER: &str = "never";
/// What they mean begins after this. Nothing before it has an empty line.
const LASTS: &str = "\n\n";

/// What the two are called: for a button they aren't about the same.
fn labels(lasting: &Lasting) -> (&'static str, &'static str) {
    match lasting.about.control {
        Some(_) => ("Always, with these details", "Never this button"),
        None => ("Always", "Never"),
    }
}

/// What “Always” and “Never” mean, in PurePoint's own words: the tool that
/// asks says none of it, and what it brings has a line of its own.
fn lasts(lasting: &Lasting) -> String {
    let Lasting { about, said_of, .. } = lasting;
    let (always, never) = labels(lasting);
    let (allowed, forbidden) = (about.says(), about.never().says());
    let never_counts = format!(
        "“{never}” counts for {}, whoever started it, and for each agent it starts.",
        said_of.who
    );
    if !lasting.always {
        return format!("{LASTS}“{never}” is about this:\n{forbidden}\n{never_counts}");
    }
    let about = match allowed == forbidden {
        true => format!("“{always}” and “{never}” are about this:\n{allowed}"),
        false => format!(
            "“{always}” is about this, to the letter:\n{allowed}\n“{never}” is about this, whatever is filled in and whatever it does:\n{forbidden}"
        ),
    };
    format!(
        "{LASTS}{about}\n“{always}” counts for {}.\n{never_counts}",
        said_of.says(),
    )
}

/// What a card says of when it ends by itself. In this computer's time, so it
/// also says how long that is.
pub(super) fn ends(within: Duration) -> String {
    let at = chrono::Local::now() + within;
    let minutes = within.as_secs() / 60;
    format!(
        "\nOpen until: {}, for {minutes} minutes. No answer by then is a no",
        at.format("%H:%M")
    )
}

/// Whether `decision` only refuses what the question `request_id` asks for. A
/// phone or a computer that isn't confirmed yet may say that too.
pub(crate) fn only_refuses(request_id: &str, decision: &Decision) -> bool {
    is_person_only(request_id) && decision.option_id.as_deref() == Some(NO)
}

/// Whether `decision` makes a rule, which is made only at the machine it is
/// for, or on a phone.
pub(crate) fn is_for_good(request_id: &str, decision: &Decision) -> bool {
    let chosen = decision.option_id.as_deref();
    is_person_only(request_id) && matches!(chosen, Some(ALWAYS | NEVER))
}

/// `request` as another machine of the person's shows it: without what can
/// only be said here.
pub(crate) fn shown_elsewhere(request: &mut RuntimeRequest) {
    if !is_person_only(&request.id) {
        return;
    }
    request
        .options
        .retain(|option| ![ALWAYS, NEVER].contains(&option.id.as_str()));
    if let Some(at) = request.detail.find(LASTS) {
        request.detail.truncate(at);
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
    /// what they say. Dropped, the question is withdrawn, and the chat says
    /// `why` as far as that is known.
    pub(crate) async fn ask_person(
        self: &Arc<Self>,
        question: &PersonQuestion,
        machine: &str,
        why: WhyGone,
    ) -> PersonAnswer {
        let is = match question.plan.is_empty() {
            true => PERSON_ONLY,
            false => PERSON_PLAN,
        };
        let id = format!("{is}{}", crate::engine_state::new_id("rq"));
        let (answer, answered) = oneshot::channel();
        let (mut withdraws, within) = {
            let mut inner = self.inner.lock().await;
            if inner.shutting_down
                || inner.person_questions.len() + inner.signed_questions.len() >= MOST
            {
                return PersonAnswer::Withdrawn;
            }
            let snapshot = inner.conversation.snapshot();
            let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
            let turn = turn.map(|turn| turn.id.clone());
            let mut asks = request(question, machine, turn, id.clone());
            let plan: Vec<_> = question.plan.iter().map(|it| visible(it)).collect();
            let since = last_from(&inner);
            if inner.person_refused.since != since {
                inner.person_refused = Refused {
                    since,
                    ..Refused::default()
                };
            }
            let texts = question.texts.iter().map(|it| PlanText {
                line: it.line,
                text: it
                    .text
                    .split('\n')
                    .map(visible)
                    .collect::<Vec<_>>()
                    .join("\n"),
            });
            let texts: Vec<_> = texts.collect();
            let (title, detail) = (asks.title.clone(), asks.detail.clone());
            let card = (title, detail, plan.clone(), texts.clone());
            if let Some(answer) = inner.person_refused.cards.get(&card) {
                return *answer;
            }
            let ran_out = inner.person_refused.ran_out.get(&card);
            if ran_out.is_some_and(|it| it.over) {
                return PersonAnswer::Timeout;
            }
            let again = ran_out.filter(|it| it.was_seen());
            let again = again.map(|it| it.notified.clone());
            // Less, so that also an agent that waits no longer than the
            // first took hears that nobody is there.
            let within = again.as_ref().map_or(WITHIN, |_| AGAIN_WITHIN);
            let first = asks.detail.find(LASTS).unwrap_or(asks.detail.len());
            asks.detail.insert_str(first, &ends(within));
            let request = match plan.is_empty() {
                true => asks.clone(),
                false => stand_in(&asks),
            };
            inner.person_questions.push(Asked {
                request: request.clone(),
                card: asks,
                plan,
                texts,
                said: card,
                since: Instant::now(),
                again: again.clone(),
                gone: None,
                dropped: false,
                answer,
            });
            if let Some(notified) = again
                && let Ok(mut all) = self.asked_again.lock()
            {
                all.insert(id.clone(), notified);
            }
            let shown = Effect::event(Event::Request { request });
            self.run(&mut inner, vec![shown]);
            let withdraws = Withdraws {
                chat: Arc::clone(self),
                id: Some(id.clone()),
                why,
            };
            (withdraws, within)
        };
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

    /// The question that `id` stands in for, its plan, and the texts behind it.
    pub(crate) async fn plan(
        &self,
        id: &str,
    ) -> Result<(RuntimeRequest, Vec<String>, Vec<PlanText>), ChatError> {
        let inner = self.inner.lock().await;
        let mut all = inner.person_questions.iter();
        all.find(|asked| asked.request.id == id && !asked.plan.is_empty())
            .map(|it| (it.card.clone(), it.plan.clone(), it.texts.clone()))
            .ok_or_else(|| DriverError::UnknownRequest(id.to_owned()).into())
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
        let offered = asked.card.options.iter().any(|it| it.id == chosen);
        let answer = match chosen {
            "once" if offered => PersonAnswer::Once,
            "job" if offered => PersonAnswer::Job,
            ALWAYS if offered => PersonAnswer::Always,
            NO if offered => PersonAnswer::No,
            NEVER if offered => PersonAnswer::Never,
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

    /// The person answered something here, so they are there.
    pub(crate) async fn person_is_there(&self) {
        self.inner.lock().await.person_refused.ran_out.clear();
    }

    /// The event that the open question `id` is for whoever notifies the
    /// person, who are told of each only once.
    pub(crate) fn event_of_question(&self, id: &str) -> String {
        let again = self.asked_again.lock().ok();
        let notified = again.and_then(|all| all.get(id).cloned());
        notified.unwrap_or_else(|| id.to_owned())
    }

    /// Whether the open question `id` is one that they had a notification for
    /// before.
    pub(crate) fn is_asked_again(&self, id: &str) -> bool {
        self.asked_again
            .lock()
            .is_ok_and(|all| all.contains_key(id))
    }

    async fn no_longer_awaited(&self, id: &str, why: Option<Gone>) {
        let mut inner = self.inner.lock().await;
        let mut all = inner.person_questions.iter_mut();
        if let Some(asked) = all.find(|asked| asked.request.id == id) {
            asked.gone = why;
            asked.dropped = true;
        }
        self.end(&mut inner, id, PersonAnswer::Withdrawn);
    }

    /// `answer` is what came of the question `id`, unless something already
    /// has.
    fn end(&self, inner: &mut Inner, id: &str, answer: PersonAnswer) {
        let mut all = inner.person_questions.iter_mut();
        let Some(asked) = all.find(|asked| asked.request.id == id) else {
            return;
        };
        asked.request.status = match answer {
            PersonAnswer::Once
            | PersonAnswer::Job
            | PersonAnswer::Always
            | PersonAnswer::No
            | PersonAnswer::Never => RequestStatus::Resolved,
            PersonAnswer::Timeout
            | PersonAnswer::Withdrawn
            | PersonAnswer::Nobody
            | PersonAnswer::NoPlan => RequestStatus::Cancelled,
        };
        let request = asked.request.clone();
        let card = asked.said.clone();
        let again = asked.again.is_some();
        let open = asked.since.elapsed();
        let ran_out = answer == PersonAnswer::Timeout || asked.gone == Some(Gone::HungUp);
        let shown = Effect::event(Event::Request { request });
        let mut effects = vec![shown];
        match answer {
            // What came of these is said once it is kept.
            PersonAnswer::Always | PersonAnswer::Never => {}
            _ => effects.push(Self::note(asked, answer)),
        }
        match answer {
            PersonAnswer::No => {
                inner.person_refused.cards.insert(card, answer);
            }
            // Its rule is made once: they may take that back.
            PersonAnswer::Never => {
                inner.person_refused.cards.insert(card, PersonAnswer::No);
            }
            _ if ran_out => {
                let it = inner.person_refused.ran_out.entry(card).or_default();
                // Not if they answered something else meanwhile.
                it.over = again && it.times > 0;
                it.times = it.times.saturating_add(1);
                it.open += open;
                if !it.over {
                    it.notified = id.to_owned();
                }
            }
            _ => {}
        }
        self.run(inner, effects);
        // Showing it as ended is no reason to withdraw it: that comes last.
        let mut ended = inner
            .person_questions
            .extract_if(.., |asked| asked.request.id == id);
        if let Some(asked) = ended.next() {
            let _ = asked.answer.send(answer);
        }
        self.no_longer_asked(id);
    }

    fn no_longer_asked(&self, id: &str) {
        if let Ok(mut all) = self.asked_again.lock() {
            all.remove(id);
        }
    }

    /// Say in the chat what came of `answer` to `question`, which was to last:
    /// it is `kept`, or it counted just now.
    pub(crate) async fn note_for_good(
        &self,
        question: &PersonQuestion,
        answer: PersonAnswer,
        kept: bool,
    ) {
        let what = match (answer == PersonAnswer::Always, kept) {
            (true, true) => "You allowed this from now on",
            (false, true) => "You never allow this from now on",
            (true, false) => {
                "You allowed this, but PurePoint couldn't keep that, so it counted only once"
            }
            (false, false) => {
                "You didn't allow this, but PurePoint couldn't keep that from now on, so an agent may ask again"
            }
        };
        let lasting = question.lasting.as_ref().filter(|_| kept);
        let about = lasting.map(|it| match answer {
            PersonAnswer::Never => it.about.never().says(),
            _ => it.about.says(),
        });
        let about = about.unwrap_or_else(|| question.says.clone());
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
        let turn = turn.map(|turn| turn.id.clone());
        let note = Self::notice(&question.id, turn, format!("{what}: {about}"));
        self.run(&mut inner, vec![note]);
    }

    /// The tool `entry` asks at the screen of `machine`: nobody can answer it
    /// here.
    pub(crate) async fn note_window(
        &self,
        entry: &str,
        machine: &str,
        window: &crate::own_tools::Window,
    ) {
        let crate::own_tools::Window { why, seconds } = window;
        let why = crate::own_tools::one_line(why);
        let text = format!(
            "`{entry}` has a question on {machine}'s screen, because {why}. Answer it there within {seconds} s; no answer is a no."
        );
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
        let turn = turn.map(|turn| turn.id.clone());
        let note = Self::notice(&pu_core::id::session_id(), turn, text);
        self.run(&mut inner, vec![note]);
    }

    /// A call ended because the person allows less by now. Said once in a turn.
    pub(crate) async fn note_stopped(&self, why: &str) {
        let mut inner = self.inner.lock().await;
        let snapshot = inner.conversation.snapshot();
        let turn = snapshot.turn.as_ref().filter(|_| snapshot.is_running());
        let turn = turn.map(|turn| turn.id.clone());
        let of = turn.clone().unwrap_or_else(pu_core::id::session_id);
        let note = Self::notice(&format!("{of}:{why}"), turn, why.to_owned());
        self.run(&mut inner, vec![note]);
    }

    /// What stays in the chat of a question.
    fn note(asked: &Asked, answer: PersonAnswer) -> Effect {
        let in_time = match asked.again {
            Some(_) => "Nobody answered in 5 minutes this time, so this wasn't allowed",
            None => "Nobody answered in 10 minutes, so this wasn't allowed",
        };
        let what = match answer {
            PersonAnswer::Once | PersonAnswer::Always => "You allowed this once",
            PersonAnswer::Job => "You allowed this for the job",
            PersonAnswer::No | PersonAnswer::Never => "You didn't allow this",
            PersonAnswer::Timeout => in_time,
            PersonAnswer::Withdrawn if asked.gone == Some(Gone::HungUp) => {
                "The agent stopped waiting for your answer, so you didn't allow this"
            }
            PersonAnswer::Withdrawn if asked.gone == Some(Gone::NeverAsks) => {
                "You turned on “Never ask me”, so this was allowed, unless one of your rules says never"
            }
            // What it was about may be done all the same: on another machine
            // they may have turned that on.
            PersonAnswer::Withdrawn if asked.dropped => {
                "This question ended before you answered it"
            }
            PersonAnswer::Withdrawn | PersonAnswer::Nobody | PersonAnswer::NoPlan => {
                "This was withdrawn before you answered, so it wasn't allowed"
            }
        };
        let request = &asked.request;
        let text = format!("{what}: {}", asked.card.title);
        Self::notice(&request.id, request.turn_id.clone(), text)
    }

    pub(super) fn notice(of: &str, turn_id: Option<String>, text: String) -> Effect {
        let mut item = pu_core::conversation::Item::new(
            format!("note:{of}"),
            turn_id,
            ItemStatus::Completed,
            ItemBody::Notice {
                level: NoticeLevel::Info,
                text,
            },
        );
        item.ended_at_ms = Some(chrono::Utc::now().timestamp_millis());
        Effect::event(Event::Item { item })
    }

    /// Withdraw what the chat no longer shows: the turn it was asked in is
    /// over, or the chat went on with another session.
    pub(super) fn withdraw_unseen(&self, inner: &mut Inner) {
        self.withdraw_unseen_signed(inner);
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
            self.no_longer_asked(&asked.request.id);
            let _ = asked.answer.send(PersonAnswer::Withdrawn);
        }
        if !notes.is_empty() {
            self.run(inner, notes);
        }
    }
}
