//! The person's own tools (TOOL-2): what one is, and what is said of it.
//!
//! An entry belongs to the computer that runs it. No answer holds a secret:
//! entries only name theirs.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use serde_json::Value;

/// The error code for a rule of the person's that was gone already.
pub const RULE_GONE: &str = "RULE_GONE";
/// Between an entry's name and its tool's, in a name an agent sees.
pub const SEPARATOR: &str = "__";
/// The one tool of an entry that is a program.
pub const RUN: &str = "run";
/// The longest an entry's name may be: agents see it before every tool of it.
pub const LONGEST_NAME: usize = 32;
/// The longest a guide may be, in bytes.
pub const LONGEST_GUIDE: usize = 64 * 1024;
/// How long a call may take without a limit of its own, in seconds.
pub const TIME_LIMIT: u32 = 300;
/// The longest limit: past it `pu mcp` is given up on.
pub const LONGEST_TIME_LIMIT: u32 = 3600;

/// A tool of the person's own, as they wrote it down.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct OwnTool {
    pub name: String,
    pub runs: Runs,
    /// Explains it to agents: a skill, in Markdown.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub guide: Option<String>,
    /// Seconds a call may take.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub time_limit: Option<u32>,
    /// Each chat has a copy of its own, for a server that keeps state.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub per_chat: bool,
    /// It uses this computer's own apps, devices or data, so the one of that
    /// name on another computer is another tool.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub bound: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub off: bool,
}

/// What an entry starts or calls. `${NAME}` in arguments, addresses and
/// folders stands for the secret of that name.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "kind", rename_all = "snake_case", deny_unknown_fields)]
pub enum Runs {
    /// An MCP server that is started here and spoken to over its stdin.
    Server {
        command: String,
        #[serde(default)]
        args: Vec<String>,
        /// The names of its own environment variables.
        #[serde(default)]
        env: BTreeSet<String>,
        /// The folder it starts in: the home folder without one.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        folder: Option<String>,
    },
    /// An MCP server at an address.
    Web {
        url: String,
        /// The names of the headers sent with every request.
        #[serde(default)]
        headers: BTreeSet<String>,
    },
    /// A program that is run once for each call.
    Program {
        command: String,
        /// Before those of the call.
        #[serde(default)]
        args: Vec<String>,
        #[serde(default)]
        env: BTreeSet<String>,
    },
}

/// The value of a secret, on its way to the computer that keeps it. It never
/// prints.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(transparent)]
pub struct Secret(String);

impl Secret {
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl std::fmt::Debug for Secret {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("[secret]")
    }
}

/// Values by the names an entry uses.
pub type Secrets = BTreeMap<String, Secret>;

/// Where a secret is fetched from each time its tool starts, for one that
/// PurePoint keeps no value of.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "from", rename_all = "snake_case", deny_unknown_fields)]
pub enum FetchedFrom {
    /// What a command prints. No shell reads it.
    Command {
        /// The program, and its arguments.
        run: Vec<String>,
    },
}

impl FetchedFrom {
    /// Whether it can be kept, or what is wrong with it.
    pub fn check(&self) -> Result<(), String> {
        let Self::Command { run } = self;
        let program = run.first().map(|it| it.trim()).unwrap_or_default();
        if program.is_empty() {
            return Err("say which command prints it".into());
        }
        if run.iter().any(|word| word.contains(['\0', '\r', '\n'])) {
            return Err("a command has no line breaks".into());
        }
        let file = program.rsplit(['/', '\\']).next().unwrap_or_default();
        let file = file.to_ascii_lowercase();
        if file.strip_suffix(".exe").unwrap_or(&file) == "op" {
            return Err(
                "1Password's `op` can't be used yet: it isn't known whether a yes to PurePoint would also count for agents"
                    .into(),
            );
        }
        Ok(())
    }
}

/// An entry and how it is doing.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OwnToolInfo {
    pub tool: OwnTool,
    /// The agent that added it; the person without one.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub added_by: Option<AddedBy>,
    /// Unix seconds.
    #[cfg_attr(feature = "ts", ts(type = "number"))]
    pub added_at: i64,
    pub state: OwnToolState,
    /// Why it doesn't work, for the person.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub problem: Option<String>,
    /// The secrets it uses that nobody has given a value.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub missing: Vec<String>,
    /// Those that are fetched each time it starts, and from where.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub fetched: BTreeMap<String, FetchedFrom>,
    /// Agents can change what it runs, so they can get at its secrets: it is a
    /// shell, or in a folder that they work in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub changeable: bool,
    /// What it had when it was last asked; `None` before that.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub offers: Option<Vec<Offered>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub sign_in: Option<SignIn>,
    /// It uses the apps on this computer, and this is the most that agents
    /// may do with them. `None` for any other tool.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub computer: Option<crate::roles::Trust>,
}

/// The agent that added an entry, by the name it had.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct AddedBy {
    pub agent_id: String,
    pub name: String,
}

/// One tool of an entry, for people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct Offered {
    pub name: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub about: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum OwnToolState {
    Off,
    /// It starts when it is used.
    Ready,
    Starting,
    Running,
    NeedsSignIn,
    Failed,
}

/// How far the person is signed in to a web server.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct SignIn {
    pub state: SignInState,
    /// Unix seconds: when it ends, unless it is renewed by itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "number"))]
    pub until: Option<i64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum SignInState {
    /// The server asks for one, and there is none.
    Needed,
    SignedIn,
    /// It ended and can't be renewed without the person.
    Expired,
}

/// A server that a harness on this computer already has.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct FoundTool {
    /// Its secrets stay where they were found: only their names are here.
    pub tool: OwnTool,
    /// Whose settings it is in: `Claude Code`, `Codex`, `OpenCode`.
    pub from: Vec<String>,
    /// An entry that already is this server.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub already: Option<String>,
    /// Why it can't be brought in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub problem: Option<String>,
}

/// An entry as agents get it: its tools in MCP's own words, under the names
/// that the server gave them.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OwnToolset {
    pub entry: String,
    /// See [`OwnTool::sameness`].
    pub same: String,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub bound: bool,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    #[cfg_attr(feature = "ts", ts(as = "Option<bool>", optional))]
    pub has_guide: bool,
    #[cfg_attr(feature = "ts", ts(type = "Array<Record<string, unknown>>"))]
    pub tools: Vec<Value>,
}

/// One call of an entry's tool.
#[derive(Clone, PartialEq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct OwnToolCall {
    pub entry: String,
    /// As the server named it.
    pub tool: String,
    #[serde(default)]
    #[cfg_attr(feature = "ts", ts(type = "Record<string, unknown>"))]
    pub arguments: serde_json::Map<String, Value>,
    /// The person's answers to what an earlier result asked, in MCP's words,
    /// and the state that came with it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional, type = "Record<string, unknown>"))]
    pub answers: Option<BTreeMap<String, Value>>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub state: Option<String>,
    /// Whether the chat can put a question to the person.
    #[serde(default)]
    pub can_ask: bool,
    /// Which chat calls, for an entry with a copy for each.
    pub chat: String,
    /// Where the caller works, for a program here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub folder: Option<String>,
}

/// A question of a tool's that only the person can answer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
pub struct PersonQuestion {
    /// Names it for as long as the call runs.
    pub id: String,
    /// The entry that asks.
    pub entry: String,
    /// What will happen, in one line.
    pub says: String,
    /// The app it happens in.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub app: Option<String>,
    /// All that will be done, in the tool's words. Only for a daemon that says
    /// it can show it (`Within::plans`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub plan: Vec<String>,
    /// What some of its lines stand for, whole.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(optional = nullable))]
    pub texts: Vec<PlanText>,
    /// Whether it can be allowed for the whole job.
    pub for_job: bool,
    /// What “Always” and “Never” would be about, where the person can say
    /// them. Only at the machine whose apps they are: it never leaves it.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub lasting: Option<Lasting>,
    /// What the tool says it is about, whoever asks. It stays here too.
    #[serde(skip)]
    #[cfg_attr(feature = "ts", ts(skip))]
    pub rule: Option<crate::roles::About>,
}

/// A long text that one line of a plan is about.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct PlanText {
    /// From 1.
    pub line: u32,
    pub text: String,
}

/// A rule that the person can make of their answer, and for whom.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lasting {
    pub about: crate::roles::About,
    pub said_of: crate::roles::SaidOf,
    /// Whether it can be allowed for good too, and not only refused.
    pub always: bool,
}

/// What came of a [`PersonQuestion`]. All but the first three mean no.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PersonAnswer {
    Once,
    Job,
    /// Now, and from now on.
    Always,
    No,
    /// Not now, and never.
    Never,
    /// Nobody answered in time.
    Timeout,
    /// The turn it was asked in is over.
    Withdrawn,
    /// There is no chat to ask in.
    Nobody,
    /// It brings a plan, which can't be shown where the chat is.
    NoPlan,
}

/// What the daemon beside a chat sends back on an [`OwnToolCall`] to another
/// machine, once its person has answered. No request: nothing else takes it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PersonAnswered {
    /// [`PersonQuestion::id`].
    pub person_question: String,
    pub answer: PersonAnswer,
}

/// What that daemon sends back for a question that the person's phone signs
/// (`OwnToolSigns`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct PhoneAnswered {
    /// The question's own `id`.
    pub phone_question: String,
    pub said: PhoneSaid,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PhoneSaid {
    /// With the ID of the phone's key. The tool checks the signature.
    Yes {
        allow: String,
        key: String,
        signature: String,
    },
    No,
    Nobody,
}

/// Without what it says: arguments and answers may hold anything.
impl std::fmt::Debug for OwnToolCall {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OwnToolCall")
            .field("entry", &self.entry)
            .field("tool", &self.tool)
            .finish_non_exhaustive()
    }
}

impl OwnTool {
    pub fn new(name: impl Into<String>, runs: Runs) -> Self {
        Self {
            name: name.into(),
            runs,
            guide: None,
            time_limit: None,
            per_chat: false,
            bound: false,
            off: false,
        }
    }

    /// Whether it can be kept, or what is wrong with it.
    pub fn check(&self) -> Result<(), String> {
        check_name(&self.name)?;
        let filled = |what: &str, text: &str| match text.trim() {
            "" => Err(format!("`{}` has no {what}", self.name)),
            _ => Ok(()),
        };
        match &self.runs {
            Runs::Server { command, env, .. } | Runs::Program { command, env, .. } => {
                filled("command", command)?;
                for name in env {
                    let plain = |c: char| !c.is_control() && !c.is_whitespace() && c != '=';
                    if name.is_empty() || !name.chars().all(plain) {
                        return Err(format!("`{name}` can't be an environment variable's name"));
                    }
                    // Who a process stands for is the daemon's to say.
                    if name.to_ascii_uppercase().starts_with("PU_") {
                        return Err(format!("`{name}` is PurePoint's own"));
                    }
                }
            }
            Runs::Web { url, headers } => {
                check_url(url)?;
                for name in headers {
                    let plain =
                        |c: char| c.is_ascii_alphanumeric() || "!#$%&'*+-.^_`|~".contains(c);
                    if name.is_empty() || !name.chars().all(plain) {
                        return Err(format!("`{name}` can't be a header's name"));
                    }
                }
            }
        }
        if self
            .guide
            .as_ref()
            .is_some_and(|it| it.len() > LONGEST_GUIDE)
        {
            return Err(format!(
                "its guide is longer than {} KB",
                LONGEST_GUIDE / 1024
            ));
        }
        let limit = self.time_limit.unwrap_or(TIME_LIMIT);
        if !(1..=LONGEST_TIME_LIMIT).contains(&limit) {
            return Err(format!(
                "a time limit is from 1 to {LONGEST_TIME_LIMIT} seconds"
            ));
        }
        Ok(())
    }

    /// Every secret it uses: its variables or headers, and each `${NAME}`.
    pub fn uses(&self) -> BTreeSet<String> {
        let (named, texts): (_, Vec<&String>) = match &self.runs {
            Runs::Server {
                command,
                args,
                env,
                folder,
            } => (env, args.iter().chain([command]).chain(folder).collect()),
            Runs::Program { command, args, env } => (env, args.iter().chain([command]).collect()),
            Runs::Web { url, headers } => (headers, vec![url]),
        };
        let mut uses = named.clone();
        uses.extend(texts.into_iter().flat_map(|text| references(text)));
        uses
    }

    /// Whether the secret `name` may be fetched as it starts. Not one in an
    /// address: a sign-in is good for one address, which has to be known.
    pub fn may_fetch(&self, name: &str) -> bool {
        let in_address = match &self.runs {
            Runs::Web { url, .. } => references(url).any(|it| it == name),
            Runs::Server { .. } | Runs::Program { .. } => false,
        };
        !in_address && self.uses().contains(name)
    }

    /// Whether both are the same server or program, whatever they are called.
    pub fn is_same_as(&self, other: &Self) -> bool {
        self.runs.same() == other.runs.same()
    }

    /// Two that are the same server or program have the same, on any
    /// computer. It tells nothing else.
    pub fn sameness(&self) -> String {
        digest(&format!("{:?}", self.runs.same()))
    }
}

impl Runs {
    /// What makes it the server or program that it is.
    fn same(&self) -> (bool, &str, &[String]) {
        match self {
            Self::Web { url, .. } => (true, url.trim_end_matches('/'), &[]),
            Self::Server { command, args, .. } | Self::Program { command, args, .. } => {
                (false, command, args)
            }
        }
    }
}

/// Stands for `text` where that is too long or not to be told: 24 letters and
/// digits, the same in every version.
pub fn digest(text: &str) -> String {
    use sha2::Digest as _;
    let digest = sha2::Sha256::digest(text);
    digest[..12].iter().map(|b| format!("{b:02x}")).collect()
}

/// Whether a tool can be called `name`: letters, digits, `-` and single `_`.
pub fn check_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '-' | '_');
    let fits = !name.is_empty()
        && name.len() <= LONGEST_NAME
        && name.chars().all(plain)
        && name.starts_with(|c: char| c.is_ascii_alphanumeric())
        // `a_` + `__` + `b` would also read as `a` + `__` + `_b`.
        && !name.ends_with('_')
        && !name.contains(SEPARATOR);
    if !fits {
        return Err(format!(
            "`{name}` can't be a tool's name: use up to {LONGEST_NAME} letters, digits, `-` and single `_`"
        ));
    }
    if key(name) == "purepoint" {
        return Err("PurePoint's own tools have that name".into());
    }
    Ok(())
}

/// `name` as harnesses tell names apart: two of the same key clash in one of
/// them.
pub fn key(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}

fn check_url(url: &str) -> Result<(), String> {
    let rest = ["https://", "http://"]
        .iter()
        .find_map(|scheme| url.strip_prefix(scheme))
        .ok_or_else(|| format!("`{url}` is not a web address: it begins with https://"))?;
    let host = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if host.is_empty() || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(format!("`{url}` is not a web address"));
    }
    // It would be shown with the address.
    if host.contains('@') {
        return Err("put the sign-in in a header, not in the address".into());
    }
    let name = host.rsplit_once(':').map_or(host, |(name, _)| name);
    let local = matches!(name, "localhost" | "127.0.0.1" | "[::1]") || name.ends_with(".localhost");
    if url.starts_with("http://") && !local {
        return Err(format!(
            "`{url}` isn't encrypted, so what agents send it could be read on the way: use https://"
        ));
    }
    Ok(())
}

/// The `${NAME}`s in `text`.
fn references(text: &str) -> impl Iterator<Item = String> {
    text.split("${")
        .skip(1)
        .filter_map(|rest| rest.split_once('}'))
        .map(|(name, _)| name.to_owned())
        .filter(|name| !name.is_empty())
}

/// `text` with the value of each `${NAME}`, or the first name without one.
pub fn fill(text: &str, secrets: &Secrets) -> Result<String, String> {
    let mut filled = String::new();
    let mut rest = text;
    while let Some((before, after)) = rest.split_once("${") {
        filled.push_str(before);
        match after.split_once('}').filter(|(name, _)| !name.is_empty()) {
            Some((name, after)) => {
                let value = secrets.get(name).ok_or_else(|| name.to_owned())?;
                filled.push_str(value.expose());
                rest = after;
            }
            None => {
                filled.push_str("${");
                rest = after;
            }
        }
    }
    filled.push_str(rest);
    Ok(filled)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn server(command: &str, args: &[&str]) -> Runs {
        Runs::Server {
            command: command.into(),
            args: args.iter().map(|arg| (*arg).into()).collect(),
            env: BTreeSet::new(),
            folder: None,
        }
    }

    fn web(url: &str) -> OwnTool {
        OwnTool::new(
            "web",
            Runs::Web {
                url: url.into(),
                headers: BTreeSet::new(),
            },
        )
    }

    #[test]
    fn given_a_name_should_take_only_what_no_harness_mistakes() {
        for good in ["linear", "my-tool", "a_b", "X1"] {
            assert_eq!(check_name(good), Ok(()), "{good}");
        }
        let long = "x".repeat(LONGEST_NAME + 1);
        for bad in [
            "",
            "a__b",
            "a_",
            "_a",
            "-a",
            "a b",
            "a/b",
            "é",
            "PurePoint",
            &long,
        ] {
            assert!(check_name(bad).is_err(), "{bad}");
        }
        assert_eq!(key("My_Tool"), key("my-tool"));
    }

    #[test]
    fn given_an_address_should_refuse_one_that_leaks() {
        for good in [
            "https://mcp.linear.app/mcp",
            "http://localhost:3000/mcp",
            "http://127.0.0.1:1",
            "http://[::1]:80/",
        ] {
            assert_eq!(web(good).check(), Ok(()), "{good}");
        }
        for bad in [
            "mcp.linear.app",
            "http://example.com/mcp",
            "http://localhost.example.com/",
            "https://me:pw@example.com/",
            "https://",
            "https://a b/",
            "file:///etc/passwd",
        ] {
            assert!(web(bad).check().is_err(), "{bad}");
        }
    }

    #[test]
    fn given_what_it_runs_should_name_its_secrets_and_fill_them_in() {
        let mut tool = OwnTool::new("t", server("run", &["--key=${KEY}", "${", "$HOME", "${}"]));
        let Runs::Server { env, .. } = &mut tool.runs else {
            unreachable!()
        };
        env.insert("TOKEN".into());
        assert_eq!(tool.uses(), ["KEY", "TOKEN"].map(String::from).into());
        let secrets = Secrets::from([("KEY".into(), Secret::new("a${b}"))]);
        // A value is never read for more names.
        assert_eq!(fill("x=${KEY}/${", &secrets).unwrap(), "x=a${b}/${");
        assert_eq!(fill("${OTHER}", &secrets), Err("OTHER".into()));
        assert_eq!(format!("{secrets:?}"), "{\"KEY\": [secret]}");
    }

    #[test]
    fn given_an_entry_should_say_what_is_wrong_with_it() {
        let mut tool = OwnTool::new("t", server("run", &[]));
        assert_eq!(tool.check(), Ok(()));
        for (limit, fits) in [(0, false), (1, true), (3600, true), (3601, false)] {
            tool.time_limit = Some(limit);
            assert_eq!(tool.check().is_ok(), fits, "{limit}");
        }
        tool.time_limit = None;
        tool.runs = Runs::Program {
            command: "x".into(),
            args: vec![],
            env: ["pu_agent_id".to_owned()].into(),
        };
        assert!(tool.check().unwrap_err().contains("PurePoint's own"));
        tool.runs = server(" ", &[]);
        assert!(tool.check().is_err());
    }

    #[test]
    fn given_two_entries_should_tell_the_same_server() {
        let one = OwnTool::new("a", server("npx", &["-y", "linear"]));
        assert!(one.is_same_as(&OwnTool::new("b", server("npx", &["-y", "linear"]))));
        assert!(!one.is_same_as(&OwnTool::new("a", server("npx", &["-y", "other"]))));
        assert!(web("https://a.com/mcp").is_same_as(&web("https://a.com/mcp/")));
        assert!(!web("https://a.com/mcp").is_same_as(&one));
    }
}
