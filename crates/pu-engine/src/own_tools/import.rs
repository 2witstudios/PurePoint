//! The MCP servers that harnesses on this computer already have (TOOL-7):
//! read from their own settings, which are never changed.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use pu_core::protocol::own_tools::{LONGEST_NAME, SEPARATOR, Secrets, check_name, key};
use pu_core::protocol::{OwnTool, Runs, Secret};
use serde_json::{Map, Value};

/// A server in a harness's settings.
#[derive(Debug, Clone)]
pub(super) struct Found {
    pub tool: OwnTool,
    pub secrets: Secrets,
    pub from: Vec<String>,
    pub problem: Option<String>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Harness {
    Claude,
    Codex,
    OpenCode,
}

impl Harness {
    fn name(self) -> &'static str {
        match self {
            Self::Claude => "Claude Code",
            Self::Codex => "Codex",
            Self::OpenCode => "OpenCode",
        }
    }

    /// Every table of servers that counts in `projects`: the name each entry
    /// has there, and the entry in Claude's shape.
    fn servers(self, home: &Path, projects: &[PathBuf]) -> Vec<(String, Value)> {
        let mut tables = Vec::new();
        match self {
            Self::Claude => {
                let settings = json(&home.join(".claude.json"));
                tables.push(settings["mcpServers"].clone());
                for project in projects {
                    let own = &settings["projects"][project.to_string_lossy().as_ref()];
                    tables.push(own["mcpServers"].clone());
                    tables.push(json(&project.join(".mcp.json"))["mcpServers"].clone());
                }
            }
            Self::Codex => {
                tables.push(codex(&home.join(".codex/config.toml")));
                let own = |project: &PathBuf| codex(&project.join(".codex/config.toml"));
                tables.extend(projects.iter().map(own));
            }
            Self::OpenCode => {
                let folder = home.join(".config/opencode");
                for name in ["opencode.json", "opencode.jsonc"] {
                    tables.push(opencode(&folder.join(name)));
                    tables.extend(projects.iter().map(|it| opencode(&it.join(name))));
                }
            }
        }
        let entries = tables.into_iter().filter_map(|table| match table {
            Value::Object(entries) => Some(entries),
            _ => None,
        });
        entries.flatten().collect()
    }
}

/// Every server found, each once, with the names of who has it.
pub(super) fn find(home: &Path, projects: &[PathBuf], env: &[(String, String)]) -> Vec<Found> {
    let mut found: Vec<Found> = Vec::new();
    for harness in [Harness::Claude, Harness::Codex, Harness::OpenCode] {
        for (name, entry) in harness.servers(home, projects) {
            let Some(read) = read(&name, &entry, env) else {
                continue;
            };
            let same = found.iter_mut().find(|it| it.tool.is_same_as(&read.tool));
            match same {
                Some(same) => {
                    if !same.from.iter().any(|it| it == harness.name()) {
                        same.from.push(harness.name().into());
                    }
                }
                None => found.push(Found {
                    from: vec![harness.name().into()],
                    ..read
                }),
            }
        }
    }
    let mut taken = BTreeSet::new();
    for one in &mut found {
        let wanted = one.tool.name.clone();
        for number in 2.. {
            if taken.insert(key(&one.tool.name)) {
                break;
            }
            one.tool.name = format!("{}-{number}", cut(&wanted, LONGEST_NAME - 4));
        }
    }
    found.sort_by_key(|it| key(&it.tool.name));
    found
}

/// The servers that a chat of `harness` in `project` has without PurePoint.
pub(super) fn of(
    harness: Harness,
    home: &Path,
    project: &Path,
    env: &[(String, String)],
) -> Vec<OwnTool> {
    let all = harness.servers(home, &[project.to_owned()]);
    let read = |(name, entry): &(String, Value)| Some(read(name, entry, env)?.tool);
    all.iter().filter_map(read).collect()
}

fn json(path: &Path) -> Value {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Value::Null;
    };
    serde_json::from_str(&without_comments(&text)).unwrap_or_else(|error| {
        tracing::warn!(path = %path.display(), line = error.line(), "a harness's settings can't be read");
        Value::Null
    })
}

/// JSON as OpenCode takes it, without its comments and last commas.
fn without_comments(text: &str) -> String {
    let mut plain = String::with_capacity(text.len());
    let mut chars = text.chars().peekable();
    let mut quoted = false;
    while let Some(c) = chars.next() {
        match c {
            '\\' if quoted => {
                plain.push(c);
                plain.extend(chars.next());
                continue;
            }
            '"' => quoted = !quoted,
            '/' if !quoted && chars.peek() == Some(&'/') => {
                while chars.next_if(|c| *c != '\n').is_some() {}
                continue;
            }
            '/' if !quoted && chars.peek() == Some(&'*') => {
                chars.next();
                let mut before = ' ';
                for c in chars.by_ref() {
                    if before == '*' && c == '/' {
                        break;
                    }
                    before = c;
                }
                continue;
            }
            '}' | ']' if !quoted => {
                let end = plain.trim_end().len();
                if plain[..end].ends_with(',') {
                    plain.truncate(end - 1);
                }
            }
            _ => {}
        }
        plain.push(c);
    }
    plain
}

/// Codex's servers, in Claude's shape.
fn codex(path: &Path) -> Value {
    let Ok(text) = std::fs::read_to_string(path) else {
        return Value::Null;
    };
    let Ok(settings) = toml::from_str::<Value>(&text) else {
        tracing::warn!(path = %path.display(), "a harness's settings can't be read");
        return Value::Null;
    };
    let mut all = settings["mcp_servers"].clone();
    for entry in all
        .as_object_mut()
        .into_iter()
        .flat_map(|all| all.values_mut())
    {
        let mut headers = entry["http_headers"]
            .as_object()
            .cloned()
            .unwrap_or_default();
        for (name, variable) in entry["env_http_headers"].as_object().into_iter().flatten() {
            headers.insert(name.clone(), reference(variable));
        }
        if let Some(variable) = entry["bearer_token_env_var"].as_str() {
            headers.insert(
                "Authorization".into(),
                format!("Bearer ${{{variable}}}").into(),
            );
        }
        let mut env = entry["env"].as_object().cloned().unwrap_or_default();
        for name in entry["env_vars"].as_array().into_iter().flatten() {
            if let Some(name) = name.as_str() {
                env.insert(name.into(), reference(&name.into()));
            }
        }
        entry["env"] = env.into();
        entry["headers"] = headers.into();
    }
    all
}

fn reference(variable: &Value) -> Value {
    format!("${{{}}}", variable.as_str().unwrap_or_default()).into()
}

/// OpenCode's servers, in Claude's shape.
fn opencode(path: &Path) -> Value {
    let settings = json(path);
    let mut all = Map::new();
    for (name, entry) in settings["mcp"].as_object().into_iter().flatten() {
        let mut words = entry["command"].as_array().cloned().unwrap_or_default();
        let mut entry = entry.clone();
        if !words.is_empty() {
            entry["command"] = words.remove(0);
            entry["args"] = words.into();
        }
        entry["env"] = entry["environment"].clone();
        // Its `type` is `local` or `remote`.
        entry["type"] = Value::Null;
        // `{env:NAME}` is its way to write `${NAME}`.
        let text = entry.to_string().replace("{env:", "${");
        all.insert(
            name.clone(),
            serde_json::from_str(&text).unwrap_or_default(),
        );
    }
    all.into()
}

/// What is told of one value: the text with `${NAME}` in it, and what each
/// of those stands for.
struct Reader<'a> {
    env: &'a [(String, String)],
    secrets: Secrets,
}

impl Reader<'_> {
    fn variable(&self, name: &str) -> Option<&str> {
        let found = self.env.iter().find(|(other, _)| other == name);
        found.map(|(_, value)| value.as_str())
    }

    /// `text` with the values of its variables; `None` when one has none.
    fn resolved(&self, text: &str) -> Option<String> {
        let mut resolved = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("${") {
            let (name, after) = after.split_once('}')?;
            let (name, default) = match name.split_once(":-") {
                Some((name, default)) => (name, Some(default)),
                None => (name, None),
            };
            resolved.push_str(before);
            resolved.push_str(self.variable(name).or(default)?);
            rest = after;
        }
        resolved.push_str(rest);
        Some(resolved)
    }

    /// `text` where each `${NAME}` is a secret of that name.
    fn kept(&mut self, text: &str) -> String {
        let mut kept = String::new();
        let mut rest = text;
        while let Some((before, after)) = rest.split_once("${") {
            let Some((inside, after)) = after.split_once('}') else {
                break;
            };
            let name = inside.split_once(":-").map_or(inside, |(name, _)| name);
            if let Some(value) = self.resolved(&format!("${{{inside}}}")) {
                self.secrets.insert(name.into(), Secret::new(value));
            }
            kept.push_str(&format!("{before}${{{name}}}"));
            rest = after;
        }
        kept + rest
    }

    /// `value` as the secret `name`.
    fn hidden(&mut self, name: &str, value: &str) -> String {
        let mut name = name.to_owned();
        while self
            .secrets
            .get(&name)
            .is_some_and(|other| other.expose() != value)
        {
            name.push_str("_2");
        }
        self.secrets.insert(name.clone(), Secret::new(value));
        format!("${{{name}}}")
    }

    /// Every value of `table`, by name.
    fn table(&mut self, table: &Value) -> BTreeSet<String> {
        let mut names = BTreeSet::new();
        for (name, value) in table.as_object().into_iter().flatten() {
            let value = match value {
                Value::String(value) => value.clone(),
                Value::Null => continue,
                other => other.to_string(),
            };
            names.insert(name.clone());
            if let Some(value) = self.resolved(&value) {
                self.secrets.insert(name.clone(), Secret::new(value));
            }
        }
        names
    }

    /// Arguments, with each value that is a secret, or may be one, kept as
    /// one: they are shown to people and agents.
    fn args(&mut self, args: &Value) -> Vec<String> {
        let mut kept = Vec::new();
        let mut before = "";
        for arg in args
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
        {
            kept.push(self.arg(before, arg));
            before = arg;
        }
        kept
    }

    /// `arg`, which comes after `before`.
    fn arg(&mut self, before: &str, arg: &str) -> String {
        let after = |flags: &[&str]| flags.contains(&before);
        if arg.contains("${") {
            return self.kept(arg);
        }
        // `--header=Name: value` and `--env=NAME=value` are both at once.
        if let Some((flag @ ("--header" | "--env"), value)) = arg.split_once('=') {
            return format!("{flag}={}", self.arg(flag, value));
        }
        if after(&["-H", "--header"])
            && let Some((name, value)) = arg.split_once(':')
        {
            let space = &value[..value.len() - value.trim_start().len()];
            let value = self.hidden(&variable_for(name), value.trim_start());
            return format!("{name}:{space}{value}");
        }
        if let Some((name, value)) = arg.split_once('=') {
            let is_variable = after(&["-e", "--env"]) && is_variable(name);
            let is_named = (arg.starts_with('-') || is_variable_like(name)) && is_secret(name);
            if is_variable || is_named || looks_secret(value) {
                return format!("{name}={}", self.hidden(&variable_for(name), value));
            }
        }
        if arg.contains("://") {
            return self.address(arg);
        }
        let is_flag = arg.starts_with('-');
        let is_value = before.starts_with('-') && !before.contains('=') && is_secret(before);
        match (is_flag, is_value || looks_secret(arg)) {
            (false, true) if is_value => self.hidden(&variable_for(before), arg),
            (false, true) => self.hidden("TOKEN", arg),
            _ => arg.to_owned(),
        }
    }

    /// An address in an argument: one with a password is a secret as a whole.
    fn address(&mut self, arg: &str) -> String {
        let place = arg.split_once("://").map_or("", |(_, rest)| rest);
        let host = place.split(['/', '?', '#']).next().unwrap_or_default();
        match host.contains('@') {
            true => self.hidden("ADDRESS", arg),
            false => self.url(arg),
        }
    }

    /// An address, with what its query says is a secret kept as one.
    fn url(&mut self, url: &str) -> String {
        let url = self.kept(url);
        let Some((place, query)) = url.split_once('?') else {
            return url;
        };
        let part = |part: &str| match part.split_once('=') {
            Some((name, value)) if is_secret(name) && !value.starts_with("${") => {
                format!("{name}={}", self.hidden(&variable_for(name), value))
            }
            _ => part.to_owned(),
        };
        let query: Vec<_> = query.split('&').map(part).collect();
        format!("{place}?{}", query.join("&"))
    }
}

/// Whether what `name` is given is a secret, by its name.
fn is_secret(name: &str) -> bool {
    let name = name.to_ascii_lowercase();
    [
        "key",
        "token",
        "secret",
        "password",
        "passwd",
        "auth",
        "credential",
        "bearer",
    ]
    .iter()
    .any(|word| name.contains(word))
        && !name.contains("file")
        && !name.contains("path")
}

fn is_variable(name: &str) -> bool {
    let plain = |c: char| c.is_ascii_alphanumeric() || c == '_';
    !name.is_empty() && name.chars().all(plain)
}

/// The same with `-` and `.`, as in `api-key=x`.
fn is_variable_like(name: &str) -> bool {
    is_variable(&name.replace(['-', '.'], "_"))
}

/// Whether `value` begins as well-known kinds of secret do.
fn looks_secret(value: &str) -> bool {
    [
        "Bearer ",
        "Basic ",
        "ghp_",
        "gho_",
        "ghu_",
        "ghs_",
        "github_pat_",
        "glpat-",
        "sk-",
        "sk_",
        "rk_",
        "pk_live_",
        "xoxb-",
        "xoxp-",
        "xapp-",
        "AKIA",
        "AIza",
        "eyJ",
        "npm_",
        "hf_",
        "lin_api_",
        "ntn_",
        "secret_",
        "dop_v1_",
        "SG.",
    ]
    .iter()
    .any(|start| value.starts_with(start) && value.len() >= start.len() + 8)
}

fn variable_for(name: &str) -> String {
    let upper = |c: char| match c {
        c if c.is_ascii_alphanumeric() => c.to_ascii_uppercase(),
        _ => '_',
    };
    name.trim()
        .trim_start_matches('-')
        .chars()
        .map(upper)
        .collect()
}

fn read(name: &str, entry: &Value, env: &[(String, String)]) -> Option<Found> {
    // PurePoint's own server, wherever the person added it.
    let runs_us = entry["command"].as_str().is_some_and(|command| {
        let program = Path::new(command).file_stem().unwrap_or_default();
        program == "pu" && entry["args"].to_string().contains("\"mcp\"")
    });
    if runs_us {
        return None;
    }
    let mut reader = Reader {
        env,
        secrets: BTreeMap::new(),
    };
    let mut problem = None;
    let runs = match (entry["command"].as_str(), entry["url"].as_str()) {
        (Some(command), _) => Runs::Server {
            command: reader.kept(command),
            args: reader.args(&entry["args"]),
            env: reader.table(&entry["env"]),
            folder: entry["cwd"].as_str().map(|it| reader.kept(it)),
        },
        (None, Some(url)) => {
            if entry["type"] == "sse" {
                problem = Some("it uses a way to connect that MCP has given up".to_owned());
            }
            if entry["headersHelper"].is_string() {
                problem = Some("a program of the harness makes its headers".to_owned());
            }
            Runs::Web {
                url: reader.url(url),
                headers: reader.table(&entry["headers"]),
            }
        }
        (None, None) => return None,
    };
    let tool = OwnTool::new(fitting(name), runs);
    if let Err(why) = tool.check() {
        problem.get_or_insert(why);
    }
    Some(Found {
        tool,
        secrets: reader.secrets,
        from: Vec::new(),
        problem,
    })
}

fn cut(name: &str, most: usize) -> &str {
    // Only ASCII is left in it by now.
    name[..name.len().min(most)].trim_end_matches(['-', '_'])
}

/// `name` as an entry's name.
fn fitting(name: &str) -> String {
    let plain = |c: char| match c {
        c if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') => c,
        _ => '-',
    };
    let mut fits: String = name.chars().map(plain).collect();
    while fits.contains(SEPARATOR) {
        fits = fits.replace(SEPARATOR, "_");
    }
    let fits = cut(fits.trim_start_matches(['-', '_']), LONGEST_NAME).to_owned();
    match check_name(&fits) {
        Ok(()) => fits,
        Err(_) if key(&fits) == "purepoint" => "purepoint-2".into(),
        Err(_) => "tool".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn write(home: &Path, name: &str, text: &str) {
        let path = home.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    #[test]
    fn given_arguments_should_show_none_that_may_be_secret() {
        for (args, shown, hidden) in [
            (
                &[
                    "mcp-remote",
                    "https://x.com/mcp?token=t1",
                    "--header",
                    "Authorization: Bearer abc",
                ][..],
                &[
                    "mcp-remote",
                    "https://x.com/mcp?token=${TOKEN}",
                    "--header",
                    "Authorization: ${AUTHORIZATION}",
                ][..],
                &["t1", "Bearer abc"][..],
            ),
            (
                &[
                    "run",
                    "-i",
                    "-e",
                    "GITHUB_TOKEN=ghp_1",
                    "-e",
                    "MODE=x",
                    "-e",
                    "HOME",
                    "--env=B=y",
                    "img",
                ],
                &[
                    "run",
                    "-i",
                    "-e",
                    "GITHUB_TOKEN=${GITHUB_TOKEN}",
                    "-e",
                    "MODE=${MODE}",
                    "-e",
                    "HOME",
                    "--env=B=${B}",
                    "img",
                ],
                &["ghp_1", "x", "y"],
            ),
            (
                &[
                    "postgres://me:pw@db/x",
                    "--db=postgres://me:pw2@db/x",
                    "http://localhost:3000",
                ],
                &["${ADDRESS}", "${ADDRESS_2}", "http://localhost:3000"],
                &["postgres://me:pw@db/x", "--db=postgres://me:pw2@db/x"],
            ),
            (
                &[
                    "ghp_0123456789",
                    "api-key=k",
                    "--x=sk-0123456789",
                    "--verbose",
                    "a=b",
                    "--key",
                    "--next",
                ],
                &[
                    "${TOKEN}",
                    "api-key=${API_KEY}",
                    "--x=${X}",
                    "--verbose",
                    "a=b",
                    "--key",
                    "--next",
                ],
                &["ghp_0123456789", "k", "sk-0123456789"],
            ),
        ] {
            let mut reader = Reader {
                env: &[],
                secrets: BTreeMap::new(),
            };
            assert_eq!(reader.args(&serde_json::json!(args)), shown);
            let mut kept: Vec<_> = reader.secrets.values().map(Secret::expose).collect();
            let mut hidden = hidden.to_vec();
            kept.sort_unstable();
            hidden.sort_unstable();
            assert_eq!(kept, hidden);
        }
    }

    #[test]
    fn given_each_harness_should_find_its_servers_and_hide_what_is_secret() {
        let dir = tempfile::tempdir().unwrap();
        let (home, project) = (dir.path(), dir.path().join("work"));
        let claude = serde_json::json!({
            "mcpServers": {
                "Linear App": {"type": "http", "url": "https://mcp.linear.app/mcp", "headers": {"Authorization": "Bearer abc"}},
                "files": {"command": "npx", "args": ["-y", "files", "--api-key", "k1", "--token=t1", "${ROOT:-/srv}"], "env": {"HOST": "${HOST_NAME}"}},
                "gone": {"type": "sse", "url": "https://x.com/sse?api_key=q1&v=2"},
                "pu": {"command": "/usr/local/bin/pu", "args": ["mcp"]},
            },
            "projects": {project.display().to_string(): {"mcpServers": {"local": {"command": "a"}}}},
        });
        write(home, ".claude.json", &claude.to_string());
        write(
            &project,
            ".mcp.json",
            r#"{"mcpServers": {"shared": {"command": "b"}}}"#,
        );
        write(
            home,
            ".codex/config.toml",
            "[mcp_servers.linear]\nurl = \"https://mcp.linear.app/mcp/\"\nbearer_token_env_var = \"LINEAR\"\n[mcp_servers.files]\ncommand = \"other\"\n",
        );
        write(
            home,
            ".config/opencode/opencode.jsonc",
            "{ // mine\n \"mcp\": {\"oc\": {\"type\": \"local\", \"command\": [\"c\", \"http://x\"], \"environment\": {\"A\": \"{env:HOST_NAME}\"},},},\n}",
        );
        let env = [("HOST_NAME".to_owned(), "here".to_owned())];
        let found = find(home, std::slice::from_ref(&project), &env);
        let names: Vec<_> = found.iter().map(|it| it.tool.name.as_str()).collect();
        assert_eq!(
            names,
            [
                "files",
                "files-2",
                "gone",
                "Linear-App",
                "local",
                "oc",
                "shared"
            ]
        );

        let files = &found[0];
        let Runs::Server {
            args, env: names, ..
        } = &files.tool.runs
        else {
            panic!("{files:?}")
        };
        assert_eq!(
            args,
            &[
                "-y",
                "files",
                "--api-key",
                "${API_KEY}",
                "--token=${TOKEN}",
                "${ROOT}"
            ]
        );
        assert!(names.contains("HOST"));
        let secret = |name: &str| files.secrets[name].expose().to_owned();
        assert_eq!(
            ["API_KEY", "TOKEN", "ROOT", "HOST"].map(secret),
            ["k1", "t1", "/srv", "here"]
        );

        let gone = &found[2];
        assert!(gone.problem.is_some());
        assert!(
            matches!(&gone.tool.runs, Runs::Web { url, .. } if url == "https://x.com/sse?api_key=${API_KEY}&v=2")
        );
        // The same one in two harnesses is one.
        assert_eq!(found[3].from, ["Claude Code", "Codex"]);
        assert_eq!(found[3].secrets["Authorization"].expose(), "Bearer abc");
        assert_eq!(found[5].secrets["A"].expose(), "here");
        assert!(!format!("{found:?}").contains("abc"));

        let has = |harness| -> Vec<_> {
            let all = of(harness, home, &project, &env);
            all.into_iter().map(|tool| tool.name).collect()
        };
        assert_eq!(has(Harness::Codex), ["files", "linear"]);
        assert!(has(Harness::Claude).contains(&"shared".to_owned()));
    }

    #[test]
    fn given_any_name_should_make_one_that_can_be_used() {
        for (name, fits) in [
            ("a b", "a-b"),
            ("__x__y_", "x_y"),
            ("PurePoint", "purepoint-2"),
            ("é", "tool"),
        ] {
            assert_eq!(fitting(name), fits);
        }
        assert_eq!(check_name(&fitting(&"x-".repeat(40))), Ok(()));
    }
}
