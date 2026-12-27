use std::path::Path;

use crate::error::PuError;
use crate::types::{AgentConfig, Config, LaunchArgs};
use crate::{paths, private_fs};

/// What the daemon gives the `pu mcp` of a chat, and nothing else, to prove
/// whose it is ([`crate::protocol::Credential`]).
pub const CREDENTIAL_ENV: &str = "PU_CREDENTIAL";
/// Every process of a run inherits its run ID (C14).
pub const RUN_ID_ENV: &str = "PU_RUN_ID";

#[derive(Debug, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct GlobalAgentSettings {
    /// Observe agent status (working/idle/question) through the native adapters.
    #[serde(default = "crate::serde_defaults::default_true")]
    pub agent_status_tracking: bool,
    /// Give every agent PurePoint's own tools, over MCP.
    #[serde(default = "crate::serde_defaults::default_true")]
    pub agent_tools: bool,
    /// Per-agent command for every project on this machine, used when a
    /// project's `.pu/config.yaml` leaves `command` unset. An agent type that
    /// is not built in is an agent the user added.
    #[serde(default, skip_serializing_if = "indexmap::IndexMap::is_empty")]
    pub commands: indexmap::IndexMap<String, String>,
    /// Per-agent-type launch args for every project on this machine, used when a
    /// project's `.pu/config.yaml` leaves `launchArgs` unset.
    #[serde(default, skip_serializing_if = "indexmap::IndexMap::is_empty")]
    pub launch_args: indexmap::IndexMap<String, LaunchArgs>,
    /// macOS only: which runs start responsible for themselves, so the
    /// guardian can follow every process they start (C14 Rev 2.2.6). A run
    /// that is responsible for itself also needs its own privacy (TCC)
    /// grants instead of the app's. Default `remote`.
    #[serde(default, skip_serializing_if = "MacosResponsibility::is_default")]
    pub macos_responsibility: MacosResponsibility,
    /// The daemon's capacity limits (C15 Rev 2.2.7), read when it starts.
    #[serde(default, skip_serializing_if = "DaemonLimits::is_unset")]
    pub daemon_limits: DaemonLimits,
    /// The mesh listener's TCP port (C21 Rev 2.5; default 47950, 0 for
    /// an ephemeral port).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub mesh_port: Option<u16>,
    /// The mesh ingress limits (C25 Rev 2.5), read when the daemon starts.
    #[serde(default, skip_serializing_if = "MeshLimits::is_unset")]
    pub mesh_limits: MeshLimits,
    /// Where this computer answers as the mesh hub, `host:port` (C33 Rev
    /// 2.7). Bound only while the signed policy names this computer the
    /// hub; may be public (ruling 2).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub hub_addresses: Vec<String>,
    /// The hub's limits (C37 Rev 2.7), read when the daemon starts.
    #[serde(default, skip_serializing_if = "MeshHubLimits::is_unset")]
    pub mesh_hub_limits: MeshHubLimits,
    /// Whether the hub keeps a bare mirror of each project a location asks
    /// it for (MESH-MIRROR), so worktrees start at exact commits without
    /// the project's origin. Unset is on; `false` turns it off.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub hub_mirror: Option<bool>,
    /// Review bots whose comments a chat's pull request messages may quote,
    /// as people with write access are (TRIG-2.3). Logins, `[bot]` optional.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub review_bots: Vec<String>,
}

/// The hub's limits (C37 Rev 2.7, starting values). An unset or zero value
/// keeps the daemon's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshHubLimits {
    /// Splices in flight in all (default 64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splices: Option<u32>,
    /// Splices in flight to one member (default 8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_splices: Option<u32>,
    /// Splices in flight from one source address (default 8).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub source_splices: Option<u32>,
    /// Splices waiting for a dial-back (default 32).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<u32>,
    /// MiB a second per splice (default 16).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub splice_mib_per_second: Option<u32>,
    /// MiB a second across one member's splices (default 32).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_mib_per_second: Option<u32>,
}

impl MeshHubLimits {
    fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// The mesh ingress limits (C25 Rev 2.5). An unset or zero value keeps the
/// daemon's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MeshLimits {
    /// Inbound sessions in all (default 64).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub sessions: Option<u32>,
    /// Inbound sessions per member (default 4).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member_sessions: Option<u32>,
    /// New sessions per minute from one source address, and then from one
    /// member (default 20).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub new_sessions_per_minute: Option<u32>,
}

impl MeshLimits {
    fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// The daemon's capacity limits (C15 Rev 2.2.7). An unset or zero value keeps
/// the daemon's default.
#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DaemonLimits {
    /// Live runs per worker; a launch beyond this gets `CAPACITY`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_runs: Option<u32>,
    /// How long an operation window stays open, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub op_window_secs: Option<u64>,
    /// How long a finished operation's receipt is kept, in seconds.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub receipt_ttl_secs: Option<u64>,
}

impl DaemonLimits {
    fn is_unset(&self) -> bool {
        *self == Self::default()
    }
}

/// Which runs disclaim macOS process responsibility (C14 Rev 2.2.6).
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum MacosResponsibility {
    /// None: every run keeps the daemon's responsible process.
    Off,
    /// Only runs spawned on behalf of another machine (MESH-BRIDGE).
    #[default]
    Remote,
    /// Every run.
    All,
}

impl MacosResponsibility {
    fn is_default(&self) -> bool {
        *self == Self::default()
    }

    /// `off`, `remote` or `all`.
    pub fn parse(text: &str) -> Option<Self> {
        match text.trim() {
            "off" => Some(Self::Off),
            "remote" => Some(Self::Remote),
            "all" => Some(Self::All),
            _ => None,
        }
    }

    /// Whether a run spawned locally (`remote == false`) or for another
    /// machine disclaims responsibility.
    pub fn disclaims(self, remote: bool) -> bool {
        match self {
            Self::Off => false,
            Self::Remote => remote,
            Self::All => true,
        }
    }
}

impl Default for GlobalAgentSettings {
    fn default() -> Self {
        Self {
            agent_status_tracking: true,
            agent_tools: true,
            commands: indexmap::IndexMap::new(),
            launch_args: indexmap::IndexMap::new(),
            macos_responsibility: MacosResponsibility::default(),
            daemon_limits: DaemonLimits::default(),
            mesh_port: None,
            mesh_limits: MeshLimits::default(),
            hub_addresses: Vec::new(),
            mesh_hub_limits: MeshHubLimits::default(),
            hub_mirror: None,
            review_bots: Vec::new(),
        }
    }
}

/// Changes to apply in `save_global_agent_settings`; `None` keeps the stored value.
#[derive(Debug, Default)]
pub struct GlobalAgentSettingsUpdate {
    pub agent_status_tracking: Option<bool>,
    pub agent_tools: Option<bool>,
    /// Machine-level command per agent type; a blank string removes it.
    pub commands: indexmap::IndexMap<String, String>,
    /// Machine-level launch args string per agent type; a blank string removes it.
    pub launch_args: indexmap::IndexMap<String, String>,
    /// Agent types whose machine-level command and launch args are removed.
    pub remove_agents: Vec<String>,
}

fn check_agent_name(name: &str) -> Result<(), PuError> {
    if crate::types::is_valid_agent_name(name) {
        Ok(())
    } else {
        Err(PuError::InvalidArgument(format!(
            "invalid agent name {name:?}: use lowercase letters, digits, - and _"
        )))
    }
}

/// A blank string means "unset"; anything else is trimmed.
fn non_blank(text: &str) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| text.to_string())
}

pub fn load_global_agent_settings() -> Result<GlobalAgentSettings, PuError> {
    let path = paths::global_pu_dir()?.join("agent-settings.yaml");
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(serde_yaml_ng::from_str(&content)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(GlobalAgentSettings::default()),
        Err(e) => Err(e.into()),
    }
}

/// Update the given settings, keeping the stored value of any left as `None`.
pub fn save_global_agent_settings(
    update: GlobalAgentSettingsUpdate,
) -> Result<GlobalAgentSettings, PuError> {
    use fs4::FileExt;
    // Validate before touching the file so a bad value never replaces a good one.
    for agent in update
        .commands
        .keys()
        .chain(update.launch_args.keys())
        .chain(&update.remove_agents)
    {
        check_agent_name(agent)?;
    }
    let mut launch_args = Vec::with_capacity(update.launch_args.len());
    for (agent, text) in update.launch_args {
        let args = if text.trim().is_empty() {
            None
        } else {
            Some(crate::types::parse_launch_args(&text).map_err(PuError::InvalidArgument)?)
        };
        launch_args.push((agent, args));
    }
    let dir = paths::global_pu_dir()?;
    std::fs::create_dir_all(&dir)?;
    let path = dir.join("agent-settings.yaml");
    let lock = std::fs::File::create(path.with_extension("yaml.lock"))?;
    FileExt::lock(&lock)?;
    // A malformed file is an error, never silently replaced: it would erase every stored setting.
    let mut settings = load_global_agent_settings()?;
    if let Some(enabled) = update.agent_status_tracking {
        settings.agent_status_tracking = enabled;
    }
    if let Some(enabled) = update.agent_tools {
        settings.agent_tools = enabled;
    }
    for (agent, command) in update.commands {
        match non_blank(&command) {
            Some(command) => {
                settings.commands.insert(agent, command);
            }
            None => {
                settings.commands.shift_remove(&agent);
            }
        }
    }
    for (agent, args) in launch_args {
        match args {
            Some(args) => {
                settings.launch_args.insert(agent, LaunchArgs(args));
            }
            None => {
                settings.launch_args.shift_remove(&agent);
            }
        }
    }
    for agent in update.remove_agents {
        settings.commands.shift_remove(&agent);
        settings.launch_args.shift_remove(&agent);
    }
    let yaml = serde_yaml_ng::to_string(&settings)?;
    let tmp_path = path.with_extension("yaml.tmp");
    let mut tmp = std::fs::File::create(&tmp_path)?;
    std::io::Write::write_all(&mut tmp, yaml.as_bytes())?;
    tmp.sync_all()?;
    crate::fs_retry::rename(tmp_path, path)?;
    Ok(settings)
}

/// Add the known agents and the machine's own to a project config, then resolve each
/// agent's command: project, else machine, else the built-in default.
fn apply_global_agent_settings(config: &mut Config, settings: &GlobalAgentSettings) {
    for agent in crate::types::known_agents() {
        config
            .agents
            .entry(agent.id.to_string())
            .or_insert_with(|| AgentConfig::named(agent.id));
    }
    for name in settings.commands.keys().chain(settings.launch_args.keys()) {
        if !config.agents.contains_key(name) {
            config.agents.insert(name.clone(), AgentConfig::named(name));
        }
    }
    for (name, agent) in config.agents.iter_mut() {
        agent.machine_command = settings.commands.get(name).cloned();
        agent.machine_launch_args = settings.launch_args.get(name).map(|args| args.0.clone());
        agent.command = agent
            .project_command
            .clone()
            .unwrap_or_else(|| agent.inherited_command(name));
    }
}

/// The longest a project's `setup` command may take in a new worktree.
/// Clients wait longer than this for a launch that creates one.
pub const SETUP_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10 * 60);

/// This machine's own agent settings for a project, in
/// `.pu/config.local.yaml`. An agent named here replaces the one the shared
/// `config.yaml` defines, so a project can keep that file in git.
#[derive(Debug, Default, serde::Serialize, serde::Deserialize)]
struct LocalConfig {
    #[serde(default)]
    agents: indexmap::IndexMap<String, AgentConfig>,
}

fn read_yaml<T: serde::de::DeserializeOwned>(path: &Path) -> Result<Option<T>, PuError> {
    match std::fs::read_to_string(path) {
        Ok(content) => Ok(Some(serde_yaml_ng::from_str(&content)?)),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(PuError::Io(e)),
    }
}

/// Held across a read-modify-write of a project's settings, so overlapping
/// updates (the daemon serves each request on its own blocking thread) can't
/// lose or interleave writes.
pub(crate) fn lock_config(project_root: &Path) -> std::io::Result<std::fs::File> {
    private_fs::lock_file(&paths::config_path(project_root).with_extension("yaml.lock"))
}

/// Move the agents of a `config.yaml` that isn't shared yet into this
/// machine's `config.local.yaml`, once, so the file can go into git without
/// anyone's launch settings. Whether anything moved.
pub fn move_agents_to_local_config(project_root: &Path) -> Result<bool, PuError> {
    let (shared, local) = (
        paths::config_path(project_root),
        paths::local_config_path(project_root),
    );
    if local.exists() || !shared.exists() {
        return Ok(false);
    }
    let _lock = lock_config(project_root)?;
    if local.exists() {
        return Ok(false);
    }
    let content = std::fs::read_to_string(&shared)?;
    let agents = serde_yaml_ng::from_str::<LocalConfig>(&content)?;
    if agents.agents.is_empty() {
        return Ok(false);
    }
    // The copy first: stopped in between, both files say the same.
    private_fs::write_file(&local, serde_yaml_ng::to_string(&agents)?.as_bytes())?;
    let rest = without_agents(&content)
        .and_then(|rest| Ok(private_fs::write_file(&shared, rest.as_bytes())?));
    if rest.is_err() {
        // As it was, so the next opening tries again.
        let _ = std::fs::remove_file(&local);
    }
    rest.map(|()| true)
}

/// `content` less its top-level `agents`, with the rest as written, comments
/// included, where the section can be cut out as text.
fn without_agents(content: &str) -> Result<String, PuError> {
    let mut wanted: serde_yaml_ng::Mapping = serde_yaml_ng::from_str(content)?;
    wanted.shift_remove("agents");
    let mut inside = false;
    let kept: String = content
        .split_inclusive('\n')
        .filter(|line| {
            // A comment at the margin belongs to the file, not to an agent.
            if line.starts_with('#') {
                return true;
            }
            if line.starts_with("agents:") {
                inside = true;
            } else if line.starts_with(|c: char| !c.is_whitespace()) {
                inside = false;
            }
            !inside
        })
        .collect();
    match serde_yaml_ng::from_str::<serde_yaml_ng::Mapping>(&kept) {
        Ok(cut) if cut == wanted => Ok(kept),
        _ if wanted.is_empty() => Ok(String::from("{}\n")),
        _ => Ok(serde_yaml_ng::to_string(&wanted)?),
    }
}

/// The names in `env` that neither `known` nor an env file of the project's
/// checkout on this machine gives a value.
pub fn missing_env(
    config: &Config,
    project_root: &Path,
    known: impl Fn(&str) -> bool,
) -> Vec<String> {
    if config.env.is_empty() {
        return Vec::new();
    }
    let files: Vec<String> = config
        .env_files
        .iter()
        .filter_map(|file| private_fs::open_regular(&project_root.join(file)).ok())
        .filter_map(|file| std::io::read_to_string(file).ok())
        .collect();
    let in_files = |name: &str| {
        files.iter().flat_map(|file| file.lines()).any(|line| {
            let line = line.trim();
            let line = line.strip_prefix("export ").unwrap_or(line);
            line.split_once('=').is_some_and(|(key, value)| {
                key.trim() == name && !value.trim().trim_matches(['"', '\'']).is_empty()
            })
        })
    };
    config
        .env
        .iter()
        .filter(|name| !known(name) && !in_files(name))
        .cloned()
        .collect()
}

pub fn load_config(project_root: &Path) -> Config {
    load_config_result(project_root).unwrap_or_default()
}

/// The agents this machine knows outside any project: the built-in ones
/// with the machine's commands and settings applied.
pub fn machine_config() -> Result<Config, PuError> {
    let mut config = Config::default();
    apply_global_agent_settings(&mut config, &load_global_agent_settings()?);
    Ok(config)
}

pub fn load_config_strict(project_root: &Path) -> Result<Config, PuError> {
    load_config_result(project_root)
}

/// The agents `config.yaml` itself names.
fn shared_agents(project_root: &Path) -> Result<indexmap::IndexMap<String, AgentConfig>, PuError> {
    let shared: Option<LocalConfig> = read_yaml(&paths::config_path(project_root))?;
    Ok(shared.unwrap_or_default().agents)
}

fn load_config_result(project_root: &Path) -> Result<Config, PuError> {
    let shared: Option<Config> = read_yaml(&paths::config_path(project_root))?;
    let local: Option<LocalConfig> = read_yaml(&paths::local_config_path(project_root))?;
    let mut config = shared.unwrap_or_default();
    // Only those the file names: the built-in ones it leaves out aren't the
    // project's, and take this machine's command.
    config.agents = shared_agents(project_root)?;
    config.agents.extend(local.unwrap_or_default().agents);
    for agent in config.agents.values_mut() {
        agent.project_command = non_blank(&std::mem::take(&mut agent.command));
    }
    // Fill in any agents missing from both files with code defaults
    for (name, agent) in crate::types::default_agents() {
        config.agents.entry(name).or_insert(agent);
    }
    apply_global_agent_settings(&mut config, &load_global_agent_settings()?);
    Ok(config)
}

pub fn resolve_agent<'a>(config: &'a Config, name: &str) -> Option<&'a AgentConfig> {
    config.agents.get(name)
}

/// Changes to one agent in a project config.
#[derive(Debug, Default)]
pub struct AgentConfigUpdate {
    /// `None` keeps the stored command; a blank string clears it.
    pub command: Option<String>,
    /// The launch args to store; `None` clears them.
    pub launch_args: Option<Vec<String>>,
    /// Drop the agent's entry from the project config.
    pub remove: bool,
}

/// Update one agent's command and launch args in this machine's settings for
/// the project (`config.local.yaml`), starting from the shared definition when
/// it has one. Returns the updated (merged) config.
pub fn update_agent_config(
    project_root: &Path,
    agent_name: &str,
    update: AgentConfigUpdate,
) -> Result<Config, PuError> {
    check_agent_name(agent_name)?;
    let lock = lock_config(project_root)?;
    let path = paths::local_config_path(project_root);
    // Neither file is merged with code defaults here.
    let mut shared = shared_agents(project_root)?;
    let mut local: LocalConfig = read_yaml(&path)?.unwrap_or_default();

    if update.remove {
        local.agents.shift_remove(agent_name);
        if shared.contains_key(agent_name) {
            return Err(PuError::InvalidArgument(format!(
                "{agent_name} is set in this project's .pu/config.yaml, which may be shared: remove it there"
            )));
        }
    } else {
        // Only what the user sets is written: an unset command stays inherited.
        let agent = local
            .agents
            .entry(agent_name.to_string())
            .or_insert_with(|| {
                shared
                    .shift_remove(agent_name)
                    .unwrap_or_else(|| AgentConfig::named(agent_name))
            });
        if let Some(command) = update.command {
            agent.command = non_blank(&command).unwrap_or_default();
        }
        agent.launch_args = update.launch_args;
    }
    private_fs::write_file(&path, serde_yaml_ng::to_string(&local)?.as_bytes())?;
    drop(lock);

    // Return fully merged config (with code defaults filled in)
    load_config_strict(project_root)
}

pub fn write_default_config(project_root: &Path) -> Result<(), PuError> {
    let path = paths::config_path(project_root);
    // Only write user-level settings. Agent defaults come from code.
    // Commented-out agents section documents available flags per agent type.
    let yaml = r#"defaultAgent: claude
envFiles:
  - .env
  - .env.local

# Runs in every new worktree before anything starts there:
# setup: bun install
#
# Variables this project needs. Each machine sets its own values, in the env
# files above:
# env:
#   - DATABASE_URL
#
# Your own agent settings for this project (command, launchArgs) belong in
# .pu/config.local.yaml, which stays on this machine:
#   agents:
#     claude:
#       name: claude
#       command: claude
#       launchArgs: "--model opus"
# For every project on this machine, use ~/.pu/agent-settings.yaml:
#   launchArgs:
#     claude: "--dangerously-skip-permissions"
"#;
    use std::io::Write;
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(path)
    {
        Ok(mut file) => file.write_all(yaml.as_bytes())?,
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::TempDir;

    struct TestHome(TempDir);
    impl TestHome {
        fn new() -> Self {
            let home = TempDir::new().unwrap();
            paths::set_home_override(Some(home.path().into()));
            Self(home)
        }
    }
    impl Drop for TestHome {
        fn drop(&mut self) {
            paths::set_home_override(None);
        }
    }

    #[test]
    fn status_tracking_defaults_on_and_updates() {
        let _home = TestHome::new();
        assert!(load_global_agent_settings().unwrap().agent_status_tracking);
        let settings = save_global_agent_settings(GlobalAgentSettingsUpdate {
            agent_status_tracking: Some(false),
            ..Default::default()
        })
        .unwrap();
        assert!(!settings.agent_status_tracking);
        assert!(!load_global_agent_settings().unwrap().agent_status_tracking);
    }

    #[test]
    fn agent_tools_default_on_and_update_alone() {
        let _home = TestHome::new();
        assert!(load_global_agent_settings().unwrap().agent_tools);
        save_global_agent_settings(GlobalAgentSettingsUpdate {
            agent_tools: Some(false),
            ..Default::default()
        })
        .unwrap();
        let settings = load_global_agent_settings().unwrap();
        assert!(!settings.agent_tools);
        assert!(settings.agent_status_tracking);
    }

    #[test]
    fn given_legacy_codex_yolo_key_should_load_and_drop_it_on_save() {
        // given — a settings file written before Codex YOLO was removed
        let home = TestHome::new();
        let path = home.0.path().join(".pu/agent-settings.yaml");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(
            &path,
            "codexYolo: true\nagentStatusTracking: false\nlaunchArgs:\n  codex: --search\n",
        )
        .unwrap();
        // when
        let settings = load_global_agent_settings().unwrap();
        // then — the stale key is ignored and the other settings survive
        assert!(!settings.agent_status_tracking);
        assert_eq!(settings.launch_args["codex"].0, ["--search"]);
        let project = TempDir::new().unwrap();
        let config = load_config_strict(project.path()).unwrap();
        assert_eq!(resolved(&config, "codex"), ["--search"]);
        // when — any save rewrites the file without it
        save_global_agent_settings(GlobalAgentSettingsUpdate::default()).unwrap();
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(!content.contains("codexYolo"), "{content}");
        assert!(content.contains("agentStatusTracking: false"), "{content}");
    }

    #[test]
    fn malformed_global_settings_fail_strict_config_resolution() {
        let home = TestHome::new();
        std::fs::create_dir_all(home.0.path().join(".pu")).unwrap();
        std::fs::write(
            home.0.path().join(".pu/agent-settings.yaml"),
            "agentStatusTracking: [broken",
        )
        .unwrap();
        let project = TempDir::new().unwrap();
        assert!(load_config_strict(project.path()).is_err());
    }

    #[test]
    fn failed_global_save_retains_confirmed_setting() {
        let home = TestHome::new();
        let tracking = |enabled: bool| GlobalAgentSettingsUpdate {
            agent_status_tracking: Some(enabled),
            ..Default::default()
        };
        save_global_agent_settings(tracking(false)).unwrap();
        std::fs::create_dir(home.0.path().join(".pu/agent-settings.yaml.tmp")).unwrap();
        assert!(save_global_agent_settings(tracking(true)).is_err());
        assert!(!load_global_agent_settings().unwrap().agent_status_tracking);
    }

    #[test]
    fn given_malformed_machine_settings_should_refuse_save_and_keep_file() {
        for content in [
            "agentStatusTracking: true\nlaunchArgs: [broken",
            "agentStatusTracking: true\nlaunchArgs:\n  claude: \"--append-system-prompt 'oops\"\n",
        ] {
            // given
            let home = TestHome::new();
            let path = home.0.path().join(".pu/agent-settings.yaml");
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(&path, content).unwrap();
            // when
            let result = save_global_agent_settings(GlobalAgentSettingsUpdate {
                launch_args: [("codex".to_string(), "--search".to_string())]
                    .into_iter()
                    .collect(),
                ..Default::default()
            });
            // then
            assert!(result.is_err(), "save should fail for {content:?}");
            assert_eq!(std::fs::read_to_string(&path).unwrap(), content);
        }
    }

    #[test]
    fn given_config_yaml_should_parse_correctly() {
        let yaml = r#"
defaultAgent: codex
agents:
  codex:
    name: codex
    command: "codex --yolo"
    promptFlag: "--prompt"
    interactive: true
envFiles: [".env"]
"#;
        let config: crate::types::Config = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(config.default_agent, "codex");
        assert!(config.agents.contains_key("codex"));
        let codex = &config.agents["codex"];
        assert_eq!(codex.prompt_flag.as_deref(), Some("--prompt"));
        assert_eq!(config.env_files, vec![".env"]);
    }

    #[test]
    fn given_missing_config_file_should_return_defaults() {
        let tmp = TempDir::new().unwrap();
        let config = load_config(tmp.path());
        assert_eq!(config.default_agent, "claude");
        assert!(config.agents.contains_key("claude"));
    }

    #[test]
    fn given_existing_config_file_should_load_it() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = "defaultAgent: codex\nagents:\n  codex:\n    name: codex\n    command: codex\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = load_config(root);
        assert_eq!(config.default_agent, "codex");
    }

    #[test]
    fn given_config_should_resolve_agent_by_name() {
        let config = crate::types::Config::default();
        let agent = resolve_agent(&config, "claude");
        assert!(agent.is_some());
        assert_eq!(agent.unwrap().command, "claude");
    }

    #[test]
    fn given_config_should_resolve_default_agent_when_none() {
        let config = crate::types::Config::default();
        let agent = resolve_agent(&config, &config.default_agent);
        assert!(agent.is_some());
    }

    #[test]
    fn given_config_should_return_none_for_unknown_agent() {
        let config = crate::types::Config::default();
        assert!(resolve_agent(&config, "nonexistent").is_none());
    }

    #[test]
    fn given_write_default_config_should_create_minimal_yaml() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();

        write_default_config(root).unwrap();

        let path = crate::paths::config_path(root);
        assert!(path.exists());
        let content = std::fs::read_to_string(&path).unwrap();
        assert!(content.contains("defaultAgent: claude"));
        assert!(content.contains(".env"));
        // agents section is only in comments — no uncommented "agents:" key
        // (parser fills defaults but that's from code, not from the file)
        assert!(
            !content
                .lines()
                .any(|l| !l.starts_with('#') && l.contains("agents:"))
        );
        // Comments should document key flags for discoverability
        assert!(content.contains("--dangerously-skip-permissions"));
        assert!(content.contains("agent-settings.yaml"));
        assert!(content.contains("config.local.yaml"));
        assert!(content.contains("--model"));
        assert!(!content.contains("# Default: ["));
    }

    #[test]
    fn given_config_with_one_agent_should_merge_code_defaults() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        // Config file only defines codex — claude, opencode, terminal should be filled from defaults
        let yaml = "defaultAgent: codex\nagents:\n  codex:\n    name: codex\n    command: \"codex --yolo\"\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = load_config(root);
        assert_eq!(config.default_agent, "codex");
        // codex should keep file value
        assert_eq!(config.agents["codex"].command, "codex --yolo");
        // claude, opencode, terminal should come from code defaults
        assert!(config.agents.contains_key("claude"));
        assert_eq!(config.agents["claude"].command, "claude");
        assert!(config.agents.contains_key("opencode"));
        assert_eq!(config.agents["opencode"].command, "opencode");
        assert!(config.agents.contains_key("terminal"));
        assert_eq!(config.agents["terminal"].command, "shell");
    }

    #[test]
    fn given_config_without_agents_key_should_get_all_defaults() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = "defaultAgent: claude\nenvFiles:\n- .env\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = load_config(root);
        assert!(config.agents.contains_key("claude"));
        assert!(config.agents.contains_key("codex"));
        assert!(config.agents.contains_key("opencode"));
        assert!(config.agents.contains_key("terminal"));
    }

    #[test]
    fn given_malformed_yaml_should_error_in_strict_mode() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        std::fs::write(crate::paths::config_path(root), "{{invalid yaml").unwrap();

        let result = load_config_strict(root);
        assert!(result.is_err());
    }

    #[test]
    fn given_missing_config_strict_should_return_defaults() {
        let tmp = TempDir::new().unwrap();
        let config = load_config_strict(tmp.path()).unwrap();
        assert_eq!(config.default_agent, "claude");
    }

    #[test]
    fn given_config_with_launch_args_should_load_them() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = r#"
defaultAgent: claude
agents:
  claude:
    name: claude
    command: claude
    launchArgs:
      - "--verbose"
"#;
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = load_config(root);
        let claude = &config.agents["claude"];
        assert_eq!(claude.launch_args, Some(vec!["--verbose".to_string()]));
    }

    #[test]
    fn given_config_with_empty_launch_args_should_launch_bare() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = r#"
defaultAgent: claude
agents:
  claude:
    name: claude
    command: claude
    launchArgs: []
"#;
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = load_config(root);
        let claude = &config.agents["claude"];
        assert_eq!(claude.launch_args, Some(vec![]));
        // resolved_launch_args should return empty when explicitly set
        let args = crate::types::resolved_launch_args("claude", claude.launch_args.as_deref());
        assert!(args.is_empty());
    }

    #[test]
    fn given_config_without_launch_args_should_launch_bare() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml =
            "defaultAgent: claude\nagents:\n  claude:\n    name: claude\n    command: claude\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = load_config(root);
        let claude = &config.agents["claude"];
        assert!(claude.launch_args.is_none());
        // then — no permission flags are added by default
        let args = crate::types::resolved_launch_args("claude", claude.configured_launch_args());
        assert!(args.is_empty());
    }

    fn write_machine_settings(home: &TestHome, yaml: &str) {
        std::fs::create_dir_all(home.0.path().join(".pu")).unwrap();
        std::fs::write(home.0.path().join(".pu/agent-settings.yaml"), yaml).unwrap();
    }

    fn resolved(config: &Config, agent: &str) -> Vec<String> {
        crate::types::resolved_launch_args(agent, config.agents[agent].configured_launch_args())
    }

    #[test]
    fn given_machine_launch_args_should_apply_to_projects_without_their_own() {
        // given
        let home = TestHome::new();
        write_machine_settings(
            &home,
            "launchArgs:\n  claude: --dangerously-skip-permissions --model opus\n",
        );
        let project = TempDir::new().unwrap();
        // when
        let config = load_config_strict(project.path()).unwrap();
        // then
        assert_eq!(
            resolved(&config, "claude"),
            ["--dangerously-skip-permissions", "--model", "opus"]
        );
        assert!(config.agents["claude"].launch_args.is_none());
        assert!(resolved(&config, "codex").is_empty());
    }

    #[test]
    fn given_project_launch_args_should_override_machine_launch_args() {
        // given
        let home = TestHome::new();
        write_machine_settings(
            &home,
            "launchArgs:\n  claude: --dangerously-skip-permissions\n",
        );
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(project.path())).unwrap();
        std::fs::write(
            paths::config_path(project.path()),
            "agents:\n  claude:\n    name: claude\n    command: claude\n    launchArgs: \"\"\n  opencode:\n    name: opencode\n    command: opencode\n    launchArgs: --model x/y\n",
        )
        .unwrap();
        // when
        let config = load_config_strict(project.path()).unwrap();
        // then — an explicit empty project value wins over the machine default
        assert!(resolved(&config, "claude").is_empty());
        assert_eq!(resolved(&config, "opencode"), ["--model", "x/y"]);
    }

    #[test]
    fn given_machine_command_should_apply_where_the_project_leaves_it_unset() {
        // given
        let home = TestHome::new();
        write_machine_settings(
            &home,
            "commands:\n  claude: scripts/agent-launch.sh claude\n  codex: scripts/agent-launch.sh codex\n",
        );
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(project.path())).unwrap();
        std::fs::write(
            paths::config_path(project.path()),
            "agents:\n  claude:\n    name: claude\n    launchArgs: --model opus\n  codex:\n    name: codex\n    command: codex\n",
        )
        .unwrap();
        // when
        let config = load_config_strict(project.path()).unwrap();
        // then — the project's command wins, a missing one inherits
        let claude = &config.agents["claude"];
        assert_eq!(claude.command, "scripts/agent-launch.sh claude");
        assert_eq!(claude.project_command, None);
        let codex = &config.agents["codex"];
        assert_eq!(codex.command, "codex");
        assert_eq!(codex.project_command.as_deref(), Some("codex"));
        assert_eq!(
            codex.inherited_command("codex"),
            "scripts/agent-launch.sh codex"
        );
        assert_eq!(config.agents["opencode"].command, "opencode");
    }

    #[test]
    fn given_added_machine_agent_should_load_in_every_project() {
        // given
        let _home = TestHome::new();
        save_global_agent_settings(GlobalAgentSettingsUpdate {
            commands: [("aider".to_string(), "aider".to_string())]
                .into_iter()
                .collect(),
            launch_args: [("aider".to_string(), "--yes".to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        })
        .unwrap();
        let project = TempDir::new().unwrap();
        // when
        let config = load_config_strict(project.path()).unwrap();
        // then
        assert_eq!(config.agents["aider"].command, "aider");
        assert_eq!(resolved(&config, "aider"), ["--yes"]);
        // when — the agent is removed
        save_global_agent_settings(GlobalAgentSettingsUpdate {
            remove_agents: vec!["aider".into()],
            ..Default::default()
        })
        .unwrap();
        // then
        let config = load_config_strict(project.path()).unwrap();
        assert!(!config.agents.contains_key("aider"));
    }

    #[test]
    fn given_invalid_agent_name_should_refuse_machine_save() {
        let _home = TestHome::new();
        let result = save_global_agent_settings(GlobalAgentSettingsUpdate {
            commands: [("My Agent".to_string(), "x".to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        });
        assert_eq!(result.unwrap_err().code(), "INVALID_ARGUMENT");
    }

    #[test]
    fn given_update_agent_config_command_should_set_clear_and_remove() {
        // given
        let _home = TestHome::new();
        let project = TempDir::new().unwrap();
        let root = project.path();
        std::fs::create_dir_all(paths::pu_dir(root)).unwrap();
        let update = |command: Option<&str>, remove: bool| AgentConfigUpdate {
            command: command.map(str::to_string),
            launch_args: Some(vec!["--yes".into()]),
            remove,
        };
        // when — only args are set, the command stays inherited
        update_agent_config(root, "claude", update(None, false)).unwrap();
        let written = std::fs::read_to_string(paths::local_config_path(root)).unwrap();
        assert!(!written.contains("command:"), "{written}");
        // when — a command is set
        let config = update_agent_config(root, "aider", update(Some(" aider "), false)).unwrap();
        assert_eq!(config.agents["aider"].command, "aider");
        assert_eq!(
            config.agents["aider"].project_command.as_deref(),
            Some("aider")
        );
        // when — the command is cleared
        let config = update_agent_config(root, "aider", update(Some(""), false)).unwrap();
        assert_eq!(config.agents["aider"].project_command, None);
        assert_eq!(config.agents["aider"].command, "aider");
        // when — the agent is removed
        let config = update_agent_config(root, "aider", update(None, true)).unwrap();
        assert!(!config.agents.contains_key("aider"));
        assert_eq!(resolved(&config, "claude"), ["--yes"]);
    }

    #[test]
    fn given_malformed_machine_launch_args_should_fail_config_resolution() {
        let home = TestHome::new();
        write_machine_settings(
            &home,
            "launchArgs:\n  claude: \"--append-system-prompt 'oops\"\n",
        );
        let project = TempDir::new().unwrap();
        let err = load_config_strict(project.path()).unwrap_err();
        assert!(err.to_string().contains("invalid launch args"), "{err}");
        // and the non-strict loader falls back to the bare defaults
        assert!(resolved(&load_config(project.path()), "claude").is_empty());
    }

    #[test]
    fn given_machine_launch_args_update_should_set_and_remove_per_agent() {
        // given
        let _home = TestHome::new();
        let update = |agent: &str, text: &str| GlobalAgentSettingsUpdate {
            launch_args: [(agent.to_string(), text.to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        // when
        save_global_agent_settings(update("claude", "--model 'claude opus'")).unwrap();
        save_global_agent_settings(update("codex", "--search")).unwrap();
        let settings = save_global_agent_settings(update("codex", "  ")).unwrap();
        // then
        assert_eq!(settings.launch_args["claude"].0, ["--model", "claude opus"]);
        assert!(!settings.launch_args.contains_key("codex"));
        assert_eq!(
            load_global_agent_settings().unwrap().launch_args["claude"].0,
            ["--model", "claude opus"]
        );
    }

    #[test]
    fn given_invalid_machine_launch_args_update_should_keep_stored_value() {
        let _home = TestHome::new();
        let update = |agent: &str, text: &str| GlobalAgentSettingsUpdate {
            launch_args: [(agent.to_string(), text.to_string())]
                .into_iter()
                .collect(),
            ..Default::default()
        };
        save_global_agent_settings(update("claude", "--verbose")).unwrap();
        let bad_quote = save_global_agent_settings(update("claude", "--x 'oops")).unwrap_err();
        let bad_name = save_global_agent_settings(update("No Pe", "--verbose")).unwrap_err();
        assert_eq!(bad_quote.code(), "INVALID_ARGUMENT");
        assert_eq!(bad_name.code(), "INVALID_ARGUMENT");
        assert_eq!(
            load_global_agent_settings().unwrap().launch_args["claude"].0,
            ["--verbose"]
        );
    }

    fn args(launch_args: Option<Vec<String>>) -> AgentConfigUpdate {
        AgentConfigUpdate {
            launch_args,
            ..Default::default()
        }
    }

    #[test]
    fn given_update_agent_config_should_write_launch_args() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml =
            "defaultAgent: claude\nagents:\n  claude:\n    name: claude\n    command: claude\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = update_agent_config(
            root,
            "claude",
            args(Some(vec![
                "--verbose".to_string(),
                "--model".to_string(),
                "opus".to_string(),
            ])),
        )
        .unwrap();

        let claude = &config.agents["claude"];
        assert_eq!(
            claude.launch_args,
            Some(vec![
                "--verbose".to_string(),
                "--model".to_string(),
                "opus".to_string()
            ])
        );

        // Known agents are offered but never written down.
        assert_eq!(config.agents["cursor"].command, "cursor-agent");
        let written = std::fs::read_to_string(crate::paths::config_path(root)).unwrap();
        assert!(!written.contains("cursor"), "{written}");

        // Re-read from disk to verify persistence
        let reloaded = load_config(root);
        assert_eq!(
            reloaded.agents["claude"].launch_args,
            Some(vec![
                "--verbose".to_string(),
                "--model".to_string(),
                "opus".to_string()
            ])
        );
    }

    #[test]
    fn given_a_launch_args_update_should_keep_the_agent_model() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = "defaultAgent: claude\nagents:\n  opencode:\n    name: opencode\n    command: opencode\n    model: zai-coding-plan/glm-5.4\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        // when — Settings saves the agent's launch args
        update_agent_config(root, "opencode", args(Some(vec!["--verbose".to_string()]))).unwrap();

        // then
        let written = std::fs::read_to_string(crate::paths::config_path(root)).unwrap();
        assert!(
            written.contains("model: zai-coding-plan/glm-5.4"),
            "{written}"
        );
        let reloaded = load_config(root);
        assert_eq!(
            reloaded.agents["opencode"].model.as_deref(),
            Some("zai-coding-plan/glm-5.4")
        );
        assert_eq!(
            reloaded.agents["opencode"].launch_args,
            Some(vec!["--verbose".to_string()])
        );
    }

    #[test]
    fn given_update_agent_config_should_write_launch_args_as_string() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();

        update_agent_config(
            root,
            "claude",
            args(Some(vec![
                "--append-system-prompt".into(),
                "be terse".into(),
            ])),
        )
        .unwrap();

        let written = std::fs::read_to_string(crate::paths::local_config_path(root)).unwrap();
        assert!(
            written.contains("launchArgs: --append-system-prompt 'be terse'"),
            "{written}"
        );
    }

    fn project(shared: &str) -> TempDir {
        let project = TempDir::new().unwrap();
        std::fs::create_dir_all(paths::pu_dir(project.path())).unwrap();
        std::fs::write(paths::config_path(project.path()), shared).unwrap();
        project
    }

    /// MESH-RUN.7: the shared file is the project's, so nobody's launch
    /// settings are written to it.
    #[test]
    fn given_a_shared_agent_a_personal_change_should_leave_the_shared_file_alone() {
        let _home = TestHome::new();
        let shared = "defaultAgent: claude\nagents:\n  claude:\n    name: claude\n    command: claude-wrapper\n    mode: terminal\n";
        let project = project(shared);
        let root = project.path();

        let config = update_agent_config(root, "claude", args(Some(vec!["--yes".into()]))).unwrap();

        assert_eq!(resolved(&config, "claude"), ["--yes"]);
        assert_eq!(config.agents["claude"].command, "claude-wrapper");
        assert_eq!(
            config.agents["claude"].mode,
            Some(crate::types::AgentMode::Terminal)
        );
        assert_eq!(
            std::fs::read_to_string(paths::config_path(root)).unwrap(),
            shared
        );
    }

    #[test]
    fn given_an_unshared_config_should_move_its_agents_once_and_keep_the_rest_as_written() {
        let _home = TestHome::new();
        let project = project(
            "# Ours\ndefaultAgent: codex\nagents:\n  claude:\n    name: claude\n    launchArgs:\n    - --yes\n# env files\nenvFiles:\n- .env\nsetup: make deps\n",
        );
        let root = project.path();
        let before = load_config_strict(root).unwrap();

        assert!(move_agents_to_local_config(root).unwrap());

        let shared = std::fs::read_to_string(paths::config_path(root)).unwrap();
        assert!(
            shared.starts_with("# Ours\ndefaultAgent: codex\n"),
            "{shared}"
        );
        assert!(
            shared.ends_with("# env files\nenvFiles:\n- .env\nsetup: make deps\n"),
            "{shared}"
        );
        assert!(!shared.contains("--yes"), "{shared}");
        let after = load_config_strict(root).unwrap();
        assert_eq!(resolved(&after, "claude"), ["--yes"]);
        assert_eq!(after.default_agent, before.default_agent);
        assert_eq!(after.setup.as_deref(), Some("make deps"));
        // Agents the project never named still take this machine's command.
        assert_eq!(after.agents["codex"].project_command, None);
        // Agents shared on purpose afterwards stay shared, and removing one
        // here says so rather than doing nothing.
        std::fs::write(
            paths::config_path(root),
            "agents:\n  aider:\n    name: aider\n",
        )
        .unwrap();
        assert!(!move_agents_to_local_config(root).unwrap());
        let remove = AgentConfigUpdate {
            command: None,
            launch_args: None,
            remove: true,
        };
        let refused = update_agent_config(root, "aider", remove).unwrap_err();
        assert!(refused.to_string().contains("config.yaml"), "{refused}");
    }

    #[test]
    fn given_needed_variables_should_name_the_ones_with_no_value_here() {
        let _home = TestHome::new();
        let project = project("env: [IN_FILE, EXPORTED, IN_LOGIN, EMPTY, ABSENT]\n");
        std::fs::write(
            project.path().join(".env"),
            "IN_FILE=1\nexport EXPORTED=2\nEMPTY=\"\"\n#ABSENT=3\n",
        )
        .unwrap();
        let config = load_config_strict(project.path()).unwrap();

        let missing = missing_env(&config, project.path(), |name| name == "IN_LOGIN");

        assert_eq!(missing, ["EMPTY", "ABSENT"]);
    }

    #[cfg(unix)]
    #[test]
    fn given_links_at_the_lock_and_temporary_names_should_save_and_leave_their_targets() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().join("project");
        let pu = paths::pu_dir(&root);
        std::fs::create_dir_all(&pu).unwrap();
        let target = tmp.path().join("target");
        std::fs::write(&target, "kept").unwrap();
        let link = |name: &str| std::os::unix::fs::symlink(&target, pu.join(name)).unwrap();
        for name in [
            "config.yaml.lock",
            "config.yaml.tmp",
            "config.local.yaml.tmp",
        ] {
            link(name);
        }
        let shared = "envFiles: []\nagents:\n  mine:\n    name: mine\n    command: mine\n";
        std::fs::write(paths::config_path(&root), shared).unwrap();

        assert!(move_agents_to_local_config(&root).unwrap());
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
        let local = std::fs::read_to_string(paths::local_config_path(&root)).unwrap();
        assert!(local.contains("command: mine"), "{local}");
        let shared = std::fs::read_to_string(paths::config_path(&root)).unwrap();
        assert!(!shared.contains("mine"), "{shared}");

        std::fs::remove_file(pu.join("config.yaml.lock")).unwrap();
        link("config.yaml.lock");
        let update = AgentConfigUpdate {
            command: Some("other".into()),
            launch_args: None,
            remove: false,
        };
        let saved = update_agent_config(&root, "mine", update).unwrap();
        assert_eq!(saved.agents["mine"].command, "other");
        assert_eq!(std::fs::read_to_string(&target).unwrap(), "kept");
    }

    #[test]
    fn given_update_agent_config_with_none_should_reset_to_defaults() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = "defaultAgent: claude\nagents:\n  claude:\n    name: claude\n    command: claude\n    launchArgs:\n      - '--verbose'\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config = update_agent_config(root, "claude", args(None)).unwrap();
        let claude = &config.agents["claude"];
        assert!(claude.launch_args.is_none());
    }

    #[test]
    fn given_update_agent_config_should_preserve_other_agents() {
        let _home = TestHome::new();
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();
        let yaml = "defaultAgent: claude\nagents:\n  claude:\n    name: claude\n    command: claude\n  codex:\n    name: codex\n    command: codex\n    launchArgs:\n      - '--search'\n";
        std::fs::write(crate::paths::config_path(root), yaml).unwrap();

        let config =
            update_agent_config(root, "claude", args(Some(vec!["--verbose".to_string()]))).unwrap();

        // Claude should have new args
        assert_eq!(
            config.agents["claude"].launch_args,
            Some(vec!["--verbose".to_string()])
        );
        // Codex should be preserved
        assert_eq!(
            config.agents["codex"].launch_args,
            Some(vec!["--search".to_string()])
        );
    }

    #[test]
    fn given_update_agent_config_with_invalid_agent_name_should_error() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();

        let result =
            update_agent_config(root, "Not An Agent", args(Some(vec!["--verbose".into()])));
        assert!(result.is_err());
        let err = result.unwrap_err();
        assert_eq!(err.code(), "INVALID_ARGUMENT");
    }

    #[test]
    fn given_update_agent_config_with_no_config_file_should_create_one() {
        let tmp = TempDir::new().unwrap();
        let root = tmp.path();
        std::fs::create_dir_all(crate::paths::pu_dir(root)).unwrap();

        let config = update_agent_config(
            root,
            "claude",
            args(Some(vec![
                "--permission-mode".to_string(),
                "plan".to_string(),
            ])),
        )
        .unwrap();

        assert!(crate::paths::local_config_path(root).exists());
        assert!(!crate::paths::config_path(root).exists());
        assert_eq!(
            config.agents["claude"].launch_args,
            Some(vec!["--permission-mode".to_string(), "plan".to_string()])
        );
    }

    #[test]
    fn given_concurrent_update_agent_config_calls_should_leave_parseable_config() {
        // Overlapping read-modify-write calls (the settings UI fires one per change)
        // used to interleave truncating writes, leaving a stale tail such as a
        // second `envFiles:` key that made every later config load fail.
        let tmp = TempDir::new().unwrap();
        let root = tmp.path().to_path_buf();
        std::fs::create_dir_all(crate::paths::pu_dir(&root)).unwrap();

        let handles: Vec<_> = (0..16)
            .map(|i| {
                let root = root.clone();
                std::thread::spawn(move || {
                    let agent = ["claude", "codex", "opencode", "terminal"][i % 4];
                    let flags: Vec<String> = (0..=i).map(|n| format!("--flag-{n}")).collect();
                    for _ in 0..20 {
                        update_agent_config(&root, agent, args(Some(flags.clone()))).unwrap();
                        update_agent_config(&root, agent, args(None)).unwrap();
                    }
                })
            })
            .collect();
        for h in handles {
            h.join().unwrap();
        }

        load_config_strict(&root).unwrap();
    }
}
