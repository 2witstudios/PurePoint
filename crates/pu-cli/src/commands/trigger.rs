use std::path::Path;

use pu_core::protocol::{Request, Response, TriggerReport, TriggerSwitch};
use pu_core::types::{MessageDraft, TriggerAction, TriggerDraft, TriggerEvent, TriggerRepeat};

use crate::commands::{self, machine_view};
use crate::error::CliError;
use crate::{client, daemon_ctrl, output};

#[derive(clap::Subcommand)]
pub enum Command {
    /// List a chat's triggers (default: your own)
    List {
        /// Agent ID
        agent: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Add a trigger, or a preset's triggers, to a chat
    Add {
        /// Agent ID
        agent: String,
        /// Add this preset's triggers
        // A flag that needs --on asks for it by itself.
        #[arg(
            long,
            conflicts_with = "event",
            required_unless_present_any = [
                "event", "action", "vars", "on_fail_prompt", "limit", "timeout",
            ]
        )]
        preset: Option<String>,
        #[command(flatten)]
        trigger: TriggerFlags,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Switch a trigger off
    Pause {
        #[command(flatten)]
        which: Which,
    },
    /// Switch a trigger on, or carry on after a pause
    Resume {
        #[command(flatten)]
        which: Which,
    },
    /// Remove a trigger
    Remove {
        #[command(flatten)]
        which: Which,
    },
    /// Follow the chat's pull request: add Checks fail, Review or comment
    /// and Merge conflict, each every time
    Subscribe {
        /// Agent ID (default: your own)
        agent: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Don't offer to subscribe to the chat's pull request again
    Dismiss {
        /// Agent ID (default: your own)
        agent: Option<String>,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Say that your running loop's work is finished
    Done {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Pause your running loop and tell the person why you can't go on
    Stuck {
        reason: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Manage saved lists of triggers
    Preset {
        #[command(subcommand)]
        action: PresetCommand,
    },
}

#[derive(clap::Args)]
pub struct Which {
    /// Agent ID
    agent: String,
    /// Trigger ID (`tr-…`, from `pu trigger list`)
    trigger: String,
    /// Output as JSON
    #[arg(long)]
    json: bool,
}

#[derive(clap::Subcommand)]
pub enum PresetCommand {
    /// List presets
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show a preset
    Show {
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Save a preset with one trigger; edit its file to add more
    Create {
        name: String,
        #[arg(long, default_value = "")]
        description: String,
        #[command(flatten)]
        trigger: TriggerFlags,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Delete a preset
    Delete {
        name: String,
        /// Scope: local or global
        #[arg(long, default_value = "local")]
        scope: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
}

impl Command {
    /// The agent it names, whether it changes something, and its `--json`.
    pub fn agent(&mut self) -> Option<(&mut String, bool, bool)> {
        match self {
            Self::List {
                agent: Some(id),
                json,
            } => Some((id, false, *json)),
            Self::Add {
                agent: id, json, ..
            }
            | Self::Subscribe {
                agent: Some(id),
                json,
            }
            | Self::Dismiss {
                agent: Some(id),
                json,
            } => Some((id, true, *json)),
            Self::Pause { which } | Self::Resume { which } | Self::Remove { which } => {
                Some((&mut which.agent, true, which.json))
            }
            _ => None,
        }
    }
}

/// One trigger.
#[derive(clap::Args)]
pub struct TriggerFlags {
    /// turn-finished, checks-failed, checks-passed, review, conflict or closed
    #[arg(long = "on", value_parser = wire_word::<TriggerEvent>)]
    event: Option<TriggerEvent>,
    /// Send this text
    #[arg(long, group = "action", requires = "event")]
    send: Option<String>,
    /// Send a saved prompt
    #[arg(long, group = "action", requires = "event")]
    prompt: Option<String>,
    /// Run a command; its output is sent if it fails
    #[arg(long, group = "action", requires = "event")]
    run: Option<String>,
    /// Fill in the saved prompt (KEY=VALUE, repeatable)
    #[arg(long = "var", requires = "event")]
    vars: Vec<String>,
    /// With --run: send this saved prompt before the output
    #[arg(long, requires = "event")]
    on_fail_prompt: Option<String>,
    /// once, every, until-passes or until-done
    #[arg(long, value_parser = wire_word::<TriggerRepeat>, default_value = "once")]
    repeat: TriggerRepeat,
    /// The most rounds of a loop
    #[arg(long, requires = "event")]
    limit: Option<u32>,
    /// With --run: how long the command may take, such as 90s, 10m or 1h
    #[arg(long, requires = "event", value_parser = seconds)]
    timeout: Option<u64>,
}

/// A value by its name on the wire, typed with dashes or underscores.
fn wire_word<T: serde::de::DeserializeOwned>(text: &str) -> Result<T, String> {
    let word = serde_json::Value::String(text.replace('-', "_"));
    serde_json::from_value(word).map_err(|error| error.to_string())
}

fn seconds(text: &str) -> Result<u64, String> {
    pu_core::duration::parse(text).map(|duration| duration.as_secs())
}

impl TriggerFlags {
    fn into_draft(self) -> Result<TriggerDraft, CliError> {
        // clap waives `requires` for a flag that another one conflicts with.
        if self.run.is_none() && (self.timeout.is_some() || self.on_fail_prompt.is_some()) {
            return Err(CliError::Other(
                "--timeout and --on-fail-prompt go with --run".into(),
            ));
        }
        let variables = commands::parse_vars(&self.vars)?;
        if !variables.is_empty() && self.prompt.is_none() && self.on_fail_prompt.is_none() {
            return Err(CliError::Other("--var fills in a saved prompt".into()));
        }
        let saved = |prompt| MessageDraft::Prompt { prompt, variables };
        let action = match (self.send, self.prompt, self.run) {
            (Some(text), None, None) => TriggerAction::Send {
                message: MessageDraft::Text { text, prompt: None },
            },
            (None, Some(prompt), None) => TriggerAction::Send {
                message: saved(prompt),
            },
            (None, None, Some(command)) => TriggerAction::Run {
                command,
                expect_exit: None,
                timeout_secs: self.timeout,
                on_fail: self.on_fail_prompt.map(saved),
            },
            _ => {
                return Err(CliError::Other(
                    "give one of --send, --prompt or --run".into(),
                ));
            }
        };
        Ok(TriggerDraft {
            event: self
                .event
                .ok_or_else(|| CliError::Other("say when it fires with --on".into()))?,
            action,
            repeat: self.repeat,
            limit: self.limit,
        })
    }
}

/// The agent this command runs in.
fn own_agent() -> Result<String, CliError> {
    std::env::var("PU_AGENT_ID").map_err(|_| {
        CliError::Other("PU_AGENT_ID is not set: run this from a chat, or name an agent".into())
    })
}

async fn send(socket: &Path, request: &Request, json: bool) -> Result<(), CliError> {
    let response = client::send_request(socket, request).await?;
    let response = output::check_response(response, json)?;
    output::print_response(&response, json)
}

pub async fn run(socket: &Path, command: Command) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let project_root = commands::agent_project_root();
    match command {
        Command::List { agent, json } => {
            let agent_id = agent.map_or_else(own_agent, Ok)?;
            let request = Request::AgentTriggersGet {
                project_root,
                agent_id,
            };
            send(socket, &request, json).await
        }
        Command::Add {
            agent: agent_id,
            preset,
            trigger,
            json,
        } => {
            let request = match preset {
                Some(name) => Request::AgentTriggerAddPreset {
                    project_root,
                    agent_id,
                    name,
                },
                None => Request::AgentTriggerAdd {
                    project_root,
                    agent_id,
                    triggers: vec![trigger.into_draft()?],
                },
            };
            send(socket, &request, json).await
        }
        Command::Pause { which } => switch(socket, which, TriggerSwitch::Off).await,
        Command::Resume { which } => {
            let state = resuming(socket, &which).await?;
            switch(socket, which, state).await
        }
        Command::Remove { which } => {
            let request = Request::AgentTriggerRemove {
                project_root,
                agent_id: which.agent,
                trigger_id: which.trigger,
            };
            send(socket, &request, which.json).await
        }
        Command::Subscribe { agent, json } => {
            let request = Request::AgentPrSubscribe {
                project_root,
                agent_id: agent.map_or_else(own_agent, Ok)?,
            };
            send(socket, &request, json).await
        }
        Command::Dismiss { agent, json } => {
            let request = Request::AgentPrOfferDismiss {
                project_root,
                agent_id: agent.map_or_else(own_agent, Ok)?,
            };
            send(socket, &request, json).await
        }
        Command::Done { json } => report(socket, TriggerReport::Done, None, json).await,
        Command::Stuck { reason, json } => {
            report(socket, TriggerReport::Stuck, Some(reason), json).await
        }
        Command::Preset { action } => preset(socket, action).await,
    }
}

async fn switch(socket: &Path, which: Which, state: TriggerSwitch) -> Result<(), CliError> {
    let request = Request::AgentTriggerSet {
        project_root: commands::agent_project_root(),
        agent_id: which.agent,
        trigger_id: which.trigger,
        state,
    };
    send(socket, &request, which.json).await
}

/// How to get a trigger going again: a paused loop keeps its rounds, one that
/// is off starts over.
async fn resuming(socket: &Path, which: &Which) -> Result<TriggerSwitch, CliError> {
    let request = Request::AgentTriggersGet {
        project_root: commands::agent_project_root(),
        agent_id: which.agent.clone(),
    };
    let response = client::send_request(socket, &request).await?;
    let paused = match output::check_response(response, which.json)? {
        Response::AgentTriggers(list) => list
            .triggers
            .iter()
            .any(|trigger| trigger.id == which.trigger && trigger.paused.is_some()),
        _ => false,
    };
    Ok(if paused {
        TriggerSwitch::Resume
    } else {
        TriggerSwitch::On
    })
}

async fn report(
    socket: &Path,
    report: TriggerReport,
    reason: Option<String>,
    json: bool,
) -> Result<(), CliError> {
    let request = Request::AgentTriggerReport {
        project_root: commands::agent_project_root(),
        agent_id: own_agent()?,
        trigger_id: None,
        report,
        reason,
    };
    send(socket, &request, json).await
}

async fn preset(socket: &Path, command: PresetCommand) -> Result<(), CliError> {
    match command {
        PresetCommand::List { json } if commands::explicit_project().is_none() => {
            machine_view::print_machine_definitions(
                socket,
                "presets",
                |root| Request::ListTriggerPresets {
                    project_root: root.to_owned(),
                },
                |response| match response {
                    Response::TriggerPresets { presets } => serde_json::to_value(presets).ok(),
                    _ => None,
                },
                "scope",
                |rows| {
                    if let Ok(presets) = serde_json::from_value(rows.to_vec().into()) {
                        let _ =
                            output::print_response(&Response::TriggerPresets { presets }, false);
                    }
                },
                "no trigger presets",
                json,
            )
            .await
        }
        PresetCommand::List { json } => {
            let project_root = commands::project_root_string()?;
            send(socket, &Request::ListTriggerPresets { project_root }, json).await
        }
        PresetCommand::Show { name, json } => {
            let project_root = commands::project_root_string()?;
            send(
                socket,
                &Request::GetTriggerPreset {
                    project_root,
                    name,
                    scope: None,
                },
                json,
            )
            .await
        }
        PresetCommand::Create {
            name,
            description,
            trigger,
            scope,
            json,
        } => {
            let request = Request::SaveTriggerPreset {
                project_root: machine_view::execution_root(socket, &scope).await?,
                name,
                description,
                triggers: vec![trigger.into_draft()?],
                scope,
            };
            send(socket, &request, json).await
        }
        PresetCommand::Delete { name, scope, json } => {
            let request = Request::DeleteTriggerPreset {
                project_root: machine_view::execution_root(socket, &scope).await?,
                name,
                scope,
            };
            send(socket, &request, json).await
        }
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;

    use super::*;

    #[derive(Parser)]
    struct Cli {
        #[command(subcommand)]
        command: Command,
    }

    fn draft(flags: &[&str]) -> Result<TriggerDraft, String> {
        let args = ["pu", "add", "ag-1"].iter().chain(flags);
        let cli = Cli::try_parse_from(args).map_err(|error| error.to_string())?;
        let Command::Add { trigger, .. } = cli.command else {
            panic!("not add");
        };
        trigger.into_draft().map_err(|error| error.to_string())
    }

    #[test]
    fn given_flags_should_build_the_trigger_they_describe() {
        let check = draft(&[
            "--on",
            "turn-finished",
            "--run",
            "cargo test",
            "--on-fail-prompt",
            "fix",
            "--var",
            "BUG=tests",
            "--repeat",
            "until-passes",
            "--limit",
            "5",
            "--timeout",
            "15m",
        ])
        .unwrap();
        assert_eq!(
            check,
            TriggerDraft {
                event: TriggerEvent::TurnFinished,
                action: TriggerAction::Run {
                    command: "cargo test".into(),
                    expect_exit: None,
                    timeout_secs: Some(900),
                    on_fail: Some(MessageDraft::Prompt {
                        prompt: "fix".into(),
                        variables: [("BUG".into(), "tests".into())].into(),
                    }),
                },
                repeat: TriggerRepeat::UntilPasses,
                limit: Some(5),
            }
        );

        let message = draft(&["--on", "turn_finished", "--send", "/simplify"]).unwrap();
        assert_eq!(message.repeat, TriggerRepeat::Once);
        assert_eq!(
            message.action,
            TriggerAction::Send {
                message: MessageDraft::Text {
                    text: "/simplify".into(),
                    prompt: None
                }
            }
        );
    }

    #[test]
    fn given_subscribe_or_dismiss_should_default_to_your_own_chat() {
        for (args, expected) in [
            (&["pu", "subscribe"][..], None),
            (&["pu", "subscribe", "ag-2"], Some("ag-2")),
            (&["pu", "dismiss"], None),
            (&["pu", "dismiss", "ag-3"], Some("ag-3")),
        ] {
            let agent = match Cli::try_parse_from(args).unwrap().command {
                Command::Subscribe { agent, .. } | Command::Dismiss { agent, .. } => agent,
                _ => panic!("{args:?}"),
            };
            assert_eq!(agent.as_deref(), expected, "{args:?}");
        }
    }

    #[test]
    fn given_flags_that_do_not_go_together_should_refuse_them() {
        for (flags, reason) in [
            (&["--send", "x"][..], "--on"),
            (&["--on", "turn-finished"], "--send, --prompt or --run"),
            (
                &["--on", "review", "--send", "x", "--run", "y"],
                "cannot be used with",
            ),
            (
                &["--on", "review", "--send", "x", "--timeout", "1m"],
                "--run",
            ),
            (
                &["--on", "review", "--send", "x", "--var", "A=b"],
                "saved prompt",
            ),
            (&["--on", "agent-idle", "--send", "x"], "turn_finished"),
            (&["--preset", "a", "--on", "review"], "cannot be used with"),
            (&[], "--preset"),
        ] {
            let error = draft(flags).unwrap_err();
            assert!(error.contains(reason), "{flags:?}: {error}");
        }
    }

    #[test]
    fn given_no_event_should_ask_only_for_it() {
        for flags in [
            &["--send", "x"][..],
            &["--prompt", "x"],
            &["--run", "x"],
            &["--limit", "3"],
        ] {
            let error = draft(flags).unwrap_err();
            let (asked, _) = error.split_once("Usage").unwrap();
            assert!(asked.contains("--on"), "{flags:?}: {error}");
            assert!(!asked.contains("--preset"), "{flags:?}: {error}");
        }
    }
}
