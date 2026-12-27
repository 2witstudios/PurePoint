use crate::principal::Launcher;
use std::path::Path;

use pu_core::paths;
use pu_core::protocol::{Response, SwarmDefInfo, SwarmRosterEntryPayload};

use super::super::{Engine, SpawnParams};

impl Engine {
    pub(in crate::engine) async fn handle_list_swarm_defs(&self, project_root: &str) -> Response {
        let pr = project_root.to_string();
        match tokio::task::spawn_blocking(move || {
            let root = Path::new(&pr);
            let defs = pu_core::swarm_def::list_swarm_defs(root);
            let infos: Vec<SwarmDefInfo> = defs
                .into_iter()
                .map(|d| SwarmDefInfo {
                    name: d.name,
                    worktree_count: d.worktree_count,
                    worktree_template: d.worktree_template,
                    roster: d
                        .roster
                        .into_iter()
                        .map(|r| SwarmRosterEntryPayload {
                            agent_def: r.agent_def,
                            role: r.role,
                            quantity: r.quantity,
                        })
                        .collect(),
                    include_terminal: d.include_terminal,
                    scope: d.scope,
                })
                .collect();
            infos
        })
        .await
        {
            Ok(swarm_defs) => Response::SwarmDefList { swarm_defs },
            Err(e) => Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("task join error: {e}"),
                detail: None,
            },
        }
    }

    pub(in crate::engine) async fn handle_get_swarm_def(
        &self,
        project_root: &str,
        name: &str,
        scope: Option<String>,
    ) -> Response {
        let pr = project_root.to_string();
        let n = name.to_string();
        match tokio::task::spawn_blocking(move || {
            pu_core::swarm_def::find_swarm_def_in(Path::new(&pr), &n, scope.as_deref())
        })
        .await
        {
            Ok(Some(d)) => Response::SwarmDefDetail {
                name: d.name,
                worktree_count: d.worktree_count,
                worktree_template: d.worktree_template,
                roster: d
                    .roster
                    .into_iter()
                    .map(|r| SwarmRosterEntryPayload {
                        agent_def: r.agent_def,
                        role: r.role,
                        quantity: r.quantity,
                    })
                    .collect(),
                include_terminal: d.include_terminal,
                scope: d.scope,
            },
            Ok(None) => Response::Error {
                code: "NOT_FOUND".into(),
                message: format!("swarm def '{name}' not found"),
                detail: None,
            },
            Err(e) => Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("task join error: {e}"),
                detail: None,
            },
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(in crate::engine) async fn handle_save_swarm_def(
        &self,
        project_root: &str,
        name: &str,
        worktree_count: u32,
        worktree_template: &str,
        roster: Vec<SwarmRosterEntryPayload>,
        include_terminal: bool,
        scope: &str,
    ) -> Response {
        let dir = match Self::resolve_scope_dir(
            project_root,
            scope,
            paths::swarms_dir,
            paths::global_swarms_dir,
        ) {
            Ok(d) => d,
            Err(msg) => {
                return Response::Error {
                    code: "IO_ERROR".into(),
                    message: msg,
                    detail: None,
                };
            }
        };
        let def = pu_core::swarm_def::SwarmDef {
            name: name.to_string(),
            worktree_count,
            worktree_template: worktree_template.to_string(),
            roster: roster
                .into_iter()
                .map(|r| pu_core::swarm_def::SwarmRosterEntry {
                    agent_def: r.agent_def,
                    role: r.role,
                    quantity: r.quantity,
                })
                .collect(),
            include_terminal,
            scope: scope.to_string(),
        };
        match tokio::task::spawn_blocking(move || pu_core::swarm_def::save_swarm_def(&dir, &def))
            .await
        {
            Ok(Ok(())) => Response::Ok,
            Ok(Err(e)) => Response::Error {
                code: "IO_ERROR".into(),
                message: format!("failed to save swarm def: {e}"),
                detail: None,
            },
            Err(e) => Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("task join error: {e}"),
                detail: None,
            },
        }
    }

    pub(in crate::engine) async fn handle_delete_swarm_def(
        &self,
        project_root: &str,
        name: &str,
        scope: &str,
    ) -> Response {
        let dir = match Self::resolve_scope_dir(
            project_root,
            scope,
            paths::swarms_dir,
            paths::global_swarms_dir,
        ) {
            Ok(d) => d,
            Err(msg) => {
                return Response::Error {
                    code: "IO_ERROR".into(),
                    message: msg,
                    detail: None,
                };
            }
        };
        let n = name.to_string();
        match tokio::task::spawn_blocking(move || pu_core::swarm_def::delete_swarm_def(&dir, &n))
            .await
        {
            Ok(Ok(_)) => Response::Ok,
            Ok(Err(e)) => Response::Error {
                code: "IO_ERROR".into(),
                message: format!("failed to delete swarm def: {e}"),
                detail: None,
            },
            Err(e) => Response::Error {
                code: "INTERNAL_ERROR".into(),
                message: format!("task join error: {e}"),
                detail: None,
            },
        }
    }

    // --- RunSwarm handler ---

    pub(in crate::engine) async fn handle_run_swarm(
        &self,
        project_root: &str,
        swarm_name: &str,
        vars: std::collections::HashMap<String, String>,
        base_commit: Option<String>,
        launched_by: Launcher,
    ) -> Response {
        // Read the swarm definition
        let pr = project_root.to_string();
        let sn = swarm_name.to_string();
        let swarm_def = match tokio::task::spawn_blocking(move || {
            pu_core::swarm_def::find_swarm_def(Path::new(&pr), &sn)
        })
        .await
        {
            Ok(Some(def)) => def,
            Ok(None) => {
                return Response::Error {
                    code: "NOT_FOUND".into(),
                    message: format!("swarm def '{swarm_name}' not found"),
                    detail: None,
                };
            }
            Err(e) => {
                return Response::Error {
                    code: "INTERNAL_ERROR".into(),
                    message: format!("task join error: {e}"),
                    detail: None,
                };
            }
        };

        // Pre-resolve all agent defs and their prompts once, before iterating worktrees.
        let mut resolved_roster: Vec<(pu_core::agent_def::AgentDef, String, Option<String>, u32)> =
            Vec::new();
        for entry in &swarm_def.roster {
            let pr2 = project_root.to_string();
            let ad_name = entry.agent_def.clone();
            let agent_def = match tokio::task::spawn_blocking(move || {
                pu_core::agent_def::find_agent_def(Path::new(&pr2), &ad_name)
            })
            .await
            {
                Ok(Some(def)) => def,
                Ok(None) => {
                    return Response::Error {
                        code: "NOT_FOUND".into(),
                        message: format!(
                            "agent def '{}' referenced by swarm not found",
                            entry.agent_def
                        ),
                        detail: None,
                    };
                }
                Err(e) => {
                    return Response::Error {
                        code: "INTERNAL_ERROR".into(),
                        message: format!("task join error: {e}"),
                        detail: None,
                    };
                }
            };

            let (prompt, template_command) = if let Some(ref tpl_name) = agent_def.template {
                let pr3 = project_root.to_string();
                let tn = tpl_name.clone();
                let vars_clone = vars.clone();
                match tokio::task::spawn_blocking(move || {
                    pu_core::template::find_template(Path::new(&pr3), &tn)
                })
                .await
                {
                    Ok(Some(tpl)) => {
                        let rendered = pu_core::template::render(&tpl, &vars_clone);
                        let cmd = pu_core::template::render_command(&tpl, &vars_clone);
                        (rendered, cmd)
                    }
                    Ok(None) => {
                        return Response::Error {
                            code: "NOT_FOUND".into(),
                            message: format!("template '{tpl_name}' not found"),
                            detail: None,
                        };
                    }
                    Err(e) => {
                        return Response::Error {
                            code: "INTERNAL_ERROR".into(),
                            message: format!("task join error: {e}"),
                            detail: None,
                        };
                    }
                }
            } else {
                (agent_def.inline_prompt.clone().unwrap_or_default(), None)
            };

            resolved_roster.push((agent_def, prompt, template_command, entry.quantity));
        }

        // Each worktree first, in order, so every spawn below joins an
        // existing one. A worktree the roster leaves empty is never made.
        let has_agents = resolved_roster.iter().any(|(.., quantity)| *quantity > 0);
        if let Some(refusal) = Self::refuse_unpinned(
            &launched_by,
            has_agents && swarm_def.worktree_count > 0,
            base_commit.as_deref(),
        ) {
            return refusal;
        }
        let mut worktrees = Vec::new();
        let mut failure: Option<(String, String)> = None;
        for wt_index in 0..swarm_def.worktree_count {
            if !has_agents {
                break;
            }
            let wt_name = if swarm_def.worktree_template.is_empty() {
                format!("{swarm_name}-{wt_index}")
            } else {
                swarm_def
                    .worktree_template
                    .replace("{index}", &wt_index.to_string())
            };
            match self
                .handle_create_worktree(
                    project_root,
                    crate::engine::worktree_ops::NewWorktree {
                        name: Some(wt_name.clone()),
                        base_commit: base_commit.clone(),
                        ..Default::default()
                    },
                    &launched_by,
                )
                .await
            {
                Response::CreateWorktreeResult { worktree_id, .. } => {
                    worktrees.push((wt_index, wt_name, worktree_id));
                }
                Response::Error {
                    code,
                    message,
                    detail: _,
                } => {
                    failure = Some((code, message));
                    break;
                }
                other => {
                    failure = Some((
                        "INTERNAL_ERROR".into(),
                        format!("unexpected worktree reply: {other:?}"),
                    ));
                    break;
                }
            }
        }

        let mut jobs = Vec::new();
        for (wt_index, wt_name, worktree_id) in &worktrees {
            let mut first = true;
            for (agent_def, prompt, template_command, quantity) in &resolved_roster {
                for q in 0..*quantity {
                    // The first agent is named after its worktree.
                    let name = if std::mem::take(&mut first) {
                        pu_core::id::normalize_worktree_name(wt_name)
                    } else {
                        format!("{}-{}-{wt_index}-{q}", swarm_name, agent_def.name)
                    };
                    // Agent def command takes precedence, then template command
                    let command = agent_def
                        .command
                        .clone()
                        .or_else(|| template_command.clone());
                    let mut params = swarm_spawn_params(
                        project_root,
                        worktree_id,
                        name,
                        prompt.clone(),
                        agent_def.agent_type.clone(),
                        command,
                        launched_by.clone(),
                    );
                    params.role = agent_def.role.clone();
                    jobs.push(SwarmSpawn {
                        worktree_id: worktree_id.clone(),
                        terminal: false,
                        params,
                    });
                }
            }
            if swarm_def.include_terminal {
                jobs.push(SwarmSpawn {
                    worktree_id: worktree_id.clone(),
                    terminal: true,
                    params: swarm_spawn_params(
                        project_root,
                        worktree_id,
                        format!("{swarm_name}-terminal-{wt_index}"),
                        String::new(),
                        "terminal".into(),
                        None,
                        launched_by.clone(),
                    ),
                });
            }
        }

        // All at once, up to a limit: each spawn holds its slot until its
        // prompt is delivered, which mostly waits on the agent starting.
        let slots = tokio::sync::Semaphore::new(SWARM_SPAWN_LIMIT);
        let slots = &slots;
        let replies = futures_util::future::join_all(jobs.into_iter().map(|job| async move {
            let _slot = slots
                .acquire()
                .await
                .expect("the semaphore is never closed");
            let name = job.params.name.clone().unwrap_or_default();
            let reply = self.handle_spawn(job.params).await;
            (job.worktree_id, job.terminal, name, reply)
        }))
        .await;

        // A spawn can fail after publishing its agent (the prompt was not
        // confirmed, or the agent exited first): that agent is in the
        // manifest and may be running, so it counts as started and is
        // reported. Unreadable, nothing counts as unstarted.
        let manifest = self.read_manifest_async(project_root).await.ok();
        let published = |worktree_id: &str, name: &str| {
            manifest.as_ref().and_then(|m| {
                m.worktrees
                    .get(worktree_id)?
                    .agents
                    .values()
                    .find(|a| a.name == name)
                    .map(|a| a.id.clone())
            })
        };
        let mut spawned = Vec::new();
        for (worktree_id, terminal, name, reply) in replies {
            match reply {
                Response::SpawnResult { agent_id, .. } => {
                    spawned.push((worktree_id, terminal, agent_id));
                }
                Response::Error {
                    code,
                    message,
                    detail: _,
                } => {
                    if let Some(agent_id) = published(&worktree_id, &name) {
                        spawned.push((worktree_id, terminal, agent_id));
                    }
                    // A bare terminal is a convenience; its failure is not the swarm's.
                    if !terminal && failure.is_none() {
                        failure = Some((code, message));
                    }
                }
                _ => {}
            }
        }
        // A worktree none of whose agents started is undone, as a failed
        // first spawn would have undone the worktree it made.
        for (_, _, worktree_id) in &worktrees {
            let started = manifest.is_none()
                || spawned
                    .iter()
                    .any(|(wt, terminal, _)| wt == worktree_id && !terminal);
            if !started {
                self.handle_delete_worktree(project_root, worktree_id, false, None)
                    .await;
                spawned.retain(|(wt, ..)| wt != worktree_id);
            }
        }
        let spawned_agents = spawned.into_iter().map(|(.., id)| id).collect();

        match failure {
            Some((error_code, error_message)) => Response::RunSwarmPartial {
                spawned_agents,
                error_code,
                error_message,
            },
            None => Response::RunSwarmResult { spawned_agents },
        }
    }
}

/// How many of a swarm's spawns run at once.
const SWARM_SPAWN_LIMIT: usize = 8;

struct SwarmSpawn {
    worktree_id: String,
    /// The worktree's bare terminal rather than a roster agent.
    terminal: bool,
    params: SpawnParams,
}

pub(in crate::engine) fn swarm_spawn_params(
    project_root: &str,
    worktree_id: &str,
    name: String,
    prompt: String,
    agent_type: String,
    terminal_command: Option<String>,
    launched_by: Launcher,
) -> SpawnParams {
    SpawnParams {
        mode: None,
        project_root: project_root.to_string(),
        prompt,
        agent_type,
        name: Some(name),
        base: None,
        parent_worktree_id: None,
        root: false,
        worktree: Some(worktree_id.to_string()),
        terminal_command,
        no_auto: false,
        extra_args: vec![],
        plan_mode: false,
        trigger: None,
        placement: None,
        fetch_base: false,
        base_commit: None,
        launched_by,
        role: None,
    }
}

#[cfg(all(test, unix))]
mod tests {
    use std::time::{Duration, Instant};

    use pu_core::protocol::{Request, Response};
    use serde_json::json;

    use crate::engine::workspace_context::CONTEXT_POINTER;
    use crate::test_helpers::{fake_claude_project, fake_submits};

    /// What one fake Claude submit holds: the task, then the context pointer every launch
    /// that is not the real `claude` gets (the fake records the typed text without the
    /// blank line between them).
    fn delivered_prompt() -> String {
        format!("build the thing{CONTEXT_POINTER}")
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_a_five_agent_swarm_should_deliver_every_prompt_within_one_and_a_half_spawns() {
        // given: Claude agents whose input box appears 1.5s after launch
        let (engine, pr, _tmp) = fake_claude_project(1500).await;
        for request in [
            json!({"type":"save_agent_def", "project_root":pr, "name":"builder",
                "agent_type":"claude", "inline_prompt":"build the thing", "scope":"local"}),
            json!({"type":"save_swarm_def", "project_root":pr, "name":"crew", "worktree_count":1,
                "roster":[{"role":"builder", "agent_def":"builder", "quantity":5}], "scope":"local"}),
        ] {
            let reply = engine
                .handle_request(serde_json::from_value(request).unwrap())
                .await;
            assert!(!matches!(reply, Response::Error { .. }), "{reply:?}");
        }
        let started = Instant::now();
        let single = engine
            .handle_request(
                serde_json::from_value(json!({
                    "type": "spawn", "project_root": pr, "agent": "claude",
                    "prompt": "build the thing", "name": "solo",
                }))
                .unwrap(),
            )
            .await;
        let single_time = started.elapsed();
        assert!(matches!(single, Response::SpawnResult { .. }), "{single:?}");

        // when
        let started = Instant::now();
        let result = engine
            .handle_request(Request::RunSwarm {
                project_root: pr.clone(),
                swarm_name: "crew".into(),
                vars: Default::default(),
                base_commit: None,
            })
            .await;
        let swarm_time = started.elapsed();

        // then: five agents in one worktree, each prompted exactly once
        let Response::RunSwarmResult { spawned_agents } = result else {
            panic!("expected swarm result, got {result:?}");
        };
        assert_eq!(spawned_agents.len(), 5);
        let manifest = pu_core::manifest::read_manifest(std::path::Path::new(&pr)).unwrap();
        let crew = manifest
            .worktrees
            .values()
            .find(|wt| wt.agents.contains_key(&spawned_agents[0]))
            .expect("the swarm's worktree");
        assert_eq!(crew.name, "crew-0");
        for agent in &spawned_agents {
            assert!(crew.agents.contains_key(agent), "{agent} is not in crew-0");
            assert_eq!(fake_submits(&pr, agent), vec![delivered_prompt()]);
        }
        assert!(
            swarm_time.as_secs_f64() <= 1.5 * single_time.as_secs_f64(),
            "swarm took {swarm_time:?}, one spawn {single_time:?}"
        );
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test(flavor = "multi_thread")]
    async fn given_swarm_agents_whose_prompts_go_unconfirmed_should_keep_and_report_them() {
        // given: agents whose prompts are submitted but never echoed, so
        // every spawn fails with PROMPT_DELIVERY_FAILED (unconfirmed) after
        // publishing an agent that is still running
        let (engine, pr, _tmp) = fake_claude_project(0).await;
        let config = std::path::Path::new(&pr).join(".pu/config.yaml");
        let yaml = std::fs::read_to_string(&config).unwrap();
        std::fs::write(
            &config,
            yaml.replace("--ready-delay-ms", "--no-echo --ready-delay-ms"),
        )
        .unwrap();
        for request in [
            json!({"type":"save_agent_def", "project_root":pr, "name":"builder",
                "agent_type":"claude", "inline_prompt":"build the thing", "scope":"local"}),
            json!({"type":"save_swarm_def", "project_root":pr, "name":"crew", "worktree_count":1,
                "roster":[{"role":"builder", "agent_def":"builder", "quantity":2}], "scope":"local"}),
        ] {
            let reply = engine
                .handle_request(serde_json::from_value(request).unwrap())
                .await;
            assert!(!matches!(reply, Response::Error { .. }), "{reply:?}");
        }

        // when
        let result = engine
            .handle_request(Request::RunSwarm {
                project_root: pr.clone(),
                swarm_name: "crew".into(),
                vars: Default::default(),
                base_commit: None,
            })
            .await;

        // then: both agents reported, and their worktree kept
        let Response::RunSwarmPartial {
            spawned_agents,
            error_code,
            ..
        } = result
        else {
            panic!("expected a partial swarm, got {result:?}");
        };
        assert_eq!(error_code, "PROMPT_DELIVERY_FAILED");
        assert_eq!(spawned_agents.len(), 2, "{spawned_agents:?}");
        let manifest = pu_core::manifest::read_manifest(std::path::Path::new(&pr)).unwrap();
        let crew = manifest
            .worktrees
            .values()
            .find(|wt| wt.name == "crew-0")
            .expect("the swarm's worktree is kept");
        for agent in &spawned_agents {
            assert!(crew.agents.contains_key(agent), "{agent} is not in crew-0");
            assert_eq!(fake_submits(&pr, agent), vec![delivered_prompt()]);
        }
        assert!(std::path::Path::new(&crew.path).exists());
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }
}
