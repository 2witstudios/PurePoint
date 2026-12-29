mod agents;
pub mod controls;
pub mod conversation;
mod definitions;
mod execution;
mod formatters;
pub mod hint;
mod skills;
pub mod system;
mod triggers;

#[cfg(test)]
mod tests;

use pu_core::protocol::Response;

use crate::error::CliError;

pub(crate) use formatters::{ended_colored, ended_label};

// Re-imports for test visibility via `use super::*`
#[cfg(test)]
use {
    formatters::{format_duration, status_colored, status_colored_with_suspended},
    pu_core::types::AgentStatus,
};

/// Check a daemon response for errors. On error, print JSON if requested, then return Err.
pub use skills::skill_conflict_lines;

pub fn check_response(resp: Response, json: bool) -> Result<Response, CliError> {
    match resp {
        Response::Error {
            code,
            message,
            detail,
        } => {
            if json {
                // As sent, with its C43 detail.
                print_response(
                    &Response::Error {
                        code: code.clone(),
                        message: message.clone(),
                        detail: detail.clone(),
                    },
                    true,
                )?;
            }
            Err(CliError::DaemonError {
                code,
                message,
                detail,
            })
        }
        Response::WorktreeFetchFailed {
            ref base,
            ref reason,
            ref local_tip,
            ..
        } => {
            if json {
                print_response(&resp, true)?;
            }
            let hint = local_tip
                .as_deref()
                .map(|tip| {
                    format!(
                        "; run again with --allow-local-base to start from local {base} at {tip}"
                    )
                })
                .unwrap_or_default();
            Err(CliError::DaemonError {
                code: "WORKTREE_FETCH_FAILED".into(),
                message: format!("could not fetch {base}: {reason}{hint}"),
                detail: None,
            })
        }
        other => Ok(other),
    }
}

/// Print `value` on one line, naming the machine when it is another one.
pub fn print_json(mut value: serde_json::Value) {
    crate::address::add_machine(&mut value);
    println!("{value}");
}

/// `error` for the caller to return, printed first when JSON was asked for,
/// as [`check_response`] does.
pub fn refused(error: CliError, json: bool) -> CliError {
    match error {
        CliError::DaemonError {
            code,
            message,
            detail,
        } => {
            let refusal = Response::Error {
                code,
                message,
                detail,
            };
            match check_response(refusal, json) {
                Err(error) => error,
                Ok(_) => CliError::Reported,
            }
        }
        error => error,
    }
}

pub fn print_response(response: &Response, json_mode: bool) -> Result<(), CliError> {
    if json_mode {
        let mut value = serde_json::to_value(response)?;
        crate::address::add_machine(&mut value);
        println!("{}", serde_json::to_string_pretty(&value)?);
        return Ok(());
    }
    // A remote call (C30): the machine once, then its IDs as addresses.
    static HEADER: std::sync::Once = std::sync::Once::new();
    if let Some(header) = crate::address::header() {
        HEADER.call_once(|| println!("{header}"));
    }
    let labelled = crate::address::label_text(response);
    let response = labelled.as_ref().unwrap_or(response);
    match response {
        Response::Resync | Response::PtySize { .. } | Response::Caller { .. } => {}
        Response::Audit { entries, more } => crate::commands::audit::print(entries, *more),
        Response::MachineStats(stats) => {
            println!("{}", crate::commands::machine_rows::load_summary(stats));
        }
        Response::PushDevices { devices } => {
            print!("{}", crate::commands::push::device_lines(devices));
        }
        Response::PushTestResult { result, reason } => {
            println!(
                "{}",
                crate::commands::push::test_line(result, reason.as_deref())
            );
        }
        Response::Conversation { snapshot, .. }
        | Response::ConversationSubscribed { snapshot, .. } => {
            conversation::print_snapshot(snapshot);
        }
        Response::ConversationUpdate { .. } | Response::ConversationUpdates { .. } => {}
        Response::AgentHealthReport { agents, companions } => {
            use pu_core::protocol::ChatSupport;
            for agent in agents {
                let installed = match (&agent.version, agent.installed) {
                    (Some(version), _) => version.clone(),
                    (None, true) => "installed".into(),
                    (None, false) => "not installed".into(),
                };
                let signed_in = match agent.signed_in {
                    Some(true) => "signed in",
                    Some(false) => "not signed in",
                    None => "sign-in unknown",
                };
                let chat = match agent.chat {
                    ChatSupport::Supported => "chat: yes",
                    ChatSupport::Unsupported => "chat: no (update the agent)",
                    ChatSupport::Unknown => "chat: untested",
                    ChatSupport::None => "chat: no driver",
                };
                let chat = agent.chat_fallback_reason.as_ref().map_or_else(
                    || chat.to_owned(),
                    |reason| {
                        if agent.installed {
                            format!("terminal ({reason})")
                        } else {
                            format!("chat: {reason}")
                        }
                    },
                );
                let note = match &agent.tested_version {
                    Some(tested) => format!("  (chat tested with {tested})"),
                    None => String::new(),
                };
                println!(
                    "{:<12} {:<14} {:<16} {chat}{note}",
                    agent.agent, installed, signed_in
                );
            }
            for line in companion_lines(companions) {
                println!("{line}");
            }
        }
        Response::ConversationReceipt {
            agent_id, delivery, ..
        } => {
            println!("{}", conversation::format_delivery(agent_id, delivery));
        }
        Response::ConversationSent { agent_id, turn_id } => {
            println!("Sent to {agent_id} (turn {turn_id})");
        }
        Response::BrowserTab { tab, reused: true } => {
            println!("{} (already open; reloaded)", browser_tab_line(tab));
            print_sign_in_hint(tab);
        }
        Response::BrowserTab { tab, .. }
        | Response::BrowserAttached { tab }
        | Response::BrowserTabState { tab } => {
            println!("{}", browser_tab_line(tab));
            print_sign_in_hint(tab);
        }
        Response::BrowserTabs { tabs } => {
            if tabs.is_empty() {
                println!("No open tabs");
            }
            for tab in tabs {
                println!("{}", browser_tab_line(tab));
                print_sign_in_hint(tab);
            }
        }
        Response::BrowserSnapshot { tab, tree } => {
            println!("{}", browser_tab_line(tab));
            print_sign_in_hint(tab);
            print!("{tree}");
        }
        Response::BrowserScreenshot { path, .. } => println!("{path}"),
        Response::BrowserConsole { entries, .. } => {
            for entry in entries {
                println!("[{}] {}", entry.level, entry.text);
            }
        }
        Response::BrowserEvalResult { value, .. } => match value {
            serde_json::Value::String(s) => println!("{s}"),
            other => println!("{}", serde_json::to_string_pretty(other)?),
        },
        Response::BrowserFrame { seq, .. } => println!("frame {seq}"),
        Response::BrowserTabClosed { tab_id } => println!("Tab {tab_id} closed"),
        Response::Sim { sim } | Response::SimAttached { sim } | Response::SimState { sim } => {
            println!("{}", sim_line(sim))
        }
        Response::SimList { sims, support } => {
            for sim in sims {
                println!("{}", sim_line(sim));
            }
            if sims.is_empty() {
                println!("No simulators.");
            }
            for reason in support.iter().filter_map(|s| s.reason.as_deref()) {
                println!("{reason}");
            }
        }
        Response::SimSnapshot { sim, tree } => {
            println!("{}", sim_line(sim));
            println!("{tree}");
        }
        Response::SimScreenshot { path, .. } | Response::SimRecording { path, .. } => {
            println!("{path}");
        }
        Response::SimPicked { element, path } => {
            let texts = [
                (" ", &element.label),
                (" value=", &element.value),
                (" id=", &element.identifier),
            ];
            let said = texts.map(|(name, text)| {
                let text = text.as_deref().map(serde_json::Value::from);
                text.map_or_else(String::new, |text| format!("{name}{text}"))
            });
            let off = if element.enabled { "" } else { " (disabled)" };
            println!("{}{}{off}", element.kind, said.concat());
            println!("{path}");
        }
        Response::SimApps { apps, .. } => {
            for app in apps {
                println!("{}  {}", app.app_id, app.name);
            }
        }
        Response::SimLogs { lines, .. } => {
            for line in lines {
                println!("{line}");
            }
        }
        Response::SimFrame { seq, .. } => println!("frame {seq}"),
        Response::SimClosed { message, .. } => println!("{message}"),
        Response::Inventory(report) => {
            println!("{}", system::counts_line(&report.summary));
            for p in &report.projects {
                println!("{}", system::project_line(p));
            }
            for a in &report.agents {
                println!("{}", system::agent_line(a));
            }
            for w in &report.worktrees {
                println!("{}", system::worktree_line(w));
            }
            if !report.complete {
                eprintln!("Inventory incomplete; totals cover readable projects only");
            }
        }
        Response::AgentResolved {
            agent_id,
            project_root,
            ..
        } => println!(
            "{agent_id}: {}",
            project_root.as_deref().unwrap_or("standalone")
        ),
        Response::ProjectOrder { project_roots } => {
            for root in project_roots {
                println!("{root}");
            }
        }
        Response::HealthReport {
            pid,
            uptime_seconds,
            protocol_version,
            projects,
            agent_count,
            ..
        } => {
            system::print_health_report(
                *pid,
                *uptime_seconds,
                *protocol_version,
                projects,
                *agent_count,
            );
            if let Some(line) = crate::machine_identity::IdentityView::from_health(response, None)
                .and_then(|view| view.describe())
            {
                println!("Machine:   {line}");
            }
        }
        Response::MachineHome { cwd, available, .. } => {
            if *available {
                println!("{cwd}");
            } else {
                println!("Machine Home unavailable: {cwd}");
            }
        }
        Response::InitResult { created } => {
            system::print_init_result(*created);
        }
        Response::ProjectRemoved {
            project_root,
            removed,
            suspended,
            killed,
        } => {
            system::print_project_removed(project_root, *removed, suspended, killed);
        }
        // `pu migrate-worktrees --machine` prints its report itself.
        Response::WorktreeMigration { report, .. } => {
            println!("{}", serde_json::to_string_pretty(report)?);
        }
        Response::ProjectsSubscribed => {
            println!("Projects subscription active");
        }
        Response::ProjectsChanged { projects, .. } => {
            for root in projects {
                println!("{root}");
            }
        }
        Response::ProjectLocations(report) => {
            print!("{}", crate::commands::projects::location_lines(report));
        }
        Response::SpawnResult {
            worktree_id,
            agent_id,
            status,
            ..
        } => {
            agents::print_spawn_result(worktree_id, agent_id, *status);
        }
        Response::StatusReport { worktrees, agents } => {
            agents::print_status_report(worktrees, agents);
        }
        Response::AgentStatus(a) => {
            agents::print_agent_status(a);
        }
        Response::KillResult { killed, .. } => {
            agents::print_kill_result(killed);
        }
        Response::SuspendResult { suspended } => {
            agents::print_suspend_result(suspended);
        }
        Response::ResumeResult { agent_id, status } => {
            agents::print_resume_result(agent_id, *status);
        }
        Response::RenameResult { agent_id, name } => {
            agents::print_rename_result(agent_id, name);
        }
        Response::PublishProjectResult {
            project_root,
            identity,
            pushed_branch,
        } => system::print_publish_result(project_root, identity, pushed_branch.as_deref()),
        Response::SuggestedCloneDir { path } => println!("{path}"),
        Response::CloneProgress { phase, percent, .. } => {
            system::print_clone_progress(*phase, *percent);
        }
        Response::CloneProjectResult {
            project_root,
            identity,
            ..
        } => system::print_clone_result(project_root, identity),
        Response::WorktreeFetchFailed {
            base,
            reason,
            local_tip,
            ..
        } => system::print_worktree_fetch_failed(base, reason, local_tip.as_deref()),
        Response::CreateWorktreeResult { worktree_id, .. } => {
            agents::print_create_worktree_result(worktree_id);
        }
        Response::DeleteWorktreeResult {
            worktree_id,
            killed_agents,
            branch_deleted,
            remote_deleted,
            directory_removed,
            error,
        } => {
            agents::print_delete_worktree_result(
                worktree_id,
                killed_agents,
                *branch_deleted,
                *remote_deleted,
                *directory_removed,
                error.as_deref(),
            );
        }
        Response::ReadResult(report) => {
            print!("{}", crate::commands::read::format_report(report));
        }
        Response::LogsResult { agent_id, data } => {
            agents::print_logs_result(agent_id, data);
        }
        Response::ShuttingDown => {
            system::print_shutting_down();
        }
        // `pu mesh` prints its own replies; anything else gets the JSON.
        Response::MeshResult { .. }
        | Response::MirrorPushReady { .. }
        | Response::MirrorChunk { .. }
        | Response::MirrorDone { .. }
        | Response::MeshPresenceResult { .. }
        | Response::MeshAdminResult { .. }
        | Response::UpdateStatus { .. }
        | Response::AppUpdateRequested { .. }
        | Response::MeshEffectiveGrantsResult { .. }
        | Response::MeshPolicyResult { .. }
        | Response::MeshAdminCheckResult { .. }
        | Response::MeshRootKeyResult { .. }
        | Response::MeshPeersResult { .. }
        | Response::MeshInviteResult { .. }
        | Response::MeshJoinResult { .. }
        | Response::MeshPendingResult { .. }
        | Response::ProjectSettingsResult { .. }
        | Response::MeshJoinClaimResult { .. }
        | Response::DeviceHello(_)
        | Response::DeviceGrants(_) => {
            println!("{}", serde_json::to_string_pretty(response)?);
        }
        Response::RecoverRunResult { agent_id, runs } => {
            print!(
                "{}",
                crate::commands::recover::format_result(agent_id, runs)
            );
        }
        Response::Error {
            code,
            message,
            detail: _,
        } => {
            system::print_error(code, message);
        }
        Response::Ok => {}
        Response::Output { data, .. } => {
            print!("{}", String::from_utf8_lossy(data));
        }
        Response::AttachReady { buffered_bytes } => {
            println!("Attached ({buffered_bytes} bytes buffered)");
        }
        Response::WorkspaceSubscribed => {
            println!("Workspace subscription active");
        }
        Response::WorkspaceEvent {
            request_id,
            command,
            ..
        } => {
            println!("Workspace request {request_id}: {command:?}");
        }
        Response::WorkspaceResult { answer } => {
            crate::commands::workspace::print_answer(answer, false)?;
        }
        Response::StatusSubscribed => {
            println!("Status subscription active");
        }
        Response::StatusEvent { agents, worktrees } => {
            println!(
                "Status update: {} agents, {} worktrees",
                agents.len(),
                worktrees.len()
            );
        }
        Response::TemplateList { templates } => {
            definitions::print_template_list(templates);
        }
        Response::TemplateDetail {
            name,
            description,
            agent,
            body,
            source,
            variables,
            command,
        } => {
            definitions::print_template_detail(
                name,
                description,
                agent,
                body,
                source,
                variables,
                command,
            );
        }
        Response::AgentDefDetail {
            name,
            agent_type,
            template,
            inline_prompt,
            tags,
            scope,
            available_in_command_dialog,
            icon,
            command,
            role,
        } => {
            definitions::print_agent_def_detail(
                name,
                agent_type,
                template,
                inline_prompt,
                tags,
                scope,
                *available_in_command_dialog,
                icon,
                command,
                role,
            );
        }
        Response::ComputerTrust { .. } => crate::commands::computer::print(response),
        Response::AgentsWhose {
            agents,
            not_mine,
            lost,
            ..
        } => crate::commands::whose::print(agents, not_mine, *lost),
        Response::OwnTools { .. }
        | Response::OwnTool { .. }
        | Response::OwnToolsFound { .. }
        | Response::OwnToolSignInAt { .. }
        | Response::OwnToolCatalog { .. }
        | Response::OwnToolProgress { .. }
        | Response::OwnToolAsks { .. }
        | Response::OwnToolSigns { .. }
        | Response::OwnToolSigned { .. }
        | Response::OwnToolAsked { .. }
        | Response::OwnToolUses { .. }
        | Response::OwnToolWindow { .. }
        | Response::OwnToolResult { .. } => crate::commands::tool::print(response),
        Response::RoleList { roles } => crate::commands::role::print(roles),
        Response::SkillList { skills, conflicts } => {
            print!("{}", skills::skill_list_lines(skills, conflicts));
        }
        Response::SkillImportResult {
            imported,
            skipped,
            failed,
        } => {
            for name in imported {
                println!("imported {name}");
            }
            for name in skipped {
                println!("skipped {name} (the name is taken or not a skill name)");
            }
            for name in failed {
                println!("failed {name} (could not be copied)");
            }
        }
        Response::SkillDetail { skill, content, .. } => {
            println!("{}", skill.path);
            print!("{content}");
        }
        Response::AgentDefList { agent_defs } => {
            definitions::print_agent_def_list(agent_defs);
        }
        Response::SwarmDefDetail {
            name,
            worktree_count,
            worktree_template,
            roster,
            include_terminal,
            scope,
        } => {
            definitions::print_swarm_def_detail(
                name,
                *worktree_count,
                worktree_template,
                roster,
                *include_terminal,
                scope,
            );
        }
        Response::SwarmDefList { swarm_defs } => {
            definitions::print_swarm_def_list(swarm_defs);
        }
        Response::RunSwarmResult { spawned_agents } => {
            execution::print_run_swarm_result(spawned_agents);
        }
        Response::RunSwarmPartial {
            spawned_agents,
            error_code,
            error_message,
        } => {
            execution::print_run_swarm_partial(spawned_agents, error_code, error_message);
        }
        Response::DiffResult { diffs } => {
            execution::print_diff_result(diffs);
        }
        Response::PulseReport {
            worktrees,
            root_agents,
        } => {
            execution::print_pulse_report(worktrees, root_agents);
        }
        Response::AgentTriggers(list) => triggers::print_list(list),
        Response::TriggerPresets { presets } => triggers::print_presets(presets),
        Response::TriggerPreset { preset } => triggers::print_preset(preset),
        Response::CommitChecks(checks) => {
            print!("{}", execution::commit_check_lines(checks));
        }
        Response::GateResult { passed, output } => {
            execution::print_gate_result(*passed, output);
        }
        Response::GlobalAgentSettingsReport {
            agent_status_tracking,
            agent_tools,
            launch_args,
            commands,
            ..
        } => {
            println!("Agent status tracking: {agent_status_tracking}");
            println!("PurePoint tools for agents: {agent_tools}");
            for (agent, command) in commands.iter().flatten() {
                println!("Command for {agent} (all projects): {command}");
            }
            for (agent, args) in launch_args {
                println!("Launch args for {agent} (all projects): {args}");
            }
        }
        Response::ConfigReport {
            default_agent,
            agents,
            ..
        } => {
            system::print_config_report(default_agent, agents);
        }
        Response::FsListResult { .. }
        | Response::FsStatResult { .. }
        | Response::FsReadResult { .. }
        | Response::ConversationAttachmentData { .. }
        | Response::ConversationPlan { .. }
        | Response::ConversationSigned { .. }
        | Response::OwnToolPhone { .. }
        | Response::OwnToolPhones { .. }
        | Response::ConversationItems { .. }
        | Response::DataChunk { .. }
        | Response::InventoryRows { .. }
        | Response::ReadRecords { .. }
        | Response::ConversationActionResult { .. }
        | Response::ConversationReviewSources { .. }
        | Response::ConversationComputer { .. }
        | Response::WorktreeChanges { .. }
        | Response::HostBranch { .. }
        | Response::Pictures { .. }
        | Response::FsWriteResult { .. }
        | Response::FsSubscribed
        | Response::FsEvent { .. }
        | Response::GitExecResult { .. }
        | Response::AttachFileResult { .. } => {
            println!("{}", serde_json::to_string_pretty(response)?);
        }
    }
    Ok(())
}

/// `<tab id>  <url>  "<title>"`, with loading and driver noted.
/// `S1  iPhone 17  iOS 26.3  on  ag-1`, with what an agent has to know after it.
pub fn sim_line(sim: &pu_core::protocol::SimInfo) -> String {
    use pu_core::protocol::{SimDriver, SimOrientation, SimPlatform, SimPower};
    let system = match sim.platform {
        SimPlatform::Ios => "iOS",
        SimPlatform::Android => "Android",
    };
    let power = match sim.power {
        SimPower::Off => "off",
        SimPower::Booting => "booting",
        SimPower::On => "on",
        SimPower::ShuttingDown => "shutting down",
    };
    let mut line = format!(
        "{}  {}  {system} {}  {power}",
        sim.sim_id, sim.name, sim.os_version
    );
    if let Some(screen) = &sim.screen {
        let turned = match screen.orientation {
            SimOrientation::Portrait => "",
            SimOrientation::PortraitUpsideDown => " upside down",
            SimOrientation::LandscapeLeft | SimOrientation::LandscapeRight => " landscape",
        };
        line.push_str(&format!("  {}x{}{turned}", screen.width, screen.height));
    }
    if sim.made_by_purepoint {
        line.push_str("  [PurePoint's]");
    }
    if let Some(claim) = &sim.claim {
        let holder = claim.agent_id.as_deref().unwrap_or("another project");
        line.push_str(&format!("  [used by {holder}]"));
    }
    if sim.driver == SimDriver::Human {
        line.push_str("  [a person is driving]");
    }
    if sim.recording {
        line.push_str("  [recording]");
    }
    if let Some(progress) = &sim.progress {
        line.push_str(&format!("  {}", progress.message));
    }
    if let Some(problem) = &sim.problem {
        line.push_str(&format!("  {}", problem.message));
    }
    line
}

pub fn browser_tab_line(tab: &pu_core::protocol::BrowserTabInfo) -> String {
    let mut line = format!("{}  {}", tab.tab_id, tab.url);
    if !tab.title.is_empty() {
        line.push_str(&format!("  \"{}\"", tab.title));
    }
    if tab.loading {
        line.push_str("  (loading)");
    }
    if tab.driver == pu_core::protocol::BrowserDriver::Human {
        line.push_str("  (a person is driving)");
    }
    if tab.sign_in {
        line.push_str("  (waiting: a person is signing in on this machine)");
    }
    line
}

/// What an agent should do about a page only a person can sign in to.
pub fn sign_in_hint(tab: &pu_core::protocol::BrowserTabInfo) -> Option<String> {
    let needed = tab.sign_in_needed.as_ref()?;
    Some(format!(
        "  {} needs the person to sign in, in a browser window. Show them this page (`pu browser show --tab {}`) and ask them to click Sign In… in its pane, on the machine it runs on. Once is enough for every project there. Never ask for a password or a code.",
        needed.site, tab.tab_id
    ))
}

fn print_sign_in_hint(tab: &pu_core::protocol::BrowserTabInfo) {
    if let Some(hint) = sign_in_hint(tab) {
        println!("{hint}");
    }
}

/// `pu doctor` lines for the processes running beside chat agents.
fn companion_lines(companions: &[pu_core::protocol::CompanionHealth]) -> Vec<String> {
    companions
        .iter()
        .map(|c| {
            let state = if c.running { "running" } else { "not running" };
            let address = match (c.port, c.loopback) {
                (Some(port), true) => format!("loopback:{port}"),
                (Some(port), false) => format!("port {port} NOT loopback"),
                (None, _) => "no address".into(),
            };
            let refreshed = c.last_refresh_ms.map_or_else(
                || "never re-read".to_owned(),
                |ms| {
                    chrono::DateTime::from_timestamp_millis(ms).map_or_else(
                        || "re-read".to_owned(),
                        |at| {
                            format!(
                                "re-read {}",
                                at.with_timezone(&chrono::Local).format("%H:%M:%S")
                            )
                        },
                    )
                },
            );
            let error = c
                .last_error
                .as_ref()
                .map(|e| format!("  error: {e}"))
                .unwrap_or_default();
            format!(
                "  {} {} for {}: {state}, {address}, {refreshed}{error}",
                c.agent, c.kind, c.agent_id
            )
        })
        .collect()
}
