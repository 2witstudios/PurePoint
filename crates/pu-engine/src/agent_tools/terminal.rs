//! The tools for an agent whose own interface runs in a terminal (MCP-15).
//!
//! Each agent has its own way to take a server for one launch, beside what
//! the person set up, and none of them changes a file of the person's. The
//! server holds no secret here: the agent starts it itself, so the daemon
//! knows whose it is by its process, as for the agent's shell commands.
//!
//! OpenCode takes it from the environment, as its own server does
//! (`engine/opencode_server.rs`). Cursor has no such way.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::time::Duration;

use pu_core::config::RUN_ID_ENV;
use pu_core::conversation::{DriverKind, HostMcpServer, McpServers};
use serde_json::{Value, json};

use super::{AgentTools, SERVER, ServersFile};
use crate::opencode_sidecar::terminal_takes_server;

const OPENCODE_CONFIG_ENV: &str = "OPENCODE_CONFIG_CONTENT";
const GEMINI_DEFAULTS_ENV: &str = "GEMINI_CLI_SYSTEM_DEFAULTS_PATH";
const GEMINI_SETTINGS_ENV: &str = "GEMINI_CLI_SYSTEM_SETTINGS_PATH";
/// Where an organization keeps the defaults of its Gemini CLIs.
pub(super) const GEMINI_DEFAULTS: &str = if cfg!(target_os = "macos") {
    "/Library/Application Support/GeminiCli/system-defaults.json"
} else if cfg!(windows) {
    r"C:\ProgramData\gemini-cli\system-defaults.json"
} else {
    "/etc/gemini-cli/system-defaults.json"
};

/// How long Codex has to say whether the person has a server of our name.
const CODEX_ANSWERS_WITHIN: Duration = Duration::from_secs(5);

/// pi shows an extension's status under the input box, and what the servers'
/// extension reports is meant for a chat.
const QUIET: &str = r#"export default (pi: any) =>
  servers({ registerMcpServer: pi.registerMcpServer.bind(pi), on() {} });
"#;

/// An agent about to start in a terminal.
pub(crate) struct Terminal<'a> {
    pub agent_type: &'a str,
    pub command: &'a str,
    pub args: &'a [String],
    /// Asked for pi and OpenCode only.
    pub version: Option<&'a str>,
    pub agent_id: &'a str,
    pub project: &'a str,
    pub cwd: &'a str,
    pub env: &'a [(String, String)],
}

/// What its launch takes more.
#[derive(Debug, Default)]
pub(crate) struct InTerminal {
    pub args: Vec<String>,
    pub env: Option<(String, String)>,
    files: Vec<ServersFile>,
}

impl InTerminal {
    /// Keep the files the agent reads for as long as it runs.
    pub(crate) fn keep_until(self, mut exit: tokio::sync::watch::Receiver<Option<i32>>) {
        if self.files.is_empty() {
            return;
        }
        tokio::spawn(async move {
            // An error means the process is gone too.
            let _ = exit.wait_for(Option::is_some).await;
            drop(self.files);
        });
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Way {
    Claude,
    Codex,
    Pi,
    Gemini,
    Copilot,
    OpenCode,
}

impl Terminal<'_> {
    /// How this agent takes a server. A wrapper may not pass on what its
    /// agent would take.
    fn way(&self) -> Option<Way> {
        if Path::new(self.command).file_stem() != Some(OsStr::new(self.agent_type)) {
            return None;
        }
        Some(match self.agent_type {
            "claude" => Way::Claude,
            "codex" => Way::Codex,
            "pi" => Way::Pi,
            "gemini" => Way::Gemini,
            "copilot" => Way::Copilot,
            "opencode" => {
                return terminal_takes_server(
                    self.agent_type,
                    self.command,
                    self.args,
                    self.version,
                )
                .then_some(Way::OpenCode);
            }
            _ => return None,
        })
    }

    fn text(&self, name: &str) -> Option<&str> {
        let mut set = self.env.iter().rev();
        set.find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }

    fn var(&self, name: &str) -> Option<PathBuf> {
        self.text(name).map(PathBuf::from)
    }

    /// The folder `name` in the home folder, or where `variable` puts it.
    fn home(&self, variable: &str, name: &str) -> Option<PathBuf> {
        self.var(variable).or_else(|| {
            let home = pu_core::paths::home_from(|key| self.var(key).map(PathBuf::into_os_string))?;
            Some(home.join(name))
        })
    }

    /// The settings that may name a server like ours, which would then be
    /// theirs or neither.
    fn settings(&self, way: Way) -> Vec<PathBuf> {
        let cwd = Path::new(self.cwd);
        let (home, here) = match way {
            Way::Gemini => (
                // It adds the folder itself.
                self.home("GEMINI_CLI_HOME", "")
                    .map(|home| home.join(".gemini/settings.json")),
                vec![cwd.join(".gemini/settings.json")],
            ),
            Way::Copilot => (
                self.home("COPILOT_HOME", ".copilot")
                    .map(|home| home.join("mcp-config.json")),
                vec![cwd.join(".mcp.json"), cwd.join(".github/mcp.json")],
            ),
            Way::OpenCode => {
                let names = ["opencode.json", "opencode.jsonc"];
                // It reads those of every folder above it too.
                let mut here: Vec<PathBuf> = cwd
                    .ancestors()
                    .flat_map(|at| [at.to_owned(), at.join(".opencode")])
                    .flat_map(|at| names.map(|name| at.join(name)))
                    .collect();
                here.extend(self.var("OPENCODE_CONFIG"));
                let folder = self.var("OPENCODE_CONFIG_DIR");
                here.extend(folder.iter().flat_map(|at| names.map(|name| at.join(name))));
                let global = self.home("XDG_CONFIG_HOME", ".config");
                let global = global.map(|at| at.join("opencode"));
                here.extend(global.iter().flat_map(|at| names.map(|name| at.join(name))));
                (global.map(|at| at.join("config.json")), here)
            }
            Way::Claude | Way::Codex | Way::Pi => (None, Vec::new()),
        };
        home.into_iter().chain(here).collect()
    }
}

/// `purepoint`, `purepoint-2` and so on.
fn names() -> impl Iterator<Item = String> {
    std::iter::once(SERVER.to_owned()).chain((2..).map(|n| format!("{SERVER}-{n}")))
}

/// A name that none of `settings` mentions. They may have comments, so they
/// are not parsed. `more` is plain JSON, and is read as its names are meant,
/// whatever they are escaped as.
fn free_name(settings: &[PathBuf], more: Option<&str>) -> String {
    let texts: Vec<String> = settings
        .iter()
        .filter_map(|file| std::fs::read_to_string(file).ok())
        .chain(more.map(|text| {
            let parsed = serde_json::from_str::<Value>(text);
            parsed.map_or_else(|_| text.to_owned(), |value| value.to_string())
        }))
        .collect();
    names()
        .find(|name| {
            let name = json!(name).to_string();
            !texts.iter().any(|text| text.contains(&name))
        })
        .expect("numbers do not run out")
}

/// A name no server has in the settings this Codex reads. It would merge the
/// two into one that is neither.
async fn free_in_codex(terminal: &Terminal<'_>) -> Result<String, String> {
    for name in names().take(9) {
        let mut ask = tokio::process::Command::from(pu_core::process::command(terminal.command));
        ask.args(["mcp", "get", &name, "--json"])
            .env_clear()
            .envs(terminal.env.iter().cloned())
            .current_dir(terminal.cwd)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .kill_on_drop(true);
        // It fails when there is none.
        match tokio::time::timeout(CODEX_ANSWERS_WITHIN, ask.status()).await {
            Ok(Ok(status)) if status.success() => {}
            _ => return Ok(name),
        }
    }
    Err(format!("Codex has too many servers named {SERVER}"))
}

/// `server` as one of Codex's config overrides. TOML's basic strings have the
/// escapes of JSON's.
fn codex_override(server: &HostMcpServer) -> String {
    let env: Vec<String> = server
        .env
        .iter()
        .map(|(name, value)| format!("{name}={}", json!(value)))
        .collect();
    let limit = server.call_timeout.map_or_else(String::new, |limit| {
        format!(",tool_timeout_sec={}", limit.as_secs())
    });
    format!(
        "mcp_servers.{}={{command={},args={},env={{{}}},env_vars={}{limit}}}",
        server.name,
        json!(server.command),
        json!(server.args),
        env.join(","),
        // Codex hands a server only the variables it is told to.
        json!([RUN_ID_ENV]),
    )
}

/// `server` as an entry of `mcpServers`, with what else the agent wants in it.
fn entry(server: &HostMcpServer, more: serde_json::Value) -> String {
    let env: serde_json::Map<String, serde_json::Value> = server
        .env
        .iter()
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    let mut entry = json!({"command": server.command, "args": server.args, "env": env});
    if let Some(limit) = server.call_timeout {
        entry["timeout"] = (limit.as_millis() as u64).into();
    }
    if let (Some(entry), serde_json::Value::Object(more)) = (entry.as_object_mut(), more) {
        entry.extend(more);
    }
    json!({"mcpServers": {&server.name: entry}}).to_string()
}

/// The configuration in OpenCode's environment with `server` added: `theirs`
/// if they have one there, which it reads as JSON with comments.
fn opencode_config(theirs: Option<&str>, server: &HostMcpServer) -> Result<String, String> {
    let theirs = theirs.filter(|text| !text.trim().is_empty());
    let mut config: Value = match theirs {
        Some(theirs) => serde_json::from_str(theirs)
            .map_err(|error| format!("could not add to {OPENCODE_CONFIG_ENV}: {error}"))?,
        None => json!({}),
    };
    let env: serde_json::Map<String, Value> = server
        .env
        .iter()
        .map(|(name, value)| (name.clone(), json!(value)))
        .collect();
    let command: Vec<&String> = std::iter::once(&server.command)
        .chain(&server.args)
        .collect();
    let mut entry = json!({"type": "local", "command": command, "environment": env});
    if let Some(limit) = server.call_timeout {
        entry["timeout"] = json!({"execution": limit.as_millis() as u64});
    }
    let mut at = &mut config;
    for key in ["mcp", "servers"] {
        let object = at
            .as_object_mut()
            .ok_or_else(|| format!("{OPENCODE_CONFIG_ENV} is not a configuration"))?;
        at = object.entry(key).or_insert_with(|| json!({}));
    }
    let servers = at
        .as_object_mut()
        .ok_or_else(|| format!("{OPENCODE_CONFIG_ENV} is not a configuration"))?;
    servers.insert(server.name.clone(), entry);
    Ok(config.to_string())
}

impl AgentTools {
    /// What gives an agent about to start in a terminal the tools, or `None`
    /// when it has no way to take them or the person has turned them off. An
    /// error says why this one goes without.
    pub(crate) async fn for_terminal(
        &self,
        terminal: Terminal<'_>,
    ) -> Result<Option<InTerminal>, String> {
        let Some(way) = terminal.way() else {
            return Ok(None);
        };
        match way {
            Way::Claude => self.takes_servers(DriverKind::Claude, None)?,
            Way::Pi => self.takes_servers(DriverKind::Pi, terminal.version)?,
            Way::Gemini => self.gemini_takes_defaults(&terminal)?,
            Way::Codex | Way::Copilot | Way::OpenCode => {}
        }
        let on = tokio::task::spawn_blocking(Self::enabled).await;
        if !on.map_err(|error| error.to_string())? {
            return Ok(None);
        }
        let mut server = self.server(terminal.agent_id, terminal.project)?;
        if way == Way::Codex {
            server.name = free_in_codex(&terminal).await?;
        }
        let (tools, settings) = (self.clone(), terminal.settings(way));
        let theirs = terminal.text(OPENCODE_CONFIG_ENV).map(str::to_owned);
        tokio::task::spawn_blocking(move || {
            let given = tools.launch(way, server, &settings, theirs.as_deref());
            given.map(Some)
        })
        .await
        .map_err(|error| error.to_string())?
    }

    fn launch(
        &self,
        way: Way,
        mut server: HostMcpServer,
        settings: &[PathBuf],
        opencode_config_of_theirs: Option<&str>,
    ) -> Result<InTerminal, String> {
        let shared = |kind: DriverKind, server: HostMcpServer| {
            let servers = McpServers::new(vec![server]).map_err(|error| error.to_string())?;
            let file = kind.mcp_servers_file(&servers);
            let file = file.ok_or("this agent reads no file of servers")?;
            self.write(file.extension, &file.contents)
        };
        match way {
            Way::Codex => Ok(InTerminal {
                args: vec!["-c".into(), codex_override(&server)],
                ..InTerminal::default()
            }),
            Way::Claude => {
                let (file, path) = shared(DriverKind::Claude, server)?;
                Ok(InTerminal {
                    // In one: the flag takes every value that follows it, a
                    // prompt included.
                    args: vec![format!("--mcp-config={path}")],
                    files: vec![file],
                    env: None,
                })
            }
            Way::Pi => {
                let (servers, path) = shared(DriverKind::Pi, server)?;
                let name = Path::new(&path).file_name().and_then(OsStr::to_str);
                let import = json!(format!("./{}", name.unwrap_or_default()));
                let quiet = format!("import servers from {import};\n{QUIET}");
                let (file, path) = self.write("ts", &quiet)?;
                Ok(InTerminal {
                    args: vec!["--extension".into(), path],
                    files: vec![file, servers],
                    env: None,
                })
            }
            Way::Gemini => {
                server.name = free_name(settings, None);
                let (file, path) = self.write("json", &entry(&server, json!({})))?;
                Ok(InTerminal {
                    env: Some((GEMINI_DEFAULTS_ENV.into(), path)),
                    files: vec![file],
                    args: Vec::new(),
                })
            }
            Way::OpenCode => {
                server.name = free_name(settings, opencode_config_of_theirs);
                let config = opencode_config(opencode_config_of_theirs, &server)?;
                Ok(InTerminal {
                    env: Some((OPENCODE_CONFIG_ENV.into(), config)),
                    ..InTerminal::default()
                })
            }
            Way::Copilot => {
                server.name = free_name(settings, None);
                let more = json!({"type": "local", "tools": ["*"]});
                let (file, path) = self.write("json", &entry(&server, more))?;
                Ok(InTerminal {
                    args: vec![format!("--additional-mcp-config=@{path}")],
                    files: vec![file],
                    env: None,
                })
            }
        }
    }

    /// Gemini reads one file of defaults, below every other setting. If there
    /// is one already, it stays.
    fn gemini_takes_defaults(&self, terminal: &Terminal<'_>) -> Result<(), String> {
        let theirs = terminal
            .var(GEMINI_DEFAULTS_ENV)
            // Of the agent this daemon was started from, if it was.
            .filter(|path| !path.starts_with(&self.dir))
            .or_else(|| {
                let beside = terminal
                    .var(GEMINI_SETTINGS_ENV)
                    .map(|path| path.with_file_name("system-defaults.json"));
                let path = beside.unwrap_or_else(|| self.gemini_defaults.clone());
                path.exists().then_some(path)
            });
        match theirs {
            Some(path) => Err(format!(
                "Gemini already has a file of defaults ({})",
                path.display()
            )),
            None => Ok(()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_name_written_with_escapes_should_still_count_as_taken() {
        let theirs = r#"{"mcp": {"servers": {"\u0070urepoint": {}}}}"#;
        assert_eq!(free_name(&[], Some(theirs)), "purepoint-2");
        assert_eq!(free_name(&[], Some("{}")), "purepoint");
    }

    struct Fixture {
        dir: tempfile::TempDir,
        tools: AgentTools,
        env: Vec<(String, String)>,
    }

    impl Fixture {
        fn new() -> Self {
            // Their settings say whether agents have the tools.
            crate::test_isolation::isolate_user_dirs();
            let dir = tempfile::tempdir().unwrap();
            let program = dir.path().join("pu");
            std::fs::write(&program, "").unwrap();
            let mut tools = AgentTools::new(&dir.path().join("daemon.sock"), program);
            // This computer's own say nothing here.
            tools.claude_managed = dir.path().join("managed-mcp.json");
            tools.gemini_defaults = dir.path().join("system-defaults.json");
            let home = dir.path().to_str().unwrap().to_owned();
            let env = ["HOME", "USERPROFILE"].map(|name| (name.to_owned(), home.clone()));
            Self {
                dir,
                tools,
                env: env.into(),
            }
        }

        async fn give(
            &self,
            agent_type: &str,
            command: &str,
        ) -> Result<Option<InTerminal>, String> {
            self.give_version(agent_type, command, "1.1.0", &[]).await
        }

        async fn give_version(
            &self,
            agent_type: &str,
            command: &str,
            version: &str,
            args: &[&str],
        ) -> Result<Option<InTerminal>, String> {
            let args: Vec<String> = args.iter().map(ToString::to_string).collect();
            let terminal = Terminal {
                agent_type,
                command,
                args: &args,
                version: Some(version),
                agent_id: "ag-1",
                project: "/work",
                cwd: self.dir.path().to_str().unwrap(),
                env: &self.env,
            };
            self.tools.for_terminal(terminal).await
        }

        async fn given(&self, agent: &str) -> InTerminal {
            self.give(agent, agent).await.unwrap().unwrap()
        }

        fn write(&self, path: &str, contents: &str) {
            let path = self.dir.path().join(path);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, contents).unwrap();
        }

        fn files(&self) -> usize {
            std::fs::read_dir(&self.tools.dir).map_or(0, Iterator::count)
        }
    }

    fn read(path: &str) -> Value {
        pu_core::private_fs::check_private(Path::new(path)).unwrap();
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[tokio::test]
    async fn given_claude_should_name_the_file_in_one_argument() {
        let fixture = Fixture::new();
        let given = fixture.given("claude").await;
        // In two, Claude would take the prompt after it for another file.
        let [arg] = given.args.as_slice() else {
            panic!("{given:?}");
        };
        let server = &read(arg.strip_prefix("--mcp-config=").unwrap())["mcpServers"][SERVER];
        assert_eq!(server["env"]["PU_AGENT_ID"], "ag-1");
        assert_eq!(
            server["args"].as_array().unwrap().last().unwrap(),
            "--for-agent"
        );
    }

    #[tokio::test]
    async fn given_gemini_should_add_defaults_under_the_persons_settings() {
        let fixture = Fixture::new();
        let given = fixture.given("gemini").await;
        assert!(given.args.is_empty());
        let (name, path) = given.env.clone().unwrap();
        assert_eq!(name, "GEMINI_CLI_SYSTEM_DEFAULTS_PATH");
        assert_eq!(read(&path)["mcpServers"][SERVER]["timeout"], 3_660_000);

        // Theirs would replace ours, and `pu mcp` added by hand offers nothing
        // to an agent that was given the tools.
        let theirs = "{ // mine\n \"mcpServers\": {\"purepoint\": {\"command\": \"pu\"}}}";
        fixture.write(".gemini/settings.json", theirs);
        let given = fixture.given("gemini").await;
        let path = &given.env.as_ref().unwrap().1;
        assert!(read(path)["mcpServers"]["purepoint-2"].is_object());
    }

    #[tokio::test]
    async fn given_defaults_of_an_organization_should_leave_them() {
        let mut fixture = Fixture::new();
        fixture.write("system-defaults.json", "{}");
        let why = fixture.give("gemini", "gemini").await.unwrap_err();
        assert!(why.contains("system-defaults.json"), "{why}");
        // Moved along with the settings.
        fixture.write("org/system-defaults.json", "{}");
        let moved = fixture.dir.path().join("org/settings.json");
        let moved = (GEMINI_SETTINGS_ENV.into(), moved.to_str().unwrap().into());
        fixture.env.push(moved);
        let why = fixture.give("gemini", "gemini").await.unwrap_err();
        assert!(why.contains("org"), "{why}");
        fixture.env.pop();
        std::fs::remove_file(&fixture.tools.gemini_defaults).unwrap();
        fixture
            .env
            .push((GEMINI_DEFAULTS_ENV.into(), "/theirs.json".into()));
        assert!(fixture.give("gemini", "gemini").await.is_err());
        // A daemon that one of its own agents started has that one's.
        let ours = fixture.tools.dir.join("old.json");
        fixture.env.pop();
        let ours = (GEMINI_DEFAULTS_ENV.into(), ours.to_str().unwrap().into());
        fixture.env.push(ours);
        assert!(fixture.give("gemini", "gemini").await.unwrap().is_some());
    }

    #[tokio::test]
    async fn given_copilot_should_offer_every_tool() {
        let fixture = Fixture::new();
        fixture.write(".github/mcp.json", r#"{"mcpServers": {"purepoint": {}}}"#);
        let given = fixture.given("copilot").await;
        let path = given.args[0]
            .strip_prefix("--additional-mcp-config=@")
            .unwrap();
        let server = &read(path)["mcpServers"]["purepoint-2"];
        assert_eq!(server["tools"], json!(["*"]));
        assert_eq!(server["env"]["PU_PROJECT_ROOT"], "/work");
    }

    #[tokio::test]
    async fn given_opencode_should_add_to_the_persons_configuration() {
        let mut fixture = Fixture::new();
        let given = async |fixture: &Fixture| -> Value {
            let given =
                fixture.give_version("opencode", "opencode", "opencode v2.1.3", &["--auto"]);
            let given = given.await.unwrap().unwrap();
            assert!(given.args.is_empty() && fixture.files() == 0);
            let (name, config) = given.env.unwrap();
            assert_eq!(name, "OPENCODE_CONFIG_CONTENT");
            serde_json::from_str(&config).unwrap()
        };
        let config = given(&fixture).await;
        let server = &config["mcp"]["servers"][SERVER];
        assert_eq!(server["environment"]["PU_AGENT_ID"], "ag-1", "{config:#}");
        assert_eq!(server["timeout"]["execution"], 3_660_000);
        let command = server["command"].as_array().unwrap();
        assert_eq!(command.last().unwrap(), "--for-agent");

        // Theirs stay, and keep their names.
        fixture.write(
            ".config/opencode/opencode.jsonc",
            r#"{"mcp": {"purepoint": {}}}"#,
        );
        let theirs = r#"{"model": "a/b", "mcp": {"servers": {"purepoint-2": {}, "x": {}}}}"#;
        fixture
            .env
            .push((OPENCODE_CONFIG_ENV.into(), theirs.into()));
        let config = given(&fixture).await;
        assert_eq!(config["model"], "a/b");
        let servers = config["mcp"]["servers"].as_object().unwrap();
        let names: Vec<_> = servers.keys().collect();
        assert_eq!(names, ["purepoint-2", "purepoint-3", "x"]);

        fixture.env.pop();
        fixture
            .env
            .push((OPENCODE_CONFIG_ENV.into(), "{ // mine\n}".into()));
        let odd = fixture.give_version("opencode", "opencode", "2.1.3", &[]);
        assert!(odd.await.unwrap_err().contains(OPENCODE_CONFIG_ENV));
    }

    #[tokio::test]
    async fn given_an_opencode_with_a_server_of_the_persons_should_change_nothing() {
        let fixture = Fixture::new();
        for args in [
            &["--server", "http://127.0.0.1:4096"][..],
            &["--auto", "--server=http://127.0.0.1:4096"],
            &["--standalone"],
            &["run"],
        ] {
            let given = fixture.give_version("opencode", "opencode", "2.1.3", args);
            assert!(given.await.unwrap().is_none(), "{args:?}");
        }
    }

    #[tokio::test]
    async fn given_pi_should_load_the_servers_without_their_status() {
        let fixture = Fixture::new();
        let given = fixture.given("pi").await;
        assert_eq!(given.args[0], "--extension");
        let quiet = std::fs::read_to_string(&given.args[1]).unwrap();
        let servers = quiet.split('"').nth(1).unwrap();
        let servers = Path::new(&given.args[1]).with_file_name(servers.trim_start_matches("./"));
        let servers = std::fs::read_to_string(servers).unwrap();
        assert!(servers.contains("ag-1") && servers.contains("export default function"));
    }

    #[tokio::test]
    async fn given_what_cannot_take_them_should_change_nothing() {
        let fixture = Fixture::new();
        // An OpenCode before 2.0 takes its servers another way.
        for (agent, command) in [
            ("opencode", "opencode"),
            ("terminal", "/bin/zsh"),
            ("claude", "/usr/local/bin/my-wrapper"),
        ] {
            assert!(fixture.give(agent, command).await.unwrap().is_none());
        }
        assert_eq!(fixture.files(), 0);
        fixture.write("managed-mcp.json", "{}");
        assert!(fixture.give("claude", "claude").await.is_err());
    }

    #[tokio::test]
    async fn given_the_agent_ends_should_delete_its_files() {
        let fixture = Fixture::new();
        let (exit, exited) = tokio::sync::watch::channel(None);
        fixture.given("pi").await.keep_until(exited);
        tokio::task::yield_now().await;
        assert_eq!(fixture.files(), 2);
        exit.send(Some(0)).unwrap();
        tokio::time::timeout(Duration::from_secs(10), async {
            while fixture.files() > 0 {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await
        .expect("they stayed");
    }

    #[cfg(unix)]
    #[tokio::test]
    async fn given_codex_should_not_merge_with_a_server_of_the_persons() {
        use std::os::unix::fs::PermissionsExt;
        let fixture = Fixture::new();
        let codex_path = fixture.dir.path().join("codex");
        // As `codex mcp get` answers: it fails for a name it does not have.
        let script = "#!/bin/sh\n[ \"$1 $2 $3\" = 'mcp get purepoint' ]\n";
        std::fs::write(&codex_path, script).unwrap();
        std::fs::set_permissions(&codex_path, std::fs::Permissions::from_mode(0o755)).unwrap();
        let codex = codex_path.to_str().unwrap();
        let given = fixture.give("codex", codex).await.unwrap().unwrap();
        assert_eq!(given.args[0], "-c");
        let server = given.args[1]
            .strip_prefix("mcp_servers.purepoint-2=")
            .unwrap();
        for part in [
            r#""mcp","--for-agent"]"#,
            r#"env={PU_AGENT_ID="ag-1",PU_PROJECT_ROOT="/work"}"#,
            r#"env_vars=["PU_RUN_ID"],tool_timeout_sec=3660}"#,
        ] {
            assert!(server.contains(part), "{server}");
        }
        assert_eq!(fixture.files(), 0);
        // Every name is taken.
        std::fs::write(&codex_path, "#!/bin/sh\n").unwrap();
        let why = fixture.give("codex", codex).await.unwrap_err();
        assert!(why.contains("purepoint"), "{why}");
    }
}
