use indexmap::IndexMap;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct AgentConfig {
    pub name: String,
    /// The executable plus any words before the launch args. After config
    /// resolution this is the effective command: project, else machine, else the
    /// built-in default. Empty in a config file means "not set here".
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub command: String,
    #[serde(default)]
    pub prompt_flag: Option<String>,
    #[serde(default = "crate::serde_defaults::default_true")]
    pub interactive: bool,
    /// Extra args appended after `command`. Written as one shell-style string;
    /// the older list form is still accepted.
    #[serde(default, with = "launch_args_serde")]
    #[cfg_attr(feature = "ts", ts(type = "string | null"))]
    pub launch_args: Option<Vec<String>>,
    /// Whether this agent opens as a chat or a terminal when a spawn does not say.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub mode: Option<super::AgentMode>,
    /// The protocol to drive this agent with in chat mode. Built-in agents
    /// have one already; set it for an agent you added, e.g. `acp` with a
    /// command that starts the agent's ACP server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub driver: Option<crate::conversation::DriverKind>,
    /// The model a chat agent starts on, as the agent itself names it (OpenCode
    /// uses `provider/model`, Claude `opus`). A model named in the agent's
    /// command or launch args wins (launch args over the command). Unset, the
    /// agent's own default applies; a terminal agent gets no flag for it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub model: Option<String>,
    /// Machine-level launch args from `~/.pu/agent-settings.yaml`, used only when
    /// the project leaves `launch_args` unset. Filled in at config resolution.
    #[serde(skip)]
    pub machine_launch_args: Option<Vec<String>>,
    /// The command `.pu/config.yaml` sets for this agent, if any. Filled in at
    /// config resolution.
    #[serde(skip)]
    pub project_command: Option<String>,
    /// Machine-level command from `~/.pu/agent-settings.yaml`. Filled in at
    /// config resolution.
    #[serde(skip)]
    pub machine_command: Option<String>,
}

impl AgentConfig {
    /// An agent with nothing set: it launches `name` with no args.
    pub fn named(name: &str) -> Self {
        Self {
            name: name.to_string(),
            command: String::new(),
            prompt_flag: None,
            interactive: true,
            launch_args: None,
            mode: None,
            driver: None,
            model: None,
            machine_launch_args: None,
            project_command: None,
            machine_command: None,
        }
    }

    /// The command used when the project leaves it unset: machine, else the
    /// built-in default, else the agent's name.
    pub fn inherited_command(&self, agent_type: &str) -> String {
        self.machine_command
            .clone()
            .unwrap_or_else(|| default_command(agent_type))
    }

    /// The launch args in effect before resolution: project, else machine,
    /// else none.
    pub fn configured_launch_args(&self) -> Option<&[String]> {
        self.launch_args
            .as_deref()
            .or(self.machine_launch_args.as_deref())
    }

    /// The model a chat agent starts on, or `None` for the agent's own
    /// default. A blank value is unset.
    pub fn chat_model(&self) -> Option<&str> {
        self.model
            .as_deref()
            .map(str::trim)
            .filter(|model| !model.is_empty())
    }

    /// Whether no config file says anything about this agent: it is offered
    /// only because PurePoint knows it.
    pub fn is_unset(&self) -> bool {
        self.project_command.is_none()
            && self.machine_command.is_none()
            && self.launch_args.is_none()
            && self.machine_launch_args.is_none()
            && self.mode.is_none()
            && self.driver.is_none()
            && self.model.is_none()
    }

    /// Drop every configured launch arg so the agent launches its bare command.
    pub fn clear_launch_args(&mut self) {
        self.launch_args = Some(Vec::new());
        self.machine_launch_args = None;
    }
}

/// Split a free-form launch args string into argv, shell-style (quotes respected).
pub fn parse_launch_args(text: &str) -> Result<Vec<String>, String> {
    shell_words::split(text).map_err(|e| format!("invalid launch args {text:?}: {e}"))
}

/// Canonical string form of launch args; `parse_launch_args` inverts it.
pub fn format_launch_args(args: &[String]) -> String {
    shell_words::join(args)
}

/// Launch args that deserialize from a shell-style string or a list of
/// strings, and serialize as the string form.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(type = "string"))]
pub struct LaunchArgs(pub Vec<String>);

impl Serialize for LaunchArgs {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&format_launch_args(&self.0))
    }
}

impl<'de> Deserialize<'de> for LaunchArgs {
    fn deserialize<D: serde::Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        struct Visitor;
        impl<'de> serde::de::Visitor<'de> for Visitor {
            type Value = LaunchArgs;
            fn expecting(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
                f.write_str("a launch args string or a list of strings")
            }
            fn visit_str<E: serde::de::Error>(self, v: &str) -> Result<LaunchArgs, E> {
                parse_launch_args(v).map(LaunchArgs).map_err(E::custom)
            }
            fn visit_seq<A: serde::de::SeqAccess<'de>>(
                self,
                mut seq: A,
            ) -> Result<LaunchArgs, A::Error> {
                let mut args = Vec::new();
                while let Some(arg) = seq.next_element::<String>()? {
                    args.push(arg);
                }
                Ok(LaunchArgs(args))
            }
        }
        deserializer.deserialize_any(Visitor)
    }
}

/// `with` adapter so `Option<Vec<String>>` fields use the `LaunchArgs` format.
pub mod launch_args_serde {
    use super::LaunchArgs;
    use serde::{Deserialize, Deserializer, Serialize, Serializer};

    pub fn serialize<S: Serializer>(
        args: &Option<Vec<String>>,
        serializer: S,
    ) -> Result<S::Ok, S::Error> {
        args.clone().map(LaunchArgs).serialize(serializer)
    }

    pub fn deserialize<'de, D: Deserializer<'de>>(
        deserializer: D,
    ) -> Result<Option<Vec<String>>, D::Error> {
        Ok(Option::<LaunchArgs>::deserialize(deserializer)?.map(|args| args.0))
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct Config {
    #[serde(default = "crate::serde_defaults::default_agent")]
    pub default_agent: String,
    #[serde(default = "default_agents")]
    pub agents: IndexMap<String, AgentConfig>,
    #[serde(default = "default_env_files")]
    pub env_files: Vec<String>,
    /// The environment variables work in this project needs, by name. Each
    /// machine sets its own values, in the env files of its checkout or in
    /// its login environment; a spawn names the ones it can't find.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<String>>", optional))]
    pub env: Vec<String>,
    /// A command that makes a new worktree ready to work in, such as
    /// `bun install`. It runs in the worktree before anything else starts
    /// there, and never in the project's own checkout.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub setup: Option<String>,
    /// Stop a chat agent's process after it has had nothing to do for this
    /// many minutes, to free its memory. Unset (the default) or 0 keeps the
    /// process running between turns, so what the agent left running in the
    /// background keeps running. An agent whose process still has processes
    /// of its own running is never stopped for being idle.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub chat_idle_stop_minutes: Option<u32>,
    /// Where this project's worktrees live (`worktrees.dir`). Unset, they
    /// live in `~/.pu/worktrees/<basename>-<hash8>` (see `worktree_layout`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub worktrees: Option<WorktreesConfig>,
}

/// The `worktrees` section of a project's `config.yaml`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "camelCase")]
pub struct WorktreesConfig {
    /// The folder that holds this project's worktrees: absolute, `~/...`, or
    /// relative to the project root. It must not be `/`, the home folder,
    /// the project root or one of its ancestors.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub dir: Option<String>,
}

impl Config {
    /// How long a chat agent's process may sit idle before it is stopped;
    /// `None` keeps it running.
    pub fn chat_idle_stop(&self) -> Option<std::time::Duration> {
        self.chat_idle_stop_minutes
            .filter(|minutes| *minutes > 0)
            .map(|minutes| std::time::Duration::from_secs(u64::from(minutes) * 60))
    }
}

fn default_env_files() -> Vec<String> {
    vec![".env".to_string(), ".env.local".to_string()]
}

pub fn default_agents() -> IndexMap<String, AgentConfig> {
    // (name, command) — command "shell" is a sentinel the engine resolves to $SHELL
    [
        ("claude", "claude"),
        ("codex", "codex"),
        ("opencode", "opencode"),
        ("terminal", "shell"),
    ]
    .into_iter()
    .map(|(name, cmd)| {
        (
            name.to_string(),
            AgentConfig {
                command: cmd.to_string(),
                ..AgentConfig::named(name)
            },
        )
    })
    .collect()
}

/// The agents PurePoint can drive beyond [`default_agents`], from the kit's
/// catalog. Every config holds them, but they are offered only when installed
/// or configured, and never written to a config file.
pub fn known_agents() -> impl Iterator<Item = &'static crate::conversation::AgentInfo> {
    let built_in = default_agents();
    crate::conversation::AGENTS
        .iter()
        .filter(move |agent| !built_in.contains_key(agent.id))
}

/// The built-in command for an agent type, else the program a known agent
/// installs, else the type's own name for agents the user added.
pub fn default_command(agent_type: &str) -> String {
    if let Some(agent) = default_agents().get(agent_type) {
        return agent.command.clone();
    }
    known_agents()
        .find(|agent| agent.id == agent_type)
        .map_or(agent_type, |agent| agent.programs[0])
        .to_string()
}

/// Whether `name` can key an agent in a config: lowercase letters, digits, `-`
/// and `_`, starting with a letter or digit.
pub fn is_valid_agent_name(name: &str) -> bool {
    name.len() <= 64
        && name
            .chars()
            .next()
            .is_some_and(|c| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Codex's auto-mode flags. Codex removed the `--full-auto` shortcut; these are the
/// long-form equivalents (workspace-writable sandbox, model decides when to ask).
pub const CODEX_AUTO_ARGS: [&str; 4] = [
    "--sandbox",
    "workspace-write",
    "--ask-for-approval",
    "on-request",
];

/// Rewrite launch args that reference flags the underlying CLI no longer accepts.
/// Configs written before Codex dropped `--full-auto` would otherwise fail to launch.
/// Only flags the user wrote are rewritten; nothing is added otherwise.
fn migrate_legacy_args(agent_type: &str, args: &[String]) -> Vec<String> {
    if agent_type != "codex" {
        return args.to_vec();
    }
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        // `--full-auto` and the even older `--approval-mode=full-auto` spelling.
        if arg == "--full-auto" || arg == "--approval-mode=full-auto" {
            out.extend(CODEX_AUTO_ARGS.iter().map(|s| s.to_string()));
        } else {
            out.push(arg.clone());
        }
    }
    out
}

/// Resolve launch args for an agent type.
/// - `None` → no launch args: agents launch with their bare command
/// - `Some([...])` → exactly these args (with removed flags migrated forward)
pub fn resolved_launch_args(agent_type: &str, launch_args: Option<&[String]>) -> Vec<String> {
    launch_args
        .map(|args| migrate_legacy_args(agent_type, args))
        .unwrap_or_default()
}

impl Default for Config {
    fn default() -> Self {
        Self {
            default_agent: crate::serde_defaults::default_agent(),
            agents: default_agents(),
            env_files: default_env_files(),
            env: Vec::new(),
            setup: None,
            chat_idle_stop_minutes: None,
            worktrees: None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The Swift and TypeScript apps each keep a copy of the names and
    /// sign-in commands. A new agent in the kit must reach both.
    #[test]
    fn given_the_apps_agent_lists_should_match_the_catalog() {
        let apps = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../apps");
        let read = |path: &str| std::fs::read_to_string(apps.join(path)).unwrap();
        let swift = read("shared/AgentChat/KnownAgent.swift");
        let typescript = read("purepoint-windows/ui/src/model/agentChatSession.ts");
        for agent in crate::conversation::AGENTS {
            // The apps say "Claude" for short, and Windows signs in inside it.
            let name = if agent.id == "claude" {
                "Claude"
            } else {
                agent.name
            };
            let login = |login: Option<&str>, quote: char, none: &str| {
                login.map_or(none.to_owned(), |login| format!("{quote}{login}{quote}"))
            };
            let windows = if agent.id == "claude" {
                Some("claude /login")
            } else {
                agent.login
            };
            let row = format!(
                "\"{}\": .init(name: \"{name}\", login: {}),",
                agent.id,
                login(agent.login, '"', "nil")
            );
            assert!(swift.contains(&row), "Swift lacks {row}");
            let row = format!(
                "  {}: {{ name: '{name}', login: {} }},",
                agent.id,
                login(windows, '\'', "null")
            );
            assert!(typescript.contains(&row), "TypeScript lacks {row}");
        }
    }

    #[test]
    fn given_a_known_agent_should_run_the_program_it_installs() {
        assert_eq!(default_command("cursor"), "cursor-agent");
        assert_eq!(default_command("antigravity"), "agy");
        assert_eq!(default_command("claude"), "claude");
        assert_eq!(default_command("aider"), "aider");
        assert!(known_agents().all(|agent| agent.id != "claude"));
    }

    #[test]
    fn given_default_config_should_have_claude_agent() {
        let config = Config::default();
        assert_eq!(config.default_agent, "claude");
        assert!(config.agents.contains_key("claude"));
        let claude = &config.agents["claude"];
        assert_eq!(claude.command, "claude");
        assert!(claude.prompt_flag.is_none());
        assert!(claude.interactive);
    }

    #[test]
    fn given_default_config_should_have_codex_and_opencode_agents() {
        let config = Config::default();
        assert!(config.agents.contains_key("codex"));
        assert_eq!(config.agents["codex"].command, "codex");
        assert!(config.agents.contains_key("opencode"));
        assert_eq!(config.agents["opencode"].command, "opencode");
    }

    #[test]
    fn given_default_config_should_have_terminal_agent() {
        let config = Config::default();
        assert!(config.agents.contains_key("terminal"));
        let terminal = &config.agents["terminal"];
        assert_eq!(terminal.command, "shell");
        assert!(terminal.prompt_flag.is_none());
        assert!(terminal.interactive);
    }

    #[test]
    fn given_config_should_round_trip_yaml() {
        let config = Config::default();
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        let parsed: Config = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed.default_agent, "claude");
        assert!(parsed.agents.contains_key("claude"));
    }

    #[test]
    fn given_no_chat_idle_stop_should_keep_chat_processes_running() {
        assert_eq!(Config::default().chat_idle_stop(), None);
        let config: Config = serde_yaml_ng::from_str("chatIdleStopMinutes: 0\n").unwrap();
        assert_eq!(config.chat_idle_stop(), None);
    }

    #[test]
    fn given_chat_idle_stop_minutes_should_stop_idle_chat_processes_after_them() {
        let config: Config = serde_yaml_ng::from_str("chatIdleStopMinutes: 30\n").unwrap();
        assert_eq!(
            config.chat_idle_stop(),
            Some(std::time::Duration::from_secs(30 * 60))
        );
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        assert!(yaml.contains("chatIdleStopMinutes: 30"), "{yaml}");
    }

    // --- launch_args ---

    #[test]
    fn given_agent_config_without_launch_args_should_default_to_none() {
        let yaml = r#"
name: claude
command: claude
"#;
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert!(config.launch_args.is_none());
    }

    #[test]
    fn given_agent_config_with_empty_launch_args_should_deserialize_as_empty_vec() {
        let yaml = r#"
name: claude
command: claude
launchArgs: []
"#;
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(config.launch_args, Some(vec![]));
    }

    #[test]
    fn given_agent_config_with_launch_args_should_deserialize_flags() {
        let yaml = r#"
name: claude
command: claude
launchArgs:
  - "--dangerously-skip-permissions"
  - "--verbose"
"#;
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(
            config.launch_args,
            Some(vec![
                "--dangerously-skip-permissions".to_string(),
                "--verbose".to_string()
            ])
        );
    }

    #[test]
    fn given_agent_config_with_launch_args_should_round_trip_yaml() {
        let config = AgentConfig {
            name: "claude".into(),
            command: "claude".into(),
            prompt_flag: None,
            interactive: true,
            launch_args: Some(vec!["--dangerously-skip-permissions".into()]),
            ..AgentConfig::named("claude")
        };
        let yaml = serde_yaml_ng::to_string(&config).unwrap();
        let parsed: AgentConfig = serde_yaml_ng::from_str(&yaml).unwrap();
        assert_eq!(parsed.launch_args, config.launch_args);
    }

    #[test]
    fn given_launch_args_string_should_split_shell_style() {
        // given
        let yaml = r#"
name: claude
command: claude
launchArgs: '--model opus --append-system-prompt "be terse"'
"#;
        // when
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        // then
        assert_eq!(
            config.launch_args,
            Some(vec![
                "--model".to_string(),
                "opus".to_string(),
                "--append-system-prompt".to_string(),
                "be terse".to_string(),
            ])
        );
    }

    #[test]
    fn given_empty_launch_args_string_should_deserialize_as_empty_vec() {
        let yaml = "name: claude\ncommand: claude\nlaunchArgs: \"\"\n";
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(config.launch_args, Some(vec![]));
    }

    #[test]
    fn given_unbalanced_quote_in_launch_args_should_fail_to_deserialize() {
        let yaml = "name: claude\ncommand: claude\nlaunchArgs: '--append-system-prompt \"oops'\n";
        let err = serde_yaml_ng::from_str::<AgentConfig>(yaml).unwrap_err();
        assert!(err.to_string().contains("invalid launch args"), "{err}");
    }

    #[test]
    fn given_list_launch_args_should_write_back_as_string() {
        // given — legacy list form with a value containing a space
        let yaml =
            "name: claude\ncommand: claude\nlaunchArgs: [--append-system-prompt, be terse]\n";
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        // when
        let written = serde_yaml_ng::to_string(&config).unwrap();
        let reparsed: AgentConfig = serde_yaml_ng::from_str(&written).unwrap();
        // then
        assert!(
            written.contains("launchArgs: --append-system-prompt 'be terse'"),
            "{written}"
        );
        assert_eq!(reparsed.launch_args, config.launch_args);
    }

    #[test]
    fn given_string_launch_args_should_round_trip_yaml() {
        let yaml = "name: codex\ncommand: codex\nlaunchArgs: \"-c 'model=\\\"o3\\\"' --search\"\n";
        let config: AgentConfig = serde_yaml_ng::from_str(yaml).unwrap();
        assert_eq!(
            config.launch_args,
            Some(vec!["-c".into(), "model=\"o3\"".into(), "--search".into()])
        );
        let written = serde_yaml_ng::to_string(&config).unwrap();
        let reparsed: AgentConfig = serde_yaml_ng::from_str(&written).unwrap();
        assert_eq!(reparsed.launch_args, config.launch_args);
    }

    #[test]
    fn given_empty_launch_args_should_round_trip_yaml() {
        let config: AgentConfig =
            serde_yaml_ng::from_str("name: claude\ncommand: claude\nlaunchArgs: []\n").unwrap();
        let written = serde_yaml_ng::to_string(&config).unwrap();
        let reparsed: AgentConfig = serde_yaml_ng::from_str(&written).unwrap();
        assert_eq!(reparsed.launch_args, Some(vec![]));
    }

    #[test]
    fn given_unset_launch_args_should_resolve_bare_for_every_agent_type() {
        for agent_type in ["claude", "codex", "opencode", "terminal"] {
            assert_eq!(
                resolved_launch_args(agent_type, None),
                Vec::<String>::new(),
                "{agent_type}"
            );
        }
    }

    #[test]
    fn given_project_launch_args_should_take_precedence_over_machine() {
        // given
        let mut config = default_agents()["claude"].clone();
        config.machine_launch_args = Some(vec!["--dangerously-skip-permissions".into()]);
        config.launch_args = Some(vec![]);
        // then — an explicit empty project value still wins
        assert_eq!(config.configured_launch_args(), Some(&[][..]));
    }

    #[test]
    fn given_no_project_launch_args_should_use_machine_launch_args() {
        let mut config = default_agents()["claude"].clone();
        config.machine_launch_args = Some(vec!["--model".into(), "opus".into()]);
        assert_eq!(
            config.configured_launch_args(),
            Some(&["--model".to_string(), "opus".to_string()][..])
        );
    }

    #[test]
    fn given_an_agent_configured_with_a_model_should_keep_it_when_the_config_is_written() {
        // given
        let config: AgentConfig = serde_yaml_ng::from_str(
            "name: opencode\ncommand: opencode\nmodel: zai-coding-plan/glm-5.4\n",
        )
        .unwrap();

        // when
        let written = serde_yaml_ng::to_string(&config).unwrap();

        // then — a Settings save writes the config back and must not drop the model
        assert!(
            written.contains("model: zai-coding-plan/glm-5.4"),
            "{written}"
        );
        let bare = serde_yaml_ng::to_string(&AgentConfig::named("opencode")).unwrap();
        assert!(!bare.contains("model:"), "{bare}");
    }

    #[test]
    fn given_a_blank_model_should_leave_the_agent_its_own_default() {
        // given
        let mut config = AgentConfig::named("opencode");

        // then
        for blank in ["", "  "] {
            config.model = Some(blank.to_string());
            assert_eq!(config.chat_model(), None, "{blank:?}");
        }

        // when
        config.model = Some(" zai-coding-plan/glm-5.4 ".to_string());

        // then
        assert_eq!(config.chat_model(), Some("zai-coding-plan/glm-5.4"));
    }

    #[test]
    fn given_legacy_codex_full_auto_should_migrate_to_long_form() {
        // Codex removed --full-auto; stored configs must not launch a flag it rejects.
        let args = resolved_launch_args("codex", Some(&["--full-auto".to_string()]));
        assert_eq!(
            args,
            vec![
                "--sandbox",
                "workspace-write",
                "--ask-for-approval",
                "on-request"
            ]
        );
    }

    #[test]
    fn given_legacy_codex_approval_mode_full_auto_should_migrate_to_long_form() {
        let args = resolved_launch_args("codex", Some(&["--approval-mode=full-auto".to_string()]));
        assert_eq!(
            args,
            vec![
                "--sandbox",
                "workspace-write",
                "--ask-for-approval",
                "on-request"
            ]
        );
    }

    #[test]
    fn given_legacy_codex_full_auto_with_other_args_should_preserve_them() {
        let args = resolved_launch_args(
            "codex",
            Some(&["--full-auto".to_string(), "--search".to_string()]),
        );
        assert_eq!(
            args,
            vec![
                "--sandbox",
                "workspace-write",
                "--ask-for-approval",
                "on-request",
                "--search"
            ]
        );
    }

    #[test]
    fn given_full_auto_for_non_codex_agent_should_not_migrate() {
        let args = resolved_launch_args("opencode", Some(&["--full-auto".to_string()]));
        assert_eq!(args, vec!["--full-auto"]);
    }

    #[test]
    fn given_codex_args_without_legacy_flags_should_not_gain_any() {
        let custom = vec!["--search".to_string()];
        assert_eq!(
            resolved_launch_args("codex", Some(&custom)),
            vec!["--search"]
        );
        assert!(resolved_launch_args("codex", Some(&[])).is_empty());
    }

    #[test]
    fn given_explicit_launch_args_should_override_defaults() {
        let custom = vec!["--verbose".to_string()];
        let args = resolved_launch_args("claude", Some(&custom));
        assert_eq!(args, vec!["--verbose"]);
    }
}
