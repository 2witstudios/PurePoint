//! `MachineStats` and `SubscribeMachineStats` (MESH-LOAD.1, .3): the
//! engine's part of a sample (its running agents, the agent CLIs on its
//! PATH) beside the host's (`crate::machine_stats`).

use std::path::Path;
use std::sync::Arc;

use pu_core::protocol::{AgentCli, MachineStats};

use super::Engine;
use super::inventory::RunningAgents;
use crate::machine_stats::{self, Sampler};

impl Engine {
    /// This machine's stats, at most [`machine_stats::CACHE_FOR`] old, or
    /// why they couldn't be sampled.
    pub async fn machine_stats(&self) -> Result<MachineStats, String> {
        self.machine_stats.get(|| self.sample_machine_stats()).await
    }

    /// The 2 s cache and its subscribers, for the stream.
    pub fn machine_stats_sampler(&self) -> &Arc<Sampler> {
        &self.machine_stats
    }

    async fn sample_machine_stats(&self) -> Result<MachineStats, String> {
        let slot = self
            .machine_stats
            .begin_host()
            .ok_or_else(|| "an earlier sample of this machine is still running".to_string())?;
        let host = tokio::task::spawn_blocking(move || {
            let _slot = slot;
            let worktrees = pu_core::worktree_layout::worktrees_root().unwrap_or_default();
            let lock = machine_stats::heavy_build_lock();
            machine_stats::sample_host(&worktrees, lock.as_deref())
        });
        let (running, agent_clis) = tokio::join!(self.running_agents(), self.agent_clis());
        // A sample that failed is unknown, never an idle machine.
        let host = host
            .await
            .map_err(|error| format!("sampling this machine failed: {error}"))?;
        let count = |agents: usize| u32::try_from(agents).unwrap_or(u32::MAX);
        Ok(MachineStats {
            cpu_count: host.cpu_count,
            load_1m: host.load_1m,
            mem_total_bytes: host.mem_total_bytes,
            mem_used_bytes: host.mem_used_bytes,
            disk_free_bytes: host.disk_free_bytes,
            disk_total_bytes: host.disk_total_bytes,
            agents_running: count(running.count),
            agents_resumable: running.resumable.map(count),
            agents_ending: running
                .resumable
                .map(|resumable| count(running.count.saturating_sub(resumable))),
            heavy_builds_running: host.heavy_builds_running,
            on_battery: host.on_battery,
            agent_clis,
            os: Some(std::env::consts::OS.to_owned()),
            sampled_at: chrono::Utc::now(),
        })
    }

    /// Every running agent, terminal or chat, by the inventory's rule, so the
    /// count agrees with `pu status`. The machine-wide inventory leaves out
    /// this machine's Home, so its agents are added.
    async fn running_agents(&self) -> RunningAgents {
        let home = async {
            match self.machine_home_scope() {
                Some(scope) => self.count_running(Some(scope)).await,
                None => RunningAgents {
                    count: 0,
                    resumable: Some(0),
                },
            }
        };
        let (projects, home) = tokio::join!(self.count_running(None), home);
        RunningAgents {
            count: projects.count + home.count,
            resumable: projects
                .resumable
                .zip(home.resumable)
                .map(|(projects, home)| projects + home),
        }
    }

    /// The built-in agents (no project's: a project may name its own
    /// commands, which are its data) and whether each is on the PATH
    /// agents launch with, resolved as a launch resolves it. The other agents
    /// PurePoint knows follow, those that are installed.
    async fn agent_clis(&self) -> Vec<AgentCli> {
        let env = self.agent_env().await;
        let cwd = self.home.as_deref().unwrap_or(Path::new("/"));
        pu_core::types::default_agents()
            .iter()
            .filter(|(_, cfg)| cfg.command.trim() != "shell")
            .map(|(name, cfg)| AgentCli {
                name: name.clone(),
                installed: super::resolve_catalog_executable(cfg, name, cwd, &env).is_some(),
            })
            .chain(pu_core::types::known_agents().filter_map(|agent| {
                let cfg = pu_core::types::AgentConfig {
                    command: pu_core::types::default_command(agent.id),
                    ..pu_core::types::AgentConfig::named(agent.id)
                };
                super::resolve_catalog_executable(&cfg, agent.id, cwd, &env).map(|_| AgentCli {
                    name: agent.id.to_owned(),
                    installed: true,
                })
            }))
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use pu_core::canon::CanonicalPath;
    use pu_core::manifest;
    use pu_core::protocol::{Request, Response};
    use pu_core::types::AgentMode;

    use super::Engine;

    /// MESH-RUN.5: a chat has no terminal session, so counting sessions alone
    /// called a machine full of chats idle.
    #[tokio::test]
    async fn given_a_terminal_and_chats_should_count_every_running_agent() {
        let (engine, terminal, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        let mut project = manifest::read_manifest(&root).unwrap();
        let mut ready = project.agents[&terminal].clone();
        ready.id = "ag-chat".into();
        ready.agent_type = "claude".into();
        ready.mode = AgentMode::Chat;
        ready.pid = None;
        let mut suspended = ready.clone();
        suspended.id = "ag-chat-suspended".into();
        suspended.suspended = true;
        for chat in [ready, suspended] {
            project.agents.insert(chat.id.clone(), chat);
        }
        manifest::write_manifest(&root, &project).unwrap();

        let stats = engine.sample_machine_stats().await.unwrap();

        assert_eq!(stats.agents_running, 2);
        assert_eq!(
            (stats.agents_resumable, stats.agents_ending),
            (Some(1), Some(1)),
            "the chat stays, the terminal ends"
        );

        // The same terminal, running an agent with a session to go back to,
        // then one PurePoint can't resume.
        for (agent_type, expected) in [("claude", (2, 0)), ("amp", (1, 1))] {
            manifest::update_manifest(&root, |mut m| {
                let agent = m.agents.get_mut(&terminal).unwrap();
                agent.agent_type = agent_type.into();
                agent.session_id = Some("session-1".into());
                m
            })
            .unwrap();
            let stats = engine.sample_machine_stats().await.unwrap();
            assert_eq!(
                (stats.agents_resumable, stats.agents_ending),
                (Some(expected.0), Some(expected.1)),
                "{agent_type}"
            );
        }
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    /// An agent of a project that can't be read may be resumable: saying it
    /// ends for good would be a guess.
    #[tokio::test]
    async fn given_a_project_that_cannot_be_read_should_not_say_what_a_restart_ends() {
        let (engine, _terminal, tmp) = crate::test_helpers::init_and_spawn().await;
        let root = tmp.path().join("project").canonical().unwrap();
        std::fs::write(pu_core::paths::manifest_path(&root), "not a manifest").unwrap();

        let stats = engine.sample_machine_stats().await.unwrap();

        assert_eq!(stats.agents_running, 1);
        assert_eq!((stats.agents_resumable, stats.agents_ending), (None, None));
        engine.kill_all_sessions(Duration::from_millis(10)).await;
    }

    #[tokio::test]
    async fn given_a_chat_in_the_machine_home_should_count_it_once() {
        let sandbox = tempfile::TempDir::new().unwrap();
        let home = sandbox.path().join("home");
        std::fs::create_dir(&home).unwrap();
        let registry = sandbox.path().join("projects.json");
        let mut engine = Engine::with_project_registry(registry).unwrap();
        engine.home = Some(home);
        let Response::MachineHome { scope, .. } =
            engine.handle_request(Request::OpenMachineHome).await
        else {
            panic!("expected Home workspace");
        };
        let chat = serde_json::from_value(serde_json::json!({
            "id": "ag-home-chat", "name": "chat", "agentType": "claude", "mode": "chat",
            "status": "running", "startedAt": "2026-01-01T00:00:00Z",
        }))
        .unwrap();
        manifest::update_manifest(scope.as_ref(), |mut m| {
            m.agents.insert("ag-home-chat".into(), chat);
            m
        })
        .unwrap();

        let stats = engine.sample_machine_stats().await.unwrap();

        assert_eq!(stats.agents_running, 1);
        assert_eq!(
            (stats.agents_resumable, stats.agents_ending),
            (Some(1), Some(0))
        );
    }
}
