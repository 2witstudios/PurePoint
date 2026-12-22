//! Push notifications for agent events (PUSH-3).
//!
//! The daemon is the only sender: it watches every agent's signal, decides
//! which changes are worth telling a person (a question, a permission request,
//! a finished turn, an error), seals each device's preview so only that device
//! can read it, and hands the push to the relay that issued the device's
//! ticket. A push never resolves, reads or answers anything; the signal state
//! stays the truth and a tap re-reads it.
//!
//! The relay sends by default; `~/.pu/push/sender.yaml` can switch the daemon
//! to sending straight to Apple with the owner's own key (see [`apns`]).
pub(crate) mod apns;
pub(crate) mod events;
pub(crate) mod registry;
pub(crate) mod seal;
pub(crate) mod transport;

use events::{Event, Kind, Ledger, Observed};
use pu_core::protocol::{PushDeviceRegistration, PushDeviceSummary};
use registry::{Device, Registry};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use transport::{Outcome, Push, Transport};

/// How long Apple holds an undelivered push.
const EXPIRY_S: i64 = 60 * 60;

struct State {
    registry: Registry,
    ledger: Ledger,
    ledger_path: PathBuf,
    primed: bool,
}

/// Whether a mesh member that registered a device may still get pushes here
/// (its `push_register` grant, C2.3), asked at every send.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum OwnerGrant {
    Granted,
    /// Its grant is gone, or it is: the registration goes too.
    Withdrawn,
    /// The policy can't be read: nothing is sent, the registration stays.
    Unknown,
}

pub(crate) struct PushService {
    /// `~/.pu/push`; `None` when there is no home directory (push is off).
    dir: Option<PathBuf>,
    state: Mutex<Option<State>>,
    transport: Arc<dyn Transport>,
    retry_delays: Vec<Duration>,
}

impl PushService {
    pub fn new(dir: Option<PathBuf>) -> Self {
        let home = pu_core::paths::home_dir().ok();
        let transport = apns::transport_for(dir.as_deref(), home.as_deref(), || {
            Arc::new(transport::Relay::new())
        });
        Self::with_transport(
            dir,
            transport,
            vec![
                Duration::from_secs(5),
                Duration::from_secs(30),
                Duration::from_secs(120),
            ],
        )
    }

    pub fn with_transport(
        dir: Option<PathBuf>,
        transport: Arc<dyn Transport>,
        retry_delays: Vec<Duration>,
    ) -> Self {
        Self {
            dir,
            state: Mutex::new(None),
            transport,
            retry_delays,
        }
    }

    /// Run `f` on the loaded state (loaded from disk on first use).
    fn with_state<R>(&self, f: impl FnOnce(&mut State) -> R) -> Option<R> {
        let dir = self.dir.as_ref()?;
        let mut guard = self.state.lock().unwrap_or_else(|e| e.into_inner());
        let state = guard.get_or_insert_with(|| {
            let ledger_path = dir.join("sent.json");
            let keys = std::fs::read(&ledger_path)
                .ok()
                .and_then(|b| serde_json::from_slice::<Vec<String>>(&b).ok())
                .unwrap_or_default();
            State {
                registry: Registry::load(dir.join("devices.json")),
                ledger: Ledger::from_keys(keys),
                ledger_path,
                primed: false,
            }
        });
        Some(f(state))
    }

    #[cfg(test)]
    pub fn register(
        &self,
        registration: PushDeviceRegistration,
        now_ms: i64,
    ) -> Result<(), String> {
        self.register_as(registration, now_ms, None)
    }

    /// Register for `member` (a mesh peer or device), or for this
    /// computer's own client (`None`).
    pub fn register_as(
        &self,
        registration: PushDeviceRegistration,
        now_ms: i64,
        member: Option<&str>,
    ) -> Result<(), String> {
        self.with_state(|s| s.registry.upsert_as(registration, now_ms, member))
            .unwrap_or_else(|| Err("push notifications need a home directory".into()))
    }

    pub fn unregister_as(&self, device_id: &str, member: Option<&str>) -> Result<bool, String> {
        self.with_state(|s| s.registry.remove_as(device_id, member))
            .unwrap_or(Ok(false))
    }

    /// Whether `member` made the registration `device_id`.
    pub fn registered_by(&self, device_id: &str, member: &str) -> bool {
        self.with_state(|s| {
            s.registry
                .get(device_id)
                .is_some_and(|device| device.mesh_member.as_deref() == Some(member))
        })
        .unwrap_or(false)
    }

    /// The registrations `member` made.
    pub fn devices_of(&self, member: &str) -> Vec<PushDeviceSummary> {
        self.with_state(|s| {
            s.registry
                .devices()
                .iter()
                .filter(|device| device.mesh_member.as_deref() == Some(member))
                .map(Device::summary)
                .collect()
        })
        .unwrap_or_default()
    }

    /// Drop the registrations of every mesh member `keep` rejects.
    pub fn retain_members(&self, keep: impl Fn(&str) -> bool) -> usize {
        match self.with_state(|s| s.registry.retain_members(keep)) {
            Some(Ok(dropped)) => dropped,
            Some(Err(error)) => {
                tracing::warn!(%error, "could not drop mesh members' push devices");
                0
            }
            None => 0,
        }
    }

    /// Drop the registrations no mesh member made
    /// ([`Registry::drop_unowned`]). One that can't be saved is still gone
    /// from memory, and dropped again at the next start.
    pub fn drop_unowned(&self) -> usize {
        match self.with_state(|s| s.registry.drop_unowned()) {
            Some(Ok(dropped)) => dropped,
            Some(Err(error)) => {
                tracing::warn!(%error, "could not save the push devices without those registered over SSH");
                0
            }
            None => 0,
        }
    }

    pub fn devices(&self) -> Vec<PushDeviceSummary> {
        self.with_state(|s| s.registry.devices().iter().map(Device::summary).collect())
            .unwrap_or_default()
    }

    /// One tick: record what the observations show and push what is new.
    /// `name` looks up an agent's name (agent id, project root) when the
    /// observation lacks one; it runs only for events that go out. `grant`
    /// is asked about a device's mesh member before every send.
    pub fn tick(
        self: &Arc<Self>,
        observed: &[Observed],
        now_ms: i64,
        name: impl Fn(&str, &str) -> Option<String>,
        grant: impl Fn(&str) -> OwnerGrant + Clone + Send + Sync + 'static,
    ) {
        let current = events::current(observed, now_ms);
        let Some(deliveries) = self.with_state(|s| {
            let before = s.ledger.inserted();
            let fresh = events::fresh(current, &mut s.ledger, s.primed);
            s.primed = true;
            if s.ledger.inserted() != before
                && let Ok(bytes) = serde_json::to_vec(&s.ledger.keys())
            {
                let _ = registry::write_private(&s.ledger_path, &bytes);
            }
            let devices: Vec<PushDeviceRegistration> = s
                .registry
                .devices()
                .iter()
                .map(|d| d.registration.clone())
                .collect();
            fresh
                .into_iter()
                .flat_map(|event| {
                    devices
                        .iter()
                        .filter(|d| event.kind.wanted_by(d))
                        .map(|d| (event.clone(), d.device_id.clone()))
                        .collect::<Vec<_>>()
                })
                .collect::<Vec<_>>()
        }) else {
            return;
        };
        for (mut event, device_id) in deliveries {
            if event.name.is_none()
                && let Some(root) = &event.project_root
            {
                event.name = name(&event.agent_id, root);
            }
            let service = Arc::clone(self);
            let grant = grant.clone();
            tokio::spawn(async move {
                service
                    .deliver(&event, &device_id, now_ms, true, &grant)
                    .await;
            });
        }
    }

    /// Push one test notification to a device now, without retries.
    pub async fn test(
        &self,
        device_id: &str,
        now_ms: i64,
        grant: impl Fn(&str) -> OwnerGrant + Sync,
    ) -> Option<Outcome> {
        self.with_state(|s| s.registry.get(device_id).map(|_| ()))??;
        let event = Event {
            key: format!("test:{device_id}:{now_ms}"),
            kind: Kind::Test,
            agent_id: "test".into(),
            name: Some("PurePoint".into()),
            project_root: None,
            worktree_id: None,
            preview: None,
        };
        Some(self.deliver(&event, device_id, now_ms, false, &grant).await)
    }

    /// Send to the registration `device_id` has at each attempt, retrying
    /// when the relay says to, and drop it when it is gone or the mesh member
    /// that made it has lost its grant (C2.3; this computer's own need none).
    /// An answer counts only for the registration it was about: one replaced
    /// meanwhile (a new ticket) is kept and tried instead.
    async fn deliver(
        &self,
        event: &Event,
        device_id: &str,
        now_ms: i64,
        retry: bool,
        grant: &(impl Fn(&str) -> OwnerGrant + Sync),
    ) -> Outcome {
        let delays = if retry {
            self.retry_delays.as_slice()
        } else {
            &[]
        };
        let mut attempt = 0;
        loop {
            let device = self
                .with_state(|s| s.registry.get(device_id).cloned())
                .flatten();
            let Some(device) = device else {
                return Outcome::Gone(Some("unregistered".into()));
            };
            let registration = &device.registration;
            if !event.kind.wanted_by(registration) {
                return Outcome::Failed(Some("no longer wanted".into()));
            }
            let outcome = match device.mesh_member.as_deref().map(grant) {
                None | Some(OwnerGrant::Granted) => {
                    self.transport
                        .send(Push {
                            relay: registration.relay.clone(),
                            ticket: registration.ticket.clone(),
                            payload: events::payload(event, registration),
                            collapse_id: events::collapse_id(event),
                            expiration: now_ms / 1000 + EXPIRY_S,
                        })
                        .await
                }
                Some(OwnerGrant::Withdrawn) => {
                    Outcome::Gone(Some("push_register not granted".into()))
                }
                Some(OwnerGrant::Unknown) => {
                    Outcome::Retry(Some("the mesh policy can't be read".into()))
                }
            };
            if let (Outcome::Retry(_), Some(delay)) = (&outcome, delays.get(attempt)) {
                attempt += 1;
                tokio::time::sleep(*delay).await;
                continue;
            }
            if let Outcome::Gone(reason) = &outcome {
                if self.with_state(|s| s.registry.remove_same(&device)) == Some(false) {
                    continue;
                }
                tracing::info!(device = %device_id, reason = ?reason, "push device gone; removed");
            } else {
                self.with_state(|s| s.registry.set_result(&device, outcome.label()));
                if !matches!(outcome, Outcome::Sent) {
                    tracing::warn!(device = %device_id, result = outcome.label(), reason = ?outcome.reason(), "push not sent");
                }
            }
            return outcome;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use pu_core::signals::*;
    use std::collections::HashMap;
    use transport::SendFuture;

    /// Records pushes and answers from a script (then `Sent`).
    #[derive(Default)]
    pub(crate) struct Script {
        pub answers: Mutex<Vec<Outcome>>,
        pub sent: Mutex<Vec<Push>>,
    }
    impl Transport for Script {
        fn send(&self, push: Push) -> SendFuture<'_> {
            self.sent.lock().unwrap().push(push);
            let answer = {
                let mut answers = self.answers.lock().unwrap();
                if answers.is_empty() {
                    Outcome::Sent
                } else {
                    answers.remove(0)
                }
            };
            Box::pin(async move { answer })
        }
    }

    pub(crate) fn service(dir: &std::path::Path, script: Arc<Script>) -> Arc<PushService> {
        Arc::new(PushService::with_transport(
            Some(dir.to_path_buf()),
            script,
            vec![Duration::from_millis(1), Duration::from_millis(1)],
        ))
    }

    /// Every member keeps its grant.
    fn all(_: &str) -> OwnerGrant {
        OwnerGrant::Granted
    }

    pub(crate) fn question(now: i64, agent: &str, request: &str) -> Observed {
        Observed {
            agent_id: agent.into(),
            name: None,
            project_root: Some("/code/app".into()),
            worktree_id: None,
            snapshot: SignalSnapshot {
                schema_version: SIGNAL_SCHEMA_VERSION,
                identity: SignalIdentity {
                    agent_id: agent.into(),
                    worktree_id: None,
                    launch_id: "l".into(),
                    generation: 0,
                    native_session_id: "s".into(),
                },
                activity: SignalActivity::Working,
                pending_attention: vec![PendingAttention {
                    request_id: request.into(),
                    kind: AttentionKind::Question,
                    event_id: "e".into(),
                    turn_id: None,
                    confidence: SignalConfidence::Authoritative,
                    actionability: Default::default(),
                }],
                outcome: None,
                observation: SignalObservation {
                    state: ObservationState::Current,
                    last_received_at_ms: Some(now),
                    expires_at_ms: Some(now + 30_000),
                },
                evidence: None,
            },
            previews: HashMap::new(),
        }
    }

    pub(crate) async fn settle() {
        for _ in 0..20 {
            tokio::task::yield_now().await;
            tokio::time::sleep(Duration::from_millis(2)).await;
        }
    }

    #[tokio::test]
    async fn given_a_question_should_push_once_to_each_device_even_across_restarts() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = service(dir.path(), script.clone());
        push.register(registry::tests::registration("device-0001"), 1)
            .unwrap();
        push.register(registry::tests::registration("device-0002"), 1)
            .unwrap();
        let now = 1_000_000;
        let named = |agent: &str, root: &str| Some(format!("{agent}@{root}"));
        push.tick(&[question(now, "ag-1", "q1")], now, named, all);
        push.tick(&[question(now, "ag-1", "q1")], now + 1000, named, all);
        settle().await;
        assert_eq!(script.sent.lock().unwrap().len(), 2, "one per device, once");
        let first = script.sent.lock().unwrap()[0].clone();
        assert_eq!(first.relay, "https://push.example.dev");
        assert_eq!(first.ticket, "pt1.device-0001");
        assert_eq!(first.collapse_id, "pp-ag-1");
        assert_eq!(first.expiration, now / 1000 + EXPIRY_S);
        let id = first.payload["pp"]["e"].as_str().unwrap().to_owned();
        let sealed = seal::open(
            [7; 32],
            id.as_bytes(),
            first.payload["pp"]["s"].as_str().unwrap(),
        )
        .unwrap();
        assert!(
            String::from_utf8(sealed)
                .unwrap()
                .contains("ag-1@/code/app"),
            "name looked up"
        );

        let restarted = service(dir.path(), script.clone());
        restarted.tick(
            &[question(now, "ag-1", "q1"), question(now, "ag-2", "q2")],
            now + 2000,
            |_, _| None,
            all,
        );
        settle().await;
        let sent = script.sent.lock().unwrap();
        assert_eq!(sent.len(), 4, "only the new question after restart");
        assert!(sent[2..].iter().all(|p| p.payload["pp"]["a"] == "ag-2"));
        assert_eq!(restarted.devices()[0].last_result.as_deref(), Some("sent"));
    }

    #[tokio::test]
    async fn given_relay_answers_should_retry_then_drop_gone_devices() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = service(dir.path(), script.clone());
        push.register(registry::tests::registration("device-0001"), 1)
            .unwrap();
        *script.answers.lock().unwrap() =
            vec![Outcome::Retry(None), Outcome::Retry(None), Outcome::Sent];
        let now = 1_000_000;
        push.tick(&[question(now, "ag-1", "q1")], now, |_, _| None, all);
        settle().await;
        assert_eq!(
            script.sent.lock().unwrap().len(),
            3,
            "two retries then sent"
        );
        assert_eq!(push.devices()[0].last_result.as_deref(), Some("sent"));

        *script.answers.lock().unwrap() = vec![Outcome::Gone(Some("Unregistered".into()))];
        push.tick(&[question(now, "ag-1", "q2")], now, |_, _| None, all);
        settle().await;
        assert!(push.devices().is_empty(), "gone device removed");
        assert!(
            PushService::new(Some(dir.path().to_path_buf()))
                .devices()
                .is_empty(),
            "and saved"
        );
    }

    #[tokio::test]
    async fn given_a_test_request_should_push_once_and_report_the_outcome() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = service(dir.path(), script.clone());
        assert_eq!(
            push.test("device-0001", 5, all).await,
            None,
            "unknown device"
        );
        push.register(registry::tests::registration("device-0001"), 1)
            .unwrap();
        *script.answers.lock().unwrap() = vec![Outcome::Retry(Some("TooManyRequests".into()))];
        assert_eq!(
            push.test("device-0001", 5, all).await,
            Some(Outcome::Retry(Some("TooManyRequests".into())))
        );
        assert_eq!(
            script.sent.lock().unwrap().len(),
            1,
            "no retries for a test"
        );
        assert_eq!(script.sent.lock().unwrap()[0].payload["pp"]["k"], "test");
    }

    #[test]
    fn given_no_home_should_refuse_registration_and_list_nothing() {
        let push = PushService::new(None);
        assert!(
            push.register(registry::tests::registration("device-0001"), 1)
                .is_err()
        );
        assert!(push.devices().is_empty());
        assert_eq!(push.unregister_as("device-0001", None), Ok(false));
    }

    /// A service with a device a member registered and one of this
    /// computer's own.
    fn with_member(dir: &std::path::Path, script: Arc<Script>) -> Arc<PushService> {
        let push = service(dir, script);
        push.register_as(registry::tests::registration("member-0001"), 1, Some("d-1"))
            .unwrap();
        push.register(registry::tests::registration("local-0001"), 1)
            .unwrap();
        push
    }

    fn ids(push: &PushService) -> Vec<String> {
        push.devices().into_iter().map(|d| d.device_id).collect()
    }

    /// C2.3: no grant at send time, no push, and the registration goes (from
    /// disk too). This computer's own needs none.
    #[tokio::test]
    async fn given_a_withdrawn_grant_should_send_nothing_and_drop_the_registration() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = with_member(dir.path(), script.clone());

        push.tick(
            &[question(1_000_000, "ag-1", "q1")],
            1_000_000,
            |_, _| None,
            |member| {
                assert_eq!(member, "d-1");
                OwnerGrant::Withdrawn
            },
        );
        settle().await;

        assert_eq!(script.sent.lock().unwrap().len(), 1, "the local one only");
        assert_eq!(ids(&push), ["local-0001"]);
        let saved = PushService::new(Some(dir.path().to_path_buf()));
        assert_eq!(ids(&saved), ["local-0001"]);
    }

    /// C2.3: a grant withdrawn between retries stops them.
    #[tokio::test]
    async fn given_a_grant_withdrawn_between_retries_should_stop_and_drop() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = service(dir.path(), script.clone());
        push.register_as(registry::tests::registration("member-0001"), 1, Some("d-1"))
            .unwrap();
        *script.answers.lock().unwrap() = vec![Outcome::Retry(None)];
        let asked = Arc::new(std::sync::atomic::AtomicUsize::new(0));

        push.tick(
            &[question(1_000_000, "ag-1", "q1")],
            1_000_000,
            |_, _| None,
            move |_| match asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                0 => OwnerGrant::Granted,
                _ => OwnerGrant::Withdrawn,
            },
        );
        settle().await;

        assert_eq!(script.sent.lock().unwrap().len(), 1);
        assert!(push.devices().is_empty());
    }

    /// C2.3: a policy that can't be read sends nothing and drops nothing.
    #[tokio::test]
    async fn given_an_unreadable_policy_should_send_nothing_and_keep_the_registration() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = with_member(dir.path(), script.clone());

        let outcome = push.test("member-0001", 5, |_| OwnerGrant::Unknown).await;

        assert!(
            matches!(outcome, Some(Outcome::Retry(Some(_)))),
            "{outcome:?}"
        );
        assert!(script.sent.lock().unwrap().is_empty());
        assert_eq!(ids(&push), ["member-0001", "local-0001"]);
    }

    /// #656 review: a phone that registers again while a push to it is being
    /// tried gets the next attempt on its new ticket, and a `gone` about the
    /// old ticket doesn't drop the new registration.
    #[tokio::test]
    async fn given_a_registration_replaced_while_trying_should_use_and_keep_the_new_one() {
        let dir = tempfile::tempdir().unwrap();
        let script = Arc::new(Script::default());
        let push = service(dir.path(), script.clone());
        let ticket = |ticket: &str| PushDeviceRegistration {
            ticket: ticket.into(),
            ..registry::tests::registration("member-0001")
        };
        push.register_as(ticket("pt1.a"), 1, Some("d-1")).unwrap();
        *script.answers.lock().unwrap() =
            vec![Outcome::Retry(None), Outcome::Gone(None), Outcome::Sent];
        let asked = std::sync::atomic::AtomicUsize::new(0);
        // The grant is asked after an attempt reads the registration and
        // before it sends: the phone registers again right there.
        let again = {
            let push = push.clone();
            let (b, c) = (ticket("pt1.b"), ticket("pt1.c"));
            Arc::new(move |_: &str| {
                match asked.fetch_add(1, std::sync::atomic::Ordering::SeqCst) {
                    0 => push.register_as(b.clone(), 2, Some("d-1")).unwrap(),
                    1 => push.register_as(c.clone(), 3, Some("d-1")).unwrap(),
                    _ => {}
                }
                OwnerGrant::Granted
            })
        };

        push.tick(
            &[question(1_000_000, "ag-1", "q1")],
            1_000_000,
            |_, _| None,
            move |member: &str| again(member),
        );
        settle().await;

        let sent: Vec<_> = script
            .sent
            .lock()
            .unwrap()
            .iter()
            .map(|p| p.ticket.clone())
            .collect();
        assert_eq!(sent, ["pt1.a", "pt1.b", "pt1.c"]);
        assert_eq!(ids(&push), ["member-0001"]);
        assert_eq!(push.devices()[0].registered_at_ms, 3);
        assert_eq!(push.devices()[0].last_result.as_deref(), Some("sent"));
    }
}
