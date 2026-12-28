//! The tools the person added for every agent, on every machine (TOOL-2, TOOL-6).

use std::collections::BTreeSet;
use std::path::Path;
use std::time::Duration;

use pu_core::protocol::own_tools::key;
use pu_core::protocol::{
    FoundTool, OwnTool, OwnToolInfo, Request, Response, Runs, Secret, Secrets,
};
use pu_transport::sign_in::Return;
use rmcp::schemars::JsonSchema;

use super::agent::unexpected;
use crate::machines::{Machine, Reach, Unanswered, ask_all, covered};
use crate::{Daemon, Error, Notes};

/// How long the other machines have to answer.
const OTHERS: Duration = Duration::from_secs(5);

#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Deserialize, JsonSchema)]
#[schemars(crate = "rmcp::schemars")]
#[serde(rename_all = "snake_case")]
pub enum Is {
    /// An MCP server that is started with `command`.
    Server,
    /// An MCP server at `url`.
    Web,
    /// Any program: agents get one tool that runs it with their arguments.
    Program,
}

impl Is {
    pub fn of(runs: &Runs) -> Self {
        match runs {
            Runs::Server { .. } => Self::Server,
            Runs::Web { .. } => Self::Web,
            Runs::Program { .. } => Self::Program,
        }
    }

    pub fn name(self) -> &'static str {
        match self {
            Self::Server => "server",
            Self::Web => "web",
            Self::Program => "program",
        }
    }
}

/// What a tool is to be: what isn't said stays as it was.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Setup {
    pub is: Option<Is>,
    pub command: Option<String>,
    pub args: Option<Vec<String>>,
    pub url: Option<String>,
    /// The names of its environment variables or headers.
    pub secrets: Option<BTreeSet<String>>,
    /// An empty one takes the guide away.
    pub guide: Option<String>,
    pub time_limit: Option<u32>,
    pub per_chat: Option<bool>,
    pub bound: Option<bool>,
    pub new_name: Option<String>,
}

fn wrong(message: &str) -> Error {
    Error::Refused {
        code: "INVALID_ARGUMENT",
        message: message.into(),
        command_hint: "",
    }
}

impl Setup {
    pub fn is_empty(&self) -> bool {
        *self == Self::default()
    }

    /// A new tool called `name`.
    pub fn create(self, name: String) -> Result<OwnTool, Error> {
        if self.new_name.is_some() {
            return Err(wrong("a new tool has one name"));
        }
        let runs = self
            .runs(None)?
            .ok_or_else(|| wrong("say what it is: a server, web or program"))?;
        let mut tool = OwnTool::new(name, runs);
        self.apply(&mut tool);
        Ok(tool)
    }

    /// `tool` with what this says.
    pub fn change(mut self, mut tool: OwnTool) -> Result<OwnTool, Error> {
        if let Some(name) = self.new_name.take() {
            tool.name = name;
        }
        if let Some(runs) = self.runs(Some(&tool.runs))? {
            tool.runs = runs;
        }
        self.apply(&mut tool);
        Ok(tool)
    }

    fn apply(self, tool: &mut OwnTool) {
        if let Some(guide) = self.guide {
            tool.guide = Some(guide).filter(|guide| !guide.trim().is_empty());
        }
        tool.time_limit = self.time_limit.or(tool.time_limit);
        tool.per_chat = self.per_chat.unwrap_or(tool.per_chat);
        tool.bound = self.bound.unwrap_or(tool.bound);
    }

    /// What it runs, after it ran `before`: `None` when nothing is said of
    /// that.
    fn runs(&self, before: Option<&Runs>) -> Result<Option<Runs>, Error> {
        let says = self.is.is_some()
            || self.command.is_some()
            || self.args.is_some()
            || self.url.is_some()
            || self.secrets.is_some();
        if !says {
            return Ok(None);
        }
        let guess = || match (&self.url, &self.command) {
            (Some(_), None) => Some(Is::Web),
            _ => None,
        };
        let is = self
            .is
            .or(before.map(Is::of))
            .or_else(guess)
            .ok_or_else(|| wrong("say what it is: a server, web or program"))?;
        // Kept only where they mean the same: a header is no variable.
        let had = before.filter(|before| (Is::of(before) == Is::Web) == (is == Is::Web));
        if is == Is::Web {
            if self.command.is_some() || self.args.is_some() {
                return Err(wrong("a server on the web has an address, and no command"));
            }
            let (url, headers) = match had {
                Some(Runs::Web { url, headers }) => (Some(url), headers.clone()),
                _ => (None, BTreeSet::new()),
            };
            let url = self.url.as_ref().or(url);
            return Ok(Some(Runs::Web {
                url: url
                    .ok_or_else(|| wrong("a server on the web needs its address"))?
                    .clone(),
                headers: self.secrets.clone().unwrap_or(headers),
            }));
        }
        if self.url.is_some() {
            return Err(wrong("only a server on the web has an address"));
        }
        let (command, args, env, folder) = match had {
            Some(Runs::Server {
                command,
                args,
                env,
                folder,
            }) => (Some(command), args.clone(), env.clone(), folder.clone()),
            Some(Runs::Program { command, args, env }) => {
                (Some(command), args.clone(), env.clone(), None)
            }
            _ => (None, Vec::new(), BTreeSet::new(), None),
        };
        let command = self.command.as_ref().or(command);
        let command = command.ok_or_else(|| wrong("it needs a command"))?.clone();
        let args = self.args.clone().unwrap_or(args);
        let env = self.secrets.clone().unwrap_or(env);
        Ok(Some(match is {
            Is::Program => Runs::Program { command, args, env },
            _ => Runs::Server {
                command,
                args,
                env,
                folder,
            },
        }))
    }
}

/// Every tool on the machines that `reach` covers, and the machines that
/// didn't say.
pub async fn list(
    socket: &Path,
    reach: &Reach,
) -> Result<(Vec<(Machine, OwnToolInfo)>, Vec<Unanswered>), Error> {
    let all = covered(socket, reach).await?;
    let ask = |machine: Machine| async move {
        match machine
            .daemon
            .ask(&Request::OwnToolList { after: None })
            .await?
        {
            Response::OwnTools { tools, .. } => Ok(tools),
            other => Err(unexpected("the person's tools", &other)),
        }
    };
    let (answers, unanswered) = ask_all(&all.machines, OTHERS, ask).await?;
    let on = |(machine, tools): (Machine, Vec<OwnToolInfo>)| {
        tools.into_iter().map(move |tool| (machine.clone(), tool))
    };
    Ok((answers.into_iter().flat_map(on).collect(), unanswered))
}

/// The tool called `name`, on the only machine of `reach` that has one.
pub async fn find(
    socket: &Path,
    reach: &Reach,
    name: &str,
) -> Result<(Machine, OwnToolInfo), Error> {
    let (tools, unanswered) = list(socket, reach).await?;
    let mut found: Vec<_> = tools
        .into_iter()
        .filter(|(_, info)| key(&info.tool.name) == key(name))
        .collect();
    if found.len() == 1 {
        return Ok(found.remove(0));
    }
    let (code, message) = if found.is_empty() {
        let mut message = format!("there is no tool called {name}");
        for machine in &unanswered {
            message.push_str(&format!("\n  {}", machine.line()));
        }
        ("TOOL_NOT_FOUND", message)
    } else {
        let names: Vec<_> = found
            .iter()
            .map(|(machine, _)| machine.name.as_str())
            .collect();
        let names = names.join(", ");
        (
            "SEVERAL_MACHINES",
            format!("several machines have a tool called {name}: {names}"),
        )
    };
    Err(Error::Refused {
        code,
        message,
        command_hint: match code {
            "SEVERAL_MACHINES" => ". Say which with `--machine`.",
            _ => "",
        },
    })
}

/// Keep the new `tool`. Without a machine named by `reach`, a server on the
/// web goes to the hub, which is on when others aren't and is as good for
/// every machine; if that doesn't take it, and for all else, to this one.
pub async fn add(
    socket: &Path,
    reach: &Reach,
    tool: OwnTool,
    secrets: Secrets,
    note: Notes<'_>,
) -> Result<(Machine, OwnToolInfo), Error> {
    let all = covered(socket, reach).await?;
    let first = &all.machines[0];
    let is_web = matches!(tool.runs, Runs::Web { .. });
    let hub = all.hub.as_ref().filter(|_| is_web && all.several());
    let hub = hub.and_then(|hub| {
        let mut others = all.machines.iter().filter(|it| !it.local);
        others.find(|it| it.member_id.as_ref() == Some(hub))
    });
    let request = Request::OwnToolSave {
        tool,
        secrets,
        change: None,
    };
    if let Some(hub) = hub {
        match hub.within(OTHERS * 2).daemon.ask(&request).await {
            Ok(saved) => return Ok((hub.clone(), info(saved)?)),
            Err(Error::DaemonError { code, .. }) if not_there(&code) => note(&format!(
                "note: it is on this machine, because {} doesn't take it ({code})",
                hub.name
            )),
            Err(error) => return Err(error),
        }
    }
    Ok((first.clone(), info(first.daemon.ask(&request).await?)?))
}

/// Whether a refusal with this code is of the machine and not of the tool.
/// After any other, the tool may be there.
fn not_there(code: &str) -> bool {
    matches!(
        code,
        "not_granted" | "PEER_UNREACHABLE" | "PEER_VERSION" | "PEER_BUSY" | "PARSE_ERROR"
    )
}

/// What Claude Code, Codex and OpenCode have on `daemon`'s machine.
pub async fn harnesses_have(daemon: &Daemon) -> Result<Vec<FoundTool>, Error> {
    match daemon.ask(&Request::OwnToolsFind).await? {
        Response::OwnToolsFound { found } => Ok(found),
        other => Err(unexpected("what there is", &other)),
    }
}

/// A sign-in that waits for the person.
pub struct SignIn {
    /// Where they sign in.
    pub url: String,
    back: Return,
    daemon: Daemon,
    name: String,
}

impl SignIn {
    /// Begin a sign-in to `name`, which `daemon` has. The person's browser
    /// comes back to this process, which is on their machine.
    pub async fn begin(daemon: Daemon, name: String) -> Result<Self, Error> {
        let back = Return::open().await?;
        let request = Request::OwnToolSignIn {
            name: name.clone(),
            return_to: back.address(),
        };
        match daemon.ask(&request).await? {
            Response::OwnToolSignInAt { url } => Ok(Self {
                url,
                back,
                daemon,
                name,
            }),
            other => Err(unexpected("where to sign in", &other)),
        }
    }

    /// Open the page in the person's browser. The daemon has checked that it
    /// is a web address.
    pub fn show(&self) -> bool {
        let (program, before): (_, &[&str]) = if cfg!(target_os = "macos") {
            ("open", &[])
        } else if cfg!(windows) {
            // `start` would read the address as a command.
            ("rundll32", &["url.dll,FileProtocolHandler"])
        } else {
            ("xdg-open", &[])
        };
        pu_core::process::command(program)
            .args(before)
            .arg(&self.url)
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|status| status.success())
    }

    /// Wait until they have signed in, and hand that to the daemon.
    pub async fn done(self) -> Result<(), Error> {
        let went = self.back.wait().await?;
        let request = Request::OwnToolSignedIn {
            name: self.name,
            address: Secret::new(went),
        };
        self.daemon.ask(&request).await?;
        Ok(())
    }
}

/// The tool that an answer is about.
pub fn info(answer: Response) -> Result<OwnToolInfo, Error> {
    match crate::client::accepted(answer)? {
        Response::OwnTool { tool } => Ok(*tool),
        other => Err(unexpected("the tool", &other)),
    }
}

/// What the person has to do before it works.
pub fn needs(info: &OwnToolInfo) -> Option<String> {
    use pu_core::protocol::OwnToolState;
    if info.tool.off {
        return None;
    }
    if !info.missing.is_empty() {
        let names = info.missing.join(", ");
        return Some(format!("a value for {names}"));
    }
    if info.state == OwnToolState::NeedsSignIn {
        return Some("the person to sign in".into());
    }
    if info.computer == Some(pu_core::roles::Trust::Off) {
        return Some(
            "the person to let agents use apps on that computer (in PurePoint's Settings › Computer use there)".into(),
        );
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    fn setup(url: Option<&str>, command: Option<&str>) -> Setup {
        Setup {
            url: url.map(str::to_owned),
            command: command.map(str::to_owned),
            ..Setup::default()
        }
    }

    #[test]
    fn given_part_of_a_setup_should_keep_the_rest() {
        let names = |names: &[&str]| -> BTreeSet<String> {
            names.iter().map(ToString::to_string).collect()
        };
        let mut first = setup(None, Some("npx"));
        first.is = Some(Is::Server);
        first.args = Some(vec!["-y".into(), "linear".into()]);
        first.secrets = Some(names(&["KEY"]));
        first.guide = Some("Use it.".into());
        let tool = first.create("linear".into()).unwrap();

        let more = Setup {
            time_limit: Some(9),
            new_name: Some("lin".into()),
            ..Setup::default()
        };
        let changed = more.change(tool.clone()).unwrap();
        assert_eq!(
            (changed.name.as_str(), changed.time_limit),
            ("lin", Some(9))
        );
        assert_eq!(changed.runs, tool.runs);
        assert_eq!(changed.guide, tool.guide);

        let other = setup(None, Some("bunx")).change(tool.clone()).unwrap();
        let Runs::Server {
            command, args, env, ..
        } = &other.runs
        else {
            panic!("{other:?}");
        };
        assert_eq!((command.as_str(), args.len()), ("bunx", 2));
        assert_eq!(*env, names(&["KEY"]));

        // Its variables are no headers.
        let mut web = setup(Some("https://a.com/mcp"), None);
        web.is = Some(Is::Web);
        let web = web.change(tool.clone()).unwrap();
        assert!(matches!(web.runs, Runs::Web { headers, .. } if headers.is_empty()));

        let bare = Setup {
            guide: Some(" ".into()),
            ..Setup::default()
        };
        assert_eq!(bare.change(tool).unwrap().guide, None);
    }

    #[test]
    fn given_a_setup_that_makes_no_sense_should_say_why() {
        for (setup, why) in [
            (Setup::default(), "say what it is"),
            (setup(None, Some("npx")), "say what it is"),
            (setup(Some("https://a.com"), Some("npx")), "say what it is"),
            (
                Setup {
                    is: Some(Is::Web),
                    ..setup(None, None)
                },
                "needs its address",
            ),
            (
                Setup {
                    is: Some(Is::Program),
                    ..setup(Some("https://a.com"), Some("npx"))
                },
                "only a server on the web",
            ),
        ] {
            let error = setup.create("x".into()).unwrap_err().to_string();
            assert!(error.contains(why), "{error}");
        }
        assert!(
            setup(Some("https://a.com"), None)
                .create("x".into())
                .is_ok()
        );
    }
}
