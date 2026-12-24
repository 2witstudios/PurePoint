//! Chat triggers: one event, one action and how often, set on one chat.

use std::collections::HashMap;

use serde::{Deserialize, Serialize};

/// Something that happened to a chat or to its pull request.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TriggerEvent {
    TurnFinished,
    ChecksFailed,
    ChecksPassed,
    Review,
    Conflict,
    Closed,
}

impl TriggerEvent {
    /// An event of the chat's pull request.
    pub fn is_pull_request(self) -> bool {
        self != Self::TurnFinished
    }

    /// What every app calls a trigger on this event.
    pub fn title(self) -> &'static str {
        match self {
            Self::TurnFinished => "Turn finishes",
            Self::ChecksFailed => "Checks fail",
            Self::ChecksPassed => "Checks pass",
            Self::Review => "Review or comment",
            Self::Conflict => "Merge conflict",
            Self::Closed => "Merged or closed",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TriggerRepeat {
    /// Fires, then switches off.
    Once,
    /// Fires on every occurrence, except turns that a trigger started.
    Every,
    /// Runs its check after each turn and sends the failure back, until it passes.
    UntilPasses,
    /// Sends its message after each turn, until the agent says it is done.
    UntilDone,
}

impl TriggerRepeat {
    pub fn is_loop(self) -> bool {
        matches!(self, Self::UntilPasses | Self::UntilDone)
    }

    /// The round limit of a loop that names none.
    fn default_limit(self) -> Option<u32> {
        match self {
            Self::UntilPasses => Some(3),
            Self::UntilDone => Some(20),
            Self::Once | Self::Every => None,
        }
    }
}

/// `text` is what is sent; `prompt` names the saved prompt it came from.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerMessage {
    pub text: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub prompt: Option<String>,
}

/// What a trigger does. `M` is its message: [`TriggerMessage`] once stored,
/// [`MessageDraft`] on the way in.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case")]
pub enum TriggerAction<M = TriggerMessage> {
    Send {
        message: M,
    },
    /// Passes when `command` exits with `expect_exit` (0 when unset).
    Run {
        command: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        expect_exit: Option<i32>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        timeout_secs: Option<u64>,
        /// Sent with the output when the check fails.
        #[serde(default = "none", skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        on_fail: Option<M>,
    },
}

/// `#[serde(default)]` on a generic field would ask for `M: Default`.
fn none<M>() -> Option<M> {
    None
}

/// A trigger's settings. `limit` is the most rounds of a loop.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerSpec<M = TriggerMessage> {
    pub event: TriggerEvent,
    pub action: TriggerAction<M>,
    pub repeat: TriggerRepeat,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub limit: Option<u32>,
}

/// A trigger as a client writes it.
pub type TriggerDraft = TriggerSpec<MessageDraft>;

/// Text, kept as it is, or a saved prompt to copy when the trigger is added.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(untagged)]
pub enum MessageDraft {
    Text {
        text: String,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        prompt: Option<String>,
    },
    Prompt {
        prompt: String,
        #[serde(default, skip_serializing_if = "HashMap::is_empty")]
        #[cfg_attr(feature = "ts", ts(as = "Option<HashMap<String, String>>", optional))]
        variables: HashMap<String, String>,
    },
}

/// Why a trigger's settings can't be used.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum InvalidTrigger {
    #[error("until_passes needs turn_finished and a check to run")]
    UntilPasses,
    #[error("until_done needs turn_finished and a message to send")]
    UntilDone,
    #[error("limit only applies to until_passes and until_done")]
    LimitWithoutLoop,
    #[error("limit must be from 1 to {MAX_ROUNDS}")]
    LimitOutOfRange,
    #[error("the message is empty")]
    EmptyMessage,
    #[error("a trigger can't send /new, /clear or /resume")]
    SessionCommand,
    #[error("the command is empty")]
    EmptyCommand,
    #[error("timeout must be more than 0")]
    ZeroTimeout,
}

const MAX_ROUNDS: u32 = 100;

impl TriggerSpec {
    /// The only place that decides which settings go together.
    pub fn validate(&self) -> Result<(), InvalidTrigger> {
        let on_turn = self.event == TriggerEvent::TurnFinished;
        let runs = matches!(self.action, TriggerAction::Run { .. });
        match self.repeat {
            TriggerRepeat::UntilPasses if !(on_turn && runs) => {
                return Err(InvalidTrigger::UntilPasses);
            }
            TriggerRepeat::UntilDone if !on_turn || runs => return Err(InvalidTrigger::UntilDone),
            _ => {}
        }
        match self.limit {
            Some(_) if !self.repeat.is_loop() => return Err(InvalidTrigger::LimitWithoutLoop),
            Some(limit) if !(1..=MAX_ROUNDS).contains(&limit) => {
                return Err(InvalidTrigger::LimitOutOfRange);
            }
            _ => {}
        }
        let message = match &self.action {
            TriggerAction::Send { message } => Some(message),
            TriggerAction::Run { command, .. } if command.trim().is_empty() => {
                return Err(InvalidTrigger::EmptyCommand);
            }
            TriggerAction::Run {
                timeout_secs: Some(0),
                ..
            } => return Err(InvalidTrigger::ZeroTimeout),
            TriggerAction::Run { on_fail, .. } => on_fail.as_ref(),
        };
        match message.map(|message| message.text.split_whitespace().next()) {
            Some(None) => Err(InvalidTrigger::EmptyMessage),
            // The chat takes these for itself: they reach no agent.
            Some(Some("/new" | "/clear" | "/resume")) => Err(InvalidTrigger::SessionCommand),
            _ => Ok(()),
        }
    }

    /// The most rounds this loop runs; `None` when it isn't a loop.
    pub fn round_limit(&self) -> Option<u32> {
        self.repeat
            .default_limit()
            .map(|default| self.limit.unwrap_or(default))
    }

    /// What the status calls this trigger's work: its saved prompt, or its
    /// check cut to two words.
    fn work(&self) -> Option<String> {
        match &self.action {
            TriggerAction::Send { message } => message.prompt.clone(),
            TriggerAction::Run { command, .. } => {
                let words: Vec<_> = command.split_whitespace().take(2).collect();
                Some(words.join(" "))
            }
        }
    }
}

impl<M> TriggerSpec<M> {
    /// The command it stores, if it runs one.
    pub fn command(&self) -> Option<&str> {
        match &self.action {
            TriggerAction::Run { command, .. } => Some(command),
            TriggerAction::Send { .. } => None,
        }
    }

    /// The same settings with each message put through `message`.
    pub fn try_map<N, E>(
        self,
        mut message: impl FnMut(M) -> Result<N, E>,
    ) -> Result<TriggerSpec<N>, E> {
        Ok(TriggerSpec {
            event: self.event,
            action: match self.action {
                TriggerAction::Send { message: draft } => TriggerAction::Send {
                    message: message(draft)?,
                },
                TriggerAction::Run {
                    command,
                    expect_exit,
                    timeout_secs,
                    on_fail,
                } => TriggerAction::Run {
                    command,
                    expect_exit,
                    timeout_secs,
                    on_fail: on_fail.map(message).transpose()?,
                },
            },
            repeat: self.repeat,
            limit: self.limit,
        })
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum TriggerOutcome {
    Sent,
    Passed,
    Failed,
    Done,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerResult {
    pub at_ms: i64,
    pub outcome: TriggerOutcome,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PauseReason {
    Limit,
    Stuck,
    Stopped,
    TurnFailed,
    CheckError,
    DeliveryUncertain,
    /// The daemon ended, or the chat was suspended, while the agent worked on
    /// the message.
    CutShort,
    /// Converted from a trigger whose check had no retries: a loop has at
    /// least one round, so the person decides.
    NoRetries,
    /// The name it has in manifests is from when only comments counted.
    #[serde(rename = "comment_limit")]
    WakeLimit,
    GithubFailures,
    GithubUnavailable,
    /// The project's manifest is in Git, so whoever wrote the branch may have
    /// written the trigger.
    ManifestTracked,
    /// Git can't say whether the manifest is in it.
    GitUnreadable,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerPause {
    pub reason: PauseReason,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub detail: Option<String>,
    pub at_ms: i64,
    /// Triggers below wait for it. Worked out for each answer, never stored.
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
    #[cfg_attr(feature = "ts", ts(optional, as = "Option<bool>"))]
    pub holds: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Trigger {
    /// `tr-…`
    pub id: String,
    pub spec: TriggerSpec,
    pub enabled: bool,
    /// Messages a loop has sent since it started.
    pub round: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub last: Option<TriggerResult>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub paused: Option<TriggerPause>,
}

impl Trigger {
    pub fn new(spec: TriggerSpec) -> Self {
        Self {
            id: crate::id::trigger_id(),
            spec,
            enabled: true,
            round: 0,
            last: None,
            paused: None,
        }
    }

    /// Switched on and not paused.
    pub fn is_on(&self) -> bool {
        self.enabled && self.paused.is_none()
    }

    /// Something other than the person paused it, so its step isn't finished
    /// and the turn-finished triggers below wait until a person resumes it,
    /// turns it off or removes it (TRIG-003).
    pub fn holds(&self) -> bool {
        self.spec.event == TriggerEvent::TurnFinished
            && self.enabled
            && self
                .paused
                .as_ref()
                .is_some_and(|pause| pause.reason != PauseReason::Stopped)
    }

    /// The one short line under its title, or `None` when a person switched
    /// it off or it has not fired. `tests/fixtures/triggers/rows.json` has
    /// the words.
    pub fn status(&self, now_ms: i64) -> Option<String> {
        if let Some(pause) = &self.paused {
            let mut words = self.pause_words(pause);
            if pause.holds {
                words.push_str(" · those below wait for it");
            }
            return Some(words);
        }
        if let Some(limit) = self.spec.round_limit()
            && self.enabled
            && self.round > 0
        {
            let round = self.round;
            return Some(match self.spec.work() {
                Some(work) => format!("{work}, round {round} of {limit}"),
                None => format!("Round {round} of {limit}"),
            });
        }
        let last = self.last?;
        let when = ago(now_ms - last.at_ms);
        let work = self.spec.work().unwrap_or_default();
        Some(match last.outcome {
            TriggerOutcome::Sent => when,
            TriggerOutcome::Done => format!("Done {when}"),
            TriggerOutcome::Passed => format!("{work} passed {when}"),
            TriggerOutcome::Failed => format!("{work} failed {when}"),
        })
    }

    fn pause_words(&self, pause: &TriggerPause) -> String {
        let why = match pause.reason {
            PauseReason::Stuck => {
                return match &pause.detail {
                    Some(reason) => format!("Stuck: {reason}"),
                    None => "Stuck".into(),
                };
            }
            PauseReason::Limit => match self.spec.round_limit().unwrap_or(self.round) {
                1 => "1 round reached",
                limit => return format!("Paused: {limit} rounds reached"),
            },
            PauseReason::Stopped => "you stopped it",
            PauseReason::TurnFailed => "the turn failed",
            PauseReason::CheckError => "the check couldn't start",
            PauseReason::DeliveryUncertain => "the message may not have arrived",
            PauseReason::CutShort => "its turn was cut short",
            PauseReason::NoRetries => "its old trigger allowed no retries",
            PauseReason::WakeLimit => "10 pull request updates in a row",
            PauseReason::GithubFailures => "can't read GitHub",
            PauseReason::GithubUnavailable => "gh is missing or signed out",
            PauseReason::ManifestTracked => ".pu/manifest-v2.json is in Git",
            PauseReason::GitUnreadable => "can't read Git",
        };
        format!("Paused: {why}")
    }
}

fn ago(elapsed_ms: i64) -> String {
    match elapsed_ms / 60_000 {
        ..1 => "just now".into(),
        minutes @ 1..60 => format!("{minutes} min ago"),
        minutes @ 60..1440 => format!("{} h ago", minutes / 60),
        minutes => format!("{} d ago", minutes / 1440),
    }
}

/// One time a trigger's event happened. `key` is its stable identity (a turn,
/// or a check on a head commit); `facts` go below the message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerOccurrence {
    pub event: TriggerEvent,
    pub key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub facts: String,
}

/// A message on its way to the chat, and what sending it means.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct TriggerSend {
    pub request_id: String,
    pub outcome: TriggerOutcome,
    /// How many of the waiting events, oldest first, it tells the agent about.
    pub events: usize,
    /// How many earlier events it says were left out.
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_zero")]
    pub left_out: usize,
}

/// The most occurrences a trigger keeps waiting for one message (C3.4), so
/// the manifest stays small.
pub const MAX_WAITING: usize = 20;

/// A trigger with what only the daemon needs to run it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct StoredTrigger {
    #[serde(flatten)]
    pub trigger: Trigger,
    /// Its turn in the current pass over the turn-finished triggers.
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
    pub due: bool,
    /// Its message is being handed to the chat. Saved first, so that after a
    /// restart the chat's receipt says whether it was.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sending: Option<TriggerSend>,
    /// The request ID of its message whose turn has not ended yet.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sent: Option<String>,
    /// Occurrences to act on once the chat is idle: the newest
    /// [`MAX_WAITING`], besides those a message is being handed over with.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub waiting: Vec<TriggerOccurrence>,
    /// Older occurrences dropped to keep `waiting` within [`MAX_WAITING`]:
    /// the next message says how many; handing it over takes off what it
    /// said, so any dropped meanwhile are said next time (C3.5).
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_zero")]
    pub left_out: usize,
    /// Keys of the occurrences it has taken, oldest first.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub taken: Vec<String>,
}

impl StoredTrigger {
    /// Off, with nothing left to do or say once it is switched on again.
    pub fn switch_off(&mut self) {
        if self.trigger.enabled {
            // One that finished by itself keeps its result.
            self.trigger.last = None;
        }
        self.trigger.enabled = false;
        self.trigger.paused = None;
        self.trigger.round = 0;
        self.due = false;
        self.sending = None;
        self.sent = None;
        self.waiting.clear();
        self.left_out = 0;
    }
}

impl From<Trigger> for StoredTrigger {
    fn from(trigger: Trigger) -> Self {
        Self {
            trigger,
            due: false,
            sending: None,
            sent: None,
            waiting: Vec::new(),
            left_out: 0,
            taken: Vec::new(),
        }
    }
}

/// What a status report says about a chat's triggers. The list itself is
/// fetched when `revision` changes.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct TriggerSummary {
    /// Triggers switched on and not paused.
    pub on: u32,
    pub paused: u32,
    pub revision: u64,
    pub offer_pr_events: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum PullRequestState {
    Open,
    Merged,
    Closed,
}

/// The pull request whose head is the chat's worktree branch.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PullRequestLink {
    pub number: u64,
    pub url: String,
    pub title: String,
    pub state: PullRequestState,
}

/// What subscribing to a chat's pull request events stands for (TRIG-2.7,
/// C2.5): checks fail, review or comment and merge conflict, in that order,
/// each every time, with the starter words of contract C4
/// (`tests/fixtures/triggers/starters.json`). Only the daemon subscribes.
pub fn pr_event_subscription() -> Vec<TriggerSpec> {
    [
        (
            TriggerEvent::ChecksFailed,
            "Fix the failing checks, then push.",
        ),
        (TriggerEvent::Review, "Address the new feedback, then push."),
        (
            TriggerEvent::Conflict,
            "Merge the base branch and resolve the conflicts.",
        ),
    ]
    .into_iter()
    .map(|(event, text)| TriggerSpec {
        event,
        action: TriggerAction::Send {
            message: TriggerMessage {
                text: text.into(),
                prompt: None,
            },
        },
        repeat: TriggerRepeat::Every,
        limit: None,
    })
    .collect()
}

/// A chat's pull request as the daemon last read it (TRIG-2.1), stored on
/// the chat. Clients see it only through `agent_triggers`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ChatPullRequest {
    /// The base repository, `owner/name`.
    pub repo: String,
    /// The worktree branch it was found for.
    pub branch: String,
    pub link: PullRequestLink,
    /// The offer to subscribe was answered, or the chat already followed it:
    /// it is made once per pull request (TRIG-2.7).
    #[serde(default, skip_serializing_if = "crate::serde_defaults::is_false")]
    pub offer_closed: bool,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn given_the_pr_event_subscription_should_be_three_valid_triggers_firing_every_time() {
        let drafts = pr_event_subscription();
        let events: Vec<TriggerEvent> = drafts.iter().map(|draft| draft.event).collect();
        assert_eq!(
            events,
            [
                TriggerEvent::ChecksFailed,
                TriggerEvent::Review,
                TriggerEvent::Conflict
            ]
        );
        for spec in drafts {
            assert_eq!(spec.repeat, TriggerRepeat::Every);
            assert!(spec.validate().is_ok(), "{spec:?}");
        }
    }

    #[test]
    fn given_a_trigger_with_events_left_out_switched_off_should_have_nothing_left_to_say() {
        let mut stored = StoredTrigger::from(Trigger::new(spec(json!({
            "event": "review", "repeat": "every",
            "action": {"kind": "send", "message": {"text": "look"}},
        }))));
        stored.waiting.push(TriggerOccurrence {
            event: TriggerEvent::Review,
            key: "review:1".into(),
            facts: "> hi".into(),
        });
        stored.left_out = 3;
        // As a project newly added to this computer has it: read, then saved.
        let mut stored: StoredTrigger =
            serde_json::from_value(serde_json::to_value(&stored).unwrap()).unwrap();
        assert_eq!(stored.left_out, 3);
        stored.switch_off();
        assert!(!stored.trigger.enabled);
        assert!(stored.waiting.is_empty());
        assert_eq!(stored.left_out, 0);
        assert!(
            serde_json::to_value(&stored)
                .unwrap()
                .get("left_out")
                .is_none()
        );
    }

    #[test]
    fn given_the_pr_event_subscription_should_use_the_starter_words_every_app_shows() {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/tests/fixtures/triggers/starters.json"
        );
        let starters: std::collections::BTreeMap<String, String> =
            serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
        for spec in pr_event_subscription() {
            let event = serde_json::to_value(spec.event).unwrap();
            let event = event.as_str().unwrap();
            let TriggerAction::Send { message } = &spec.action else {
                panic!("{spec:?} should send a text");
            };
            let text = &message.text;
            assert_eq!(Some(text), starters.get(event), "{event}");
        }
    }

    fn spec(value: serde_json::Value) -> TriggerSpec {
        serde_json::from_value(value).unwrap()
    }

    fn send() -> serde_json::Value {
        json!({"kind": "send", "message": {"text": "go"}})
    }

    fn run() -> serde_json::Value {
        json!({"kind": "run", "command": "cargo test"})
    }

    #[test]
    fn given_the_shared_rows_should_have_the_same_words() {
        #[derive(Deserialize)]
        struct Case {
            trigger: Trigger,
            now_ms: i64,
            title: String,
            status: Option<String>,
            paused: bool,
        }
        let cases: Vec<Case> =
            serde_json::from_str(include_str!("../../tests/fixtures/triggers/rows.json")).unwrap();
        for case in cases {
            let Trigger { id, spec, .. } = &case.trigger;
            assert_eq!(spec.event.title(), case.title, "{id}");
            assert_eq!(case.trigger.status(case.now_ms), case.status, "{id}");
            assert_eq!(case.trigger.paused.is_some(), case.paused, "{id}");
        }
    }

    #[test]
    fn given_settings_that_do_not_go_together_should_say_why() {
        use InvalidTrigger::*;
        let case = |event: &str, action, repeat: &str, limit: Option<u32>| {
            spec(json!({"event": event, "action": action, "repeat": repeat, "limit": limit}))
                .validate()
        };
        let turn = "turn_finished";
        assert_eq!(case(turn, run(), "until_passes", None), Ok(()));
        assert_eq!(case(turn, send(), "until_done", Some(100)), Ok(()));
        for event in [
            "checks_failed",
            "checks_passed",
            "review",
            "conflict",
            "closed",
        ] {
            assert_eq!(case(event, run(), "every", None), Ok(()), "{event}");
            assert_eq!(case(event, send(), "once", None), Ok(()), "{event}");
            assert_eq!(case(event, run(), "until_passes", None), Err(UntilPasses));
            assert_eq!(case(event, send(), "until_done", None), Err(UntilDone));
        }
        assert_eq!(case(turn, send(), "until_passes", None), Err(UntilPasses));
        assert_eq!(case(turn, run(), "until_done", None), Err(UntilDone));
        assert_eq!(case(turn, run(), "every", Some(3)), Err(LimitWithoutLoop));
        for limit in [0, 101] {
            assert_eq!(
                case(turn, run(), "until_passes", Some(limit)),
                Err(LimitOutOfRange)
            );
        }
        let blank = json!({"text": " "});
        for (action, error) in [
            (json!({"kind": "send", "message": blank}), EmptyMessage),
            (
                json!({"kind": "send", "message": {"text": " /clear\n"}}),
                SessionCommand,
            ),
            (
                json!({"kind": "run", "command": "x", "on_fail": {"text": "/resume ses-1"}}),
                SessionCommand,
            ),
            (json!({"kind": "run", "command": " "}), EmptyCommand),
            (
                json!({"kind": "run", "command": "x", "on_fail": blank}),
                EmptyMessage,
            ),
            (
                json!({"kind": "run", "command": "x", "timeout_secs": 0}),
                ZeroTimeout,
            ),
        ] {
            assert_eq!(case(turn, action, "once", None), Err(error));
        }
    }

    #[test]
    fn given_message_drafts_should_tell_text_from_a_saved_prompt() {
        let draft = |value| serde_json::from_value::<MessageDraft>(value).unwrap();
        assert_eq!(
            draft(json!({"text": "edited", "prompt": "fix"})),
            MessageDraft::Text {
                text: "edited".into(),
                prompt: Some("fix".into())
            }
        );
        assert_eq!(
            draft(json!({"prompt": "fix", "variables": {"BUG": "it"}})),
            MessageDraft::Prompt {
                prompt: "fix".into(),
                variables: HashMap::from([("BUG".into(), "it".into())])
            }
        );
    }
}
