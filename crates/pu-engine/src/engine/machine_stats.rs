//! `MachineStats` and `SubscribeMachineStats` (MESH-LOAD.1, .3): the
//! engine's part of a sample (its running agents, the agent CLIs on its
//! PATH) beside the host's (`crate::machine_stats`).

use std::path::Path;
use std::sync::Arc;

use pu_core::protocol::{AgentCli, MachineStats};

use super::Engine;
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
        let agents_running = {
            let sessions = self.sessions.lock().await;
            sessions
                .values()
                .filter(|handle| handle.exit_rx.borrow().is_none())
                .count()
        };
        let agent_clis = self.agent_clis().await;
        // A sample that failed is unknown, never an idle machine.
        let host = host
            .await
            .map_err(|error| format!("sampling this machine failed: {error}"))?;
        Ok(MachineStats {
            cpu_count: host.cpu_count,
            load_1m: host.load_1m,
            mem_total_bytes: host.mem_total_bytes,
            mem_used_bytes: host.mem_used_bytes,
            disk_free_bytes: host.disk_free_bytes,
            disk_total_bytes: host.disk_total_bytes,
            agents_running: u32::try_from(agents_running).unwrap_or(u32::MAX),
            heavy_builds_running: host.heavy_builds_running,
            on_battery: host.on_battery,
            agent_clis,
            sampled_at: chrono::Utc::now(),
        })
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
