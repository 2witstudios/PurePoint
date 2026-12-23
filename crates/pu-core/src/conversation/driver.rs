//! PurePoint's factory for structured conversation drivers.

use super::DriverKind;

pub use byo_agent_kit::conversation::driver::{
    CodexSandbox, Driver, DriverError, Effect, GoalSource, NativeSession, OpenOptions,
    PermissionMode, PreparedAttachment, SendIds,
};

/// Construct the driver for the configured protocol.
pub fn open(kind: DriverKind, options: OpenOptions) -> Box<dyn Driver> {
    match kind {
        DriverKind::Claude => Box::new(super::claude::ClaudeDriver::new(options)),
        DriverKind::Codex => Box::new(super::codex::CodexDriver::with_client_info(
            options,
            "purepoint",
            "PurePoint",
            env!("CARGO_PKG_VERSION"),
        )),
        DriverKind::Acp => Box::new(super::acp::AcpDriver::with_client_info(
            options,
            "purepoint",
            "PurePoint",
            env!("CARGO_PKG_VERSION"),
        )),
        DriverKind::Pi => Box::new(super::pi::PiDriver::new(options)),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;
    use crate::conversation::Event;

    fn ids() -> SendIds {
        SendIds {
            message_id: "m1".into(),
            turn_id: "t1".into(),
        }
    }

    #[test]
    fn given_every_known_agent_should_open_its_own_driver() {
        for agent in crate::conversation::AGENTS {
            let mut driver = open(agent.driver, OpenOptions::default());
            let started = driver.start();
            assert!(
                started
                    .iter()
                    .any(|effect| matches!(effect, Effect::Event(event)
                    if matches!(event.as_ref(), Event::Thread { thread } if thread.driver == agent.driver)))
                    || started
                        .iter()
                        .any(|effect| matches!(effect, Effect::Write(_))),
                "{}",
                agent.id
            );
        }
    }

    #[test]
    fn given_claude_plan_mode_should_request_native_plan_permissions() {
        let mut driver = open(
            DriverKind::Claude,
            OpenOptions {
                permission: PermissionMode::Plan,
                ..Default::default()
            },
        );
        assert!(
            driver
                .launch_args()
                .windows(2)
                .any(|pair| pair == ["--permission-mode", "plan"])
        );
        assert!(driver.start().iter().any(|effect| matches!(effect, Effect::Write(frame)
            if frame["request"] == serde_json::json!({"subtype":"set_permission_mode", "mode":"plan"}))));
    }

    #[test]
    fn given_codex_plan_mode_should_start_a_read_only_plan_turn() {
        let mut driver = open(
            DriverKind::Codex,
            OpenOptions {
                permission: PermissionMode::Plan,
                ..Default::default()
            },
        );
        driver.start();
        driver.handle(&json!({"id":1, "result":{}}));
        // A server that declines the baseline probe must still open Plan read-only.
        let open_thread = driver.handle(&json!({"id":2, "error":{"message":"probe unavailable"}}));
        assert!(
            open_thread
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["method"] == "thread/start" && frame["params"]["sandbox"] == "read-only"))
        );
        let opened = driver
            .handle(&json!({"id":3, "result":{"thread":{"id":"abc"}, "model":"configured-model"}}));
        // Codex's config holds Plan's effort, checked against the model
        // list; a Plan turn waits for both.
        let read = |method: &str| {
            opened
                .iter()
                .find_map(|effect| match effect {
                    Effect::Write(frame) if frame["method"] == method => Some(frame["id"].clone()),
                    _ => None,
                })
                .unwrap_or_else(|| panic!("the driver sends {method}"))
        };
        driver.handle(&json!({"id": read("config/read"), "result": {"config": {}}}));
        driver.handle(&json!({"id": read("model/list"), "result": {"data": []}}));

        let effects = driver.send(ids(), "plan the change").unwrap();
        assert!(
            effects
                .iter()
                .any(|effect| matches!(effect, Effect::Write(frame)
            if frame["method"] == "turn/start"
                && frame["params"]["sandboxPolicy"] == json!({"type":"readOnly"})
                && frame["params"]["collaborationMode"]["mode"] == "plan"
                && frame["params"]["collaborationMode"]["settings"]["model"] == "configured-model"
                // Plan turns run at Codex's plan-mode effort, sent both ways.
                && frame["params"]["collaborationMode"]["settings"]["reasoning_effort"]
                    == frame["params"]["effort"]))
        );
    }

    #[test]
    fn given_a_session_with_client_identity_should_initialize_as_purepoint() {
        for kind in [DriverKind::Acp, DriverKind::Codex] {
            // given
            let mut driver = open(kind, OpenOptions::default());

            // when
            let frames = driver.start();

            // then
            let client_info = frames.iter().find_map(|effect| match effect {
                Effect::Write(frame) if frame["method"] == "initialize" => {
                    frame.pointer("/params/clientInfo")
                }
                _ => None,
            });
            assert_eq!(
                client_info,
                Some(&json!({
                    "name": "purepoint",
                    "title": "PurePoint",
                    "version": env!("CARGO_PKG_VERSION"),
                })),
                "{kind:?} should preserve the host's identity",
            );
        }
    }
}
