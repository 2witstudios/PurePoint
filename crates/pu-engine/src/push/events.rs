//! Which signal changes are worth a push, and what each push says.
use pu_core::protocol::PushDeviceRegistration;
use pu_core::signals::{AttentionKind, OutcomeKind, SignalConfidence, SignalSnapshot};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};

/// One agent as the dispatcher sees it on a tick.
#[derive(Debug, Clone)]
pub(crate) struct Observed {
    pub agent_id: String,
    /// The agent's name; looked up from the manifest when absent.
    pub name: Option<String>,
    pub project_root: Option<String>,
    pub worktree_id: Option<String>,
    pub snapshot: SignalSnapshot,
    /// Request id -> preview text, host-only.
    pub previews: HashMap<String, String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Kind {
    Question,
    Permission,
    Finished,
    Error,
    /// `pu push test`: always wanted.
    Test,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Kind::Question => "Question",
            Kind::Permission => "Permission",
            Kind::Finished => "Finished",
            Kind::Error => "Error",
            Kind::Test => "Test",
        }
    }
    fn generic(self) -> &'static str {
        match self {
            Kind::Question => "An agent has a question.",
            Kind::Permission => "An agent needs your permission.",
            Kind::Finished => "An agent finished its turn.",
            Kind::Error => "An agent stopped with an error.",
            Kind::Test => "Push notifications from this machine work.",
        }
    }
    pub fn wanted_by(self, device: &PushDeviceRegistration) -> bool {
        match self {
            Kind::Question => device.kinds.question,
            Kind::Permission => device.kinds.permission,
            Kind::Finished => device.kinds.finished,
            Kind::Error => device.kinds.error,
            Kind::Test => true,
        }
    }
}

/// Something worth telling a person about, once.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Event {
    /// Stable identity: an attention request or a turn's outcome.
    pub key: String,
    pub kind: Kind,
    pub agent_id: String,
    pub name: Option<String>,
    pub project_root: Option<String>,
    pub worktree_id: Option<String>,
    pub preview: Option<String>,
}

fn trusted(confidence: SignalConfidence) -> bool {
    matches!(
        confidence,
        SignalConfidence::Authoritative | SignalConfidence::SourceConfirmed
    )
}

/// Every event the observations show now: pending requests and settled outcomes
/// of current, trusted signals. Interrupted turns are the person's own doing.
pub(crate) fn current(observed: &[Observed], now_ms: i64) -> Vec<Event> {
    let mut events = Vec::new();
    for agent in observed {
        let snapshot = &agent.snapshot;
        if !snapshot.is_current(now_ms) {
            continue;
        }
        let event = |key: String, kind, preview: Option<String>| Event {
            key,
            kind,
            agent_id: agent.agent_id.clone(),
            name: agent.name.clone(),
            project_root: agent.project_root.clone(),
            worktree_id: agent.worktree_id.clone(),
            preview,
        };
        for request in &snapshot.pending_attention {
            if !trusted(request.confidence) {
                continue;
            }
            let kind = match request.kind {
                AttentionKind::Question => Kind::Question,
                AttentionKind::Permission => Kind::Permission,
                AttentionKind::Unknown => continue,
            };
            // One that only the person can answer may be asked again, and they
            // are told of it once.
            let asked = match pu_core::conversation::is_person_only(&request.request_id) {
                true => &request.event_id,
                false => &request.request_id,
            };
            events.push(event(
                format!("a:{}:{asked}", agent.agent_id),
                kind,
                agent.previews.get(&request.request_id).cloned(),
            ));
        }
        if let Some(outcome) = &snapshot.outcome
            && trusted(outcome.confidence)
        {
            let kind = match outcome.kind {
                OutcomeKind::Completed => Kind::Finished,
                OutcomeKind::Errored => Kind::Error,
                OutcomeKind::Interrupted | OutcomeKind::Unknown => continue,
            };
            // Chat outcomes carry a per-revision event id; the turn is stable.
            let turn = outcome.turn_id.as_deref().unwrap_or(&outcome.event_id);
            events.push(event(
                format!("o:{}:{turn}:{}", agent.agent_id, kind.label()),
                kind,
                None,
            ));
        }
    }
    events
}

/// The event keys already handled, oldest first, so a restart never repeats a
/// push. Bounded: an event old enough to fall off is long resolved.
#[derive(Debug, Default)]
pub(crate) struct Ledger {
    order: VecDeque<String>,
    keys: HashSet<String>,
    inserted: u64,
}

const LEDGER_CAPACITY: usize = 4096;

impl Ledger {
    pub fn from_keys(keys: Vec<String>) -> Self {
        let mut ledger = Self::default();
        for key in keys {
            ledger.insert(key);
        }
        ledger
    }
    /// How many keys were ever inserted: changes whenever the ledger does.
    pub fn inserted(&self) -> u64 {
        self.inserted
    }
    pub fn keys(&self) -> Vec<String> {
        self.order.iter().cloned().collect()
    }
    #[cfg(test)]
    pub fn contains(&self, key: &str) -> bool {
        self.keys.contains(key)
    }
    /// Whether the key was new.
    pub fn insert(&mut self, key: String) -> bool {
        if !self.keys.insert(key.clone()) {
            return false;
        }
        self.order.push_back(key);
        self.inserted += 1;
        while self.order.len() > LEDGER_CAPACITY {
            if let Some(old) = self.order.pop_front() {
                self.keys.remove(&old);
            }
        }
        true
    }
}

/// Events not yet in the ledger, recorded now. On the first tick after the
/// daemon starts (`primed` false) outcomes are only recorded: a turn that
/// finished before the daemon was watching is not news. Pending requests still
/// go out, since someone is still waiting on them.
pub(crate) fn fresh(events: Vec<Event>, ledger: &mut Ledger, primed: bool) -> Vec<Event> {
    events
        .into_iter()
        .filter(|event| ledger.insert(event.key.clone()))
        .filter(|event| primed || matches!(event.kind, Kind::Question | Kind::Permission))
        .collect()
}

/// An opaque, stable id for an event key, safe to show the relay and Apple.
pub(crate) fn opaque(key: &str) -> String {
    use sha2::Digest;
    let digest = sha2::Sha256::digest(key.as_bytes());
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn project_name(root: &str) -> &str {
    root.trim_end_matches(['/', '\\'])
        .rsplit(['/', '\\'])
        .next()
        .filter(|s| !s.is_empty())
        .unwrap_or(root)
}

/// The APNs payload for one device. The alert itself is generic; with
/// previews on, the real title and text are sealed to the device and its
/// Notification Service Extension swaps them in.
pub(crate) fn payload(event: &Event, device: &PushDeviceRegistration) -> Value {
    let id = opaque(&event.key);
    let mut pp = json!({
        "v": 1,
        "h": device.host_tag,
        "a": event.agent_id,
        "k": event.kind.label().to_lowercase(),
        "e": id,
    });
    if device.previews
        && let Some(key) = super::seal::device_key(&device.preview_key)
    {
        let who = event.name.as_deref().unwrap_or("An agent");
        let title = match event.project_root.as_deref() {
            Some(root) => format!("{who} · {}", project_name(root)),
            None => who.to_owned(),
        };
        let body = event.preview.clone().unwrap_or_else(|| match event.kind {
            Kind::Question => "Has a question for you.".into(),
            Kind::Permission => "Needs your permission.".into(),
            Kind::Finished => "Finished its turn.".into(),
            Kind::Error => "Stopped with an error.".into(),
            Kind::Test => "Push notifications from this machine work.".into(),
        });
        let sealed = json!({
            "t": title,
            "s": event.kind.label(),
            "b": body,
            "p": event.project_root,
            "w": event.worktree_id,
        });
        if let Some(sealed) = super::seal::seal(&key, id.as_bytes(), sealed.to_string().as_bytes())
        {
            pp["s"] = Value::String(sealed);
        }
    }
    let mut aps = json!({
        "alert": { "title": "PurePoint", "body": event.kind.generic() },
        "sound": "default",
        "thread-id": event.agent_id,
    });
    if pp.get("s").is_some() {
        aps["mutable-content"] = json!(1);
    }
    json!({ "aps": aps, "pp": pp })
}

/// Newer pushes about the same agent replace older ones on the lock screen.
pub(crate) fn collapse_id(event: &Event) -> String {
    let id = format!("pp-{}", event.agent_id);
    id.chars().take(64).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::signals::*;

    pub(crate) fn snapshot(now: i64) -> SignalSnapshot {
        SignalSnapshot {
            schema_version: SIGNAL_SCHEMA_VERSION,
            identity: SignalIdentity {
                agent_id: "ag-1".into(),
                worktree_id: None,
                launch_id: "l".into(),
                generation: 0,
                native_session_id: "s".into(),
            },
            activity: SignalActivity::Working,
            pending_attention: vec![],
            outcome: None,
            observation: SignalObservation {
                state: ObservationState::Current,
                last_received_at_ms: Some(now - 10),
                expires_at_ms: Some(now + 10_000),
            },
            evidence: None,
        }
    }

    fn request(id: &str, kind: AttentionKind, confidence: SignalConfidence) -> PendingAttention {
        PendingAttention {
            request_id: id.into(),
            kind,
            event_id: format!("chat-{id}"),
            turn_id: None,
            confidence,
            actionability: Default::default(),
        }
    }

    fn observed(snapshot: SignalSnapshot) -> Observed {
        Observed {
            agent_id: "ag-1".into(),
            name: Some("builder".into()),
            project_root: Some("/Users/me/code/purepoint".into()),
            worktree_id: Some("wt-1".into()),
            snapshot,
            previews: HashMap::from([("q1".to_owned(), "Ship it?".to_owned())]),
        }
    }

    #[test]
    fn given_a_question_asked_again_should_push_it_once() {
        let now = 1_000_000;
        let mut ledger = Ledger::default();
        let mut pushed = |id: &str, event: &str| {
            let mut s = snapshot(now);
            let trusted = SignalConfidence::Authoritative;
            let mut asked = request(id, AttentionKind::Permission, trusted);
            asked.event_id = event.into();
            s.pending_attention = vec![asked];
            fresh(current(&[observed(s)], now), &mut ledger, true).len()
        };
        assert_eq!(pushed("person:rq-1", "person:rq-1"), 1);
        assert_eq!(pushed("person:rq-2", "person:rq-1"), 0);
        assert_eq!(pushed("person:rq-3", "person:rq-3"), 1);
    }

    #[test]
    fn given_trusted_current_signals_should_list_requests_and_outcomes() {
        let now = 1_000_000;
        let mut s = snapshot(now);
        s.pending_attention = vec![
            request(
                "q1",
                AttentionKind::Question,
                SignalConfidence::Authoritative,
            ),
            request(
                "p1",
                AttentionKind::Permission,
                SignalConfidence::SourceConfirmed,
            ),
            request("h1", AttentionKind::Question, SignalConfidence::Heuristic),
        ];
        s.outcome = Some(SignalOutcome {
            kind: OutcomeKind::Errored,
            event_id: "chat-9".into(),
            turn_id: Some("turn-3".into()),
            confidence: SignalConfidence::Authoritative,
        });
        let events = current(&[observed(s.clone())], now);
        let keys: Vec<_> = events.iter().map(|e| (e.key.as_str(), e.kind)).collect();
        assert_eq!(
            keys,
            [
                ("a:ag-1:q1", Kind::Question),
                ("a:ag-1:p1", Kind::Permission),
                ("o:ag-1:turn-3:Error", Kind::Error),
            ]
        );
        assert_eq!(events[0].preview.as_deref(), Some("Ship it?"));
        assert_eq!(events[1].preview, None);

        let mut stale = s.clone();
        stale.observation.state = ObservationState::Stale;
        assert!(current(&[observed(stale)], now).is_empty());
        let mut interrupted = snapshot(now);
        interrupted.outcome = Some(SignalOutcome {
            kind: OutcomeKind::Interrupted,
            event_id: "e".into(),
            turn_id: None,
            confidence: SignalConfidence::Authoritative,
        });
        assert!(current(&[observed(interrupted)], now).is_empty());
    }

    #[test]
    fn given_repeated_ticks_should_send_each_event_once_and_skip_old_outcomes_at_start() {
        let event = |key: &str, kind| Event {
            key: key.into(),
            kind,
            agent_id: "ag-1".into(),
            name: None,
            project_root: None,
            worktree_id: None,
            preview: None,
        };
        let mut ledger = Ledger::default();
        let first = fresh(
            vec![event("a:1", Kind::Question), event("o:1", Kind::Finished)],
            &mut ledger,
            false,
        );
        assert_eq!(
            first.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
            ["a:1"]
        );
        let second = fresh(
            vec![
                event("a:1", Kind::Question),
                event("o:1", Kind::Finished),
                event("o:2", Kind::Error),
            ],
            &mut ledger,
            true,
        );
        assert_eq!(
            second.iter().map(|e| e.key.as_str()).collect::<Vec<_>>(),
            ["o:2"]
        );
        let restored = Ledger::from_keys(ledger.keys());
        assert!(restored.contains("a:1") && restored.contains("o:1") && restored.contains("o:2"));
        let mut bounded = Ledger::default();
        for n in 0..LEDGER_CAPACITY + 10 {
            bounded.insert(n.to_string());
        }
        assert!(!bounded.contains("0"));
        assert!(bounded.contains(&(LEDGER_CAPACITY + 9).to_string()));
        assert_eq!(bounded.keys().len(), LEDGER_CAPACITY);
    }

    #[test]
    fn given_a_device_should_seal_the_preview_and_keep_only_opaque_routing_in_clear() {
        let now = 1_000_000;
        let mut s = snapshot(now);
        s.pending_attention = vec![request(
            "q1",
            AttentionKind::Question,
            SignalConfidence::Authoritative,
        )];
        let event = current(&[observed(s)], now).remove(0);
        let device = super::super::registry::tests::registration("device-0001");
        let value = payload(&event, &device);
        let text = value.to_string();
        assert!(
            !text.contains("Ship it?") && !text.contains("purepoint") && !text.contains("builder"),
            "{text}"
        );
        assert_eq!(value["aps"]["alert"]["body"], "An agent has a question.");
        assert_eq!(value["aps"]["mutable-content"], 1);
        assert_eq!(value["pp"]["h"], "machine-1");
        assert_eq!(value["pp"]["a"], "ag-1");
        assert_eq!(value["pp"]["k"], "question");
        let id = value["pp"]["e"].as_str().unwrap();
        assert_eq!(id, opaque("a:ag-1:q1"));
        let opened =
            super::super::seal::open([7; 32], id.as_bytes(), value["pp"]["s"].as_str().unwrap())
                .unwrap();
        let sealed: Value = serde_json::from_slice(&opened).unwrap();
        assert_eq!(
            sealed,
            json!({"t": "builder · purepoint", "s": "Question", "b": "Ship it?",
                "p": "/Users/me/code/purepoint", "w": "wt-1"})
        );
        assert!(text.len() < 4096);

        let plain = payload(
            &event,
            &PushDeviceRegistration {
                previews: false,
                ..device
            },
        );
        assert!(plain["pp"].get("s").is_none());
        assert!(plain["aps"].get("mutable-content").is_none());
        assert_eq!(collapse_id(&event), "pp-ag-1");
    }

    #[test]
    fn given_device_kinds_should_filter_events() {
        let mut device = super::super::registry::tests::registration("device-0001");
        assert!(Kind::Question.wanted_by(&device) && Kind::Permission.wanted_by(&device));
        assert!(!Kind::Finished.wanted_by(&device) && !Kind::Error.wanted_by(&device));
        device.kinds.error = true;
        assert!(Kind::Error.wanted_by(&device));
    }
}
