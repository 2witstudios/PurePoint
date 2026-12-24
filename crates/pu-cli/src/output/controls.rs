//! Text for the chat control commands: effort, mode, settings and actions.

use pu_core::conversation::{
    ActionResult, PermissionAction, SessionInfo, SessionSetting, SettingKind,
};
use pu_core::read::clean_text;

/// When a listed session last changed, in local time.
fn updated_at(ms: i64) -> Option<String> {
    let at = chrono::DateTime::from_timestamp_millis(ms)?.with_timezone(&chrono::Local);
    Some(at.format("%Y-%m-%d %H:%M").to_string())
}

// Every string below but our own comes from the agent or its session
// files, so each formatter strips terminal controls from what it built
// (`clean_text` keeps the line breaks).

/// `pu effort <agent>`: the efforts offered, the current one marked.
pub fn format_efforts(session: &SessionInfo) -> String {
    clean_text(&efforts(session))
}

fn efforts(session: &SessionInfo) -> String {
    if session.efforts.is_empty() {
        return "This agent offers no reasoning effort choice for its current model.".into();
    }
    session
        .efforts
        .iter()
        .map(|effort| {
            let mark = if session.current_effort.as_deref() == Some(effort.id.as_str()) {
                "*"
            } else {
                " "
            };
            let label = if effort.label == effort.id {
                String::new()
            } else {
                format!("  {}", effort.label)
            };
            format!("{mark} {}{label}", effort.id)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// `pu mode <agent>`: the modes offered, the current one marked.
pub fn format_modes(session: &SessionInfo) -> String {
    if session.modes.is_empty() {
        return "This agent offers no mode choice.".into();
    }
    clean_text(
        &session
            .modes
            .iter()
            .map(|mode| {
                let mark = if session.current_mode.as_deref() == Some(mode.id.as_str()) {
                    "*"
                } else {
                    " "
                };
                let label = if mode.label == mode.id {
                    String::new()
                } else {
                    format!("  {}", mode.label)
                };
                format!("{mark} {}{label}", mode.id)
            })
            .collect::<Vec<_>>()
            .join("\n"),
    )
}

/// The ID of the mode `asked` names, by ID or label (any case), among those
/// the session offers. A session that lists none yet (a chat whose agent
/// hasn't started) gets `asked` as given, for the agent to judge.
pub fn mode_id(session: &SessionInfo, asked: &str) -> Result<String, String> {
    if session.modes.is_empty() {
        return Ok(asked.to_owned());
    }
    session
        .modes
        .iter()
        .find(|mode| mode.id == asked)
        .or_else(|| {
            session.modes.iter().find(|mode| {
                mode.id.eq_ignore_ascii_case(asked) || mode.label.eq_ignore_ascii_case(asked)
            })
        })
        .map(|mode| mode.id.clone())
        .ok_or_else(|| {
            let offered: Vec<&str> = session.modes.iter().map(|m| m.id.as_str()).collect();
            clean_text(&format!(
                "{asked} is not one of this agent's modes ({})",
                offered.join(", ")
            ))
        })
}

/// `pu setting <agent>`: each setting, its current value and what it takes.
pub fn format_settings(settings: &[SessionSetting]) -> String {
    clean_text(&setting_lines(settings))
}

fn setting_lines(settings: &[SessionSetting]) -> String {
    if settings.is_empty() {
        return "This agent has no settings to change.".into();
    }
    settings
        .iter()
        .map(|setting| {
            let current = setting.current.as_deref().unwrap_or("-");
            let takes = match setting.kind {
                SettingKind::Toggle => "true|false".to_owned(),
                SettingKind::Choice => setting
                    .choices
                    .iter()
                    .map(|choice| choice.id.as_str())
                    .collect::<Vec<_>>()
                    .join("|"),
            };
            format!("{}  {} = {current}  ({takes})", setting.id, setting.label)
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// What an action answered, for people.
pub fn format_action_result(agent_id: &str, result: &ActionResult) -> String {
    clean_text(&action_result(agent_id, result))
}

fn action_result(agent_id: &str, result: &ActionResult) -> String {
    match result {
        ActionResult::Ok | ActionResult::Unknown => format!("Done for {agent_id}"),
        ActionResult::Sessions { sessions } if sessions.is_empty() => {
            "No sessions in this worktree.".into()
        }
        ActionResult::Sessions { sessions } => sessions
            .iter()
            .map(|session| match session.updated_at_ms.and_then(updated_at) {
                Some(at) => format!("{}  {at}  {}", session.id, session.label),
                None => format!("{}  {}", session.id, session.label),
            })
            .collect::<Vec<_>>()
            .join("\n"),
        ActionResult::Spawned { agent_id: spawned } => format!("Started {spawned}"),
        ActionResult::ContextBreakdown {
            categories,
            total,
            window,
        } => {
            let mut lines: Vec<String> = categories
                .iter()
                .map(|category| format!("{:>9}  {}", category.tokens, category.name))
                .collect();
            lines.push(match window {
                Some(window) => format!("{total:>9}  total of {window}"),
                None => format!("{total:>9}  total"),
            });
            lines.join("\n")
        }
        ActionResult::AuthUrl { url } => format!("Sign in at {url}"),
        ActionResult::ShareUrl { url } => format!("Shared at {url}"),
        ActionResult::Stats { stats } => {
            let mut lines = Vec::new();
            if let Some(period) = &stats.period {
                lines.push(period.clone());
            }
            for (label, value) in [
                ("sessions", stats.sessions),
                ("messages", stats.messages),
                ("days", stats.days),
            ] {
                if let Some(value) = value {
                    lines.push(format!("{label}: {value}"));
                }
            }
            if let Some(cost) = &stats.cost {
                lines.push(format!("cost: {:.2} {}", cost.amount, cost.currency));
            }
            for model in &stats.models {
                lines.push(format!(
                    "model {}: {} messages",
                    model.model,
                    model.messages.unwrap_or(0)
                ));
            }
            for tool in &stats.tools {
                lines.push(format!(
                    "tool {}: {} calls, {} failed",
                    tool.name,
                    tool.calls,
                    tool.failures.unwrap_or(0)
                ));
            }
            lines.join("\n")
        }
        ActionResult::SavedPermissions { rules } if rules.is_empty() => {
            "No saved permissions.".into()
        }
        ActionResult::SavedPermissions { rules } => rules
            .iter()
            .map(|rule| {
                let action = match rule.action {
                    PermissionAction::Allow => "allow",
                    PermissionAction::Deny => "deny",
                    PermissionAction::Ask => "ask",
                    PermissionAction::Other => "other",
                };
                format!("{}  {action} {} {}", rule.id, rule.permission, rule.pattern)
            })
            .collect::<Vec<_>>()
            .join("\n"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pu_core::conversation::{
        EffortOption, NativeSession, SavedPermission, SettingApplies, SettingChoice,
    };

    #[test]
    fn given_efforts_should_list_them_with_the_current_one_marked() {
        let session = SessionInfo {
            efforts: vec![
                EffortOption {
                    id: "low".into(),
                    label: "Low".into(),
                    description: None,
                },
                EffortOption {
                    id: "high".into(),
                    label: "high".into(),
                    description: None,
                },
            ],
            current_effort: Some("high".into()),
            ..Default::default()
        };
        assert_eq!(format_efforts(&session), "  low  Low\n* high");
        assert!(format_efforts(&SessionInfo::default()).contains("no reasoning effort"));
    }

    #[test]
    fn given_settings_should_show_current_values_and_what_each_takes() {
        let settings = [
            SessionSetting {
                id: "fast_mode".into(),
                label: "Fast mode".into(),
                description: None,
                kind: SettingKind::Toggle,
                choices: Vec::new(),
                current: Some("false".into()),
                applies: SettingApplies::Immediately,
            },
            SessionSetting {
                id: "sandbox".into(),
                label: "Sandbox".into(),
                description: None,
                kind: SettingKind::Choice,
                choices: ["read-only", "workspace-write"]
                    .map(|id| SettingChoice {
                        id: id.into(),
                        label: id.into(),
                        description: None,
                    })
                    .into(),
                current: None,
                applies: SettingApplies::NextTurn,
            },
        ];
        assert_eq!(
            format_settings(&settings),
            "fast_mode  Fast mode = false  (true|false)\nsandbox  Sandbox = -  (read-only|workspace-write)"
        );
    }

    #[test]
    fn given_action_results_should_describe_each() {
        let at = chrono::DateTime::parse_from_rfc3339("2026-12-07T04:46:21Z")
            .unwrap()
            .timestamp_millis();
        let sessions = ActionResult::Sessions {
            sessions: vec![
                NativeSession {
                    id: "s1".into(),
                    cwd: "/work".into(),
                    label: "Fix the parser".into(),
                    updated_at_ms: Some(at),
                    created_at_ms: None,
                },
                NativeSession {
                    id: "s2".into(),
                    cwd: "/work".into(),
                    label: "Older".into(),
                    updated_at_ms: None,
                    created_at_ms: None,
                },
            ],
        };
        let local = chrono::DateTime::from_timestamp_millis(at)
            .unwrap()
            .with_timezone(&chrono::Local)
            .format("%Y-%m-%d %H:%M");
        assert_eq!(
            format_action_result("ag-1", &sessions),
            format!("s1  {local}  Fix the parser\ns2  Older")
        );
        assert_eq!(
            format_action_result(
                "ag-1",
                &ActionResult::Spawned {
                    agent_id: "ag-2".into()
                }
            ),
            "Started ag-2"
        );
        assert_eq!(
            format_action_result("ag-1", &ActionResult::Ok),
            "Done for ag-1"
        );
        let rules = ActionResult::SavedPermissions {
            rules: vec![SavedPermission {
                id: "p1".into(),
                permission: "bash".into(),
                pattern: "git *".into(),
                action: PermissionAction::Allow,
            }],
        };
        assert_eq!(format_action_result("ag-1", &rules), "p1  allow bash git *");
    }

    #[test]
    fn given_agent_text_with_terminal_controls_should_print_none_of_them() {
        // given: strings the agent or its session files chose
        let hostile = "x\u{1b}]52;c;cHduZWQ=\u{7}\u{1b}[31my\u{9b}2Jz\r";
        let session = SessionInfo {
            efforts: vec![EffortOption {
                id: hostile.into(),
                label: hostile.into(),
                description: None,
            }],
            ..Default::default()
        };
        let settings = [SessionSetting {
            id: hostile.into(),
            label: hostile.into(),
            description: None,
            kind: SettingKind::Choice,
            choices: vec![SettingChoice {
                id: hostile.into(),
                label: hostile.into(),
                description: None,
            }],
            current: Some(hostile.into()),
            applies: SettingApplies::Immediately,
        }];
        let results = [
            ActionResult::Sessions {
                sessions: vec![NativeSession {
                    id: hostile.into(),
                    cwd: "/work".into(),
                    label: hostile.into(),
                    updated_at_ms: None,
                    created_at_ms: None,
                }],
            },
            ActionResult::AuthUrl {
                url: hostile.into(),
            },
            ActionResult::ShareUrl {
                url: hostile.into(),
            },
            ActionResult::SavedPermissions {
                rules: vec![SavedPermission {
                    id: hostile.into(),
                    permission: hostile.into(),
                    pattern: hostile.into(),
                    action: PermissionAction::Deny,
                }],
            },
        ];

        // when
        let mut printed = vec![format_efforts(&session), format_settings(&settings)];
        printed.extend(results.iter().map(|r| format_action_result("ag-1", r)));

        // then
        for text in printed {
            assert!(
                !text.chars().any(|c| c.is_control() && c != '\n'),
                "{text:?}"
            );
            assert!(text.contains("xyz"), "{text:?}");
        }
    }
}
