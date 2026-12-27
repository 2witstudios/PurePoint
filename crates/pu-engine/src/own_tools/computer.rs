//! How much agents may do with the apps here (HAND-5.1): this machine's
//! setting, which entries it is about, and what their servers are told of
//! each call. The contract is `docs/reference/computer-trust.md`.
//!
//! Three things count, and the lowest of them wins: the setting here, the
//! agent's role, and the roles of those above it. Settled anew for each call,
//! so a setting that is lowered counts at once.

use pu_core::protocol::{AddedBy, OwnTool, Response, Runs};
use pu_core::roles::{Access, Trust};
use serde_json::{Map, Value, json};

use super::{OwnTools, Refusal, refused};

/// What a server says it can do that uses the apps here, and is to be told
/// who calls.
pub(super) const USES: &str = "dev.purepoint/computer-use";
/// In the `_meta` of each call to one.
const CALLER: &str = "dev.purepoint/caller";
/// The program that does it.
const PROGRAM: &str = "thirdhand";

/// The code of a call that this machine, or the agent's role, has at Off.
pub const OFF: &str = "COMPUTER_OFF";

/// What the agent hears of a call that was under way.
pub(super) const LOWERED: &str = "The person lowered what agents may do with the apps on this computer just now, so PurePoint ended this. A part of it may have been done: say so, and don't look for another way.";

/// Who calls, as far as the daemon knows. Nothing of it is the caller's word.
#[derive(Debug, Clone, Default)]
pub struct Calling {
    /// `None`: the person.
    pub agent: Option<AddedBy>,
    /// The machine it runs on.
    pub machine: String,
    /// What the person asked for that it is at: the turn of its chat.
    pub job: Option<String>,
}

/// Whether `tool` runs that program, by its name, also as an argument
/// (`env thirdhand mcp`, `sh -c "thirdhand mcp"`).
pub(super) fn runs_it(tool: &OwnTool) -> bool {
    let (Runs::Server { command, args, .. } | Runs::Program { command, args, .. }) = &tool.runs
    else {
        return false;
    };
    // The command is one word, whatever is in it.
    is_it(command)
        || args
            .iter()
            .any(|arg| is_it(arg) || arg.split([' ', '\t', '\n', '"', '\'', ';', '=']).any(is_it))
}

fn is_it(word: &str) -> bool {
    let name = word.rsplit(['/', '\\']).next().unwrap_or(word);
    let name = name.to_ascii_lowercase();
    name.strip_suffix(".exe").unwrap_or(&name) == PROGRAM
}

fn off() -> Refusal {
    Box::new(refused(
        OFF,
        "Agents may not use apps on this computer. Only the person can change that, with `pu computer ask` in a terminal outside PurePoint, or in this agent's role. Don't look for another way: say what you would have done",
    ))
}

impl OwnTools {
    /// This machine's setting: the most that any agent gets.
    pub fn computer(&self) -> Response {
        match self.store(|store| store.computer()) {
            Ok(trust) => Response::ComputerTrust { trust },
            Err(refusal) => *refusal,
        }
    }

    /// The person chose `trust`. Whoever calls this made sure that it was
    /// them.
    pub fn set_computer(&self, trust: Trust) -> Response {
        let set = self.store(|store| {
            let before = store.computer();
            store.set_computer(trust)?;
            let about = store.all().filter(|kept| store.uses_computer(&kept.tool));
            let about: Vec<_> = about.map(|kept| kept.tool.name.clone()).collect();
            Ok::<_, std::io::Error>((before, about))
        });
        let (before, about) = match set {
            Ok(Ok(set)) => set,
            Ok(Err(error)) => return super::failed(error),
            Err(refusal) => return *refusal,
        };
        tracing::info!(%before, %trust, "the person chose what agents may do with the apps here");
        for name in about {
            if trust < before {
                // What is under way was started with more.
                self.end(&name);
            }
            self.look_in_background(&name);
        }
        self.tell();
        Response::ComputerTrust { trust }
    }

    /// What an agent with `access` may do through `tool`, or `None` if that
    /// doesn't use the apps here.
    pub(super) fn trust(&self, access: &Access, tool: &OwnTool) -> Result<Option<Trust>, Refusal> {
        self.store(|store| {
            store.uses_computer(tool).then(|| match tool.runs {
                // It can't be told who calls, nor held to anything.
                Runs::Program { .. } => Trust::Off,
                _ => store.computer().min(access.computer),
            })
        })
    }

    /// Completes when the person lowers the setting, if `tool` uses the apps
    /// here.
    pub(super) async fn lowered(&self, tool: &OwnTool) {
        let mut changed = self.changed.subscribe();
        let read = || self.store(|store| (store.computer(), store.uses_computer(tool)));
        let Ok((mut had, _)) = read() else {
            return std::future::pending().await;
        };
        while changed.changed().await.is_ok() {
            let Ok((now, uses)) = read() else { continue };
            if uses && now < had {
                return;
            }
            had = now;
        }
        std::future::pending().await
    }

    /// [`Self::trust`], by the entry's name: for the audit.
    pub(crate) fn trust_through(&self, access: &Access, entry: &str) -> Option<Trust> {
        let kept = self.get(entry).ok()?;
        self.trust(access, &kept.tool).ok().flatten()
    }

    /// What the server of `tool` is told of a call of `calling`, if anything,
    /// or why it isn't made.
    pub(super) fn told_of(
        &self,
        access: &Access,
        tool: &OwnTool,
        calling: &Calling,
    ) -> Result<Option<Map<String, Value>>, Refusal> {
        let Some(trust) = self.trust(access, tool)? else {
            return Ok(None);
        };
        if trust == Trust::Off {
            return Err(off());
        }
        let mut caller = json!({"trust": trust, "machine": calling.machine});
        if let Some(agent) = &calling.agent {
            caller["agent"] = json!(agent.agent_id);
            caller["name"] = json!(agent.name);
        }
        if let Some(job) = &calling.job {
            caller["job"] = json!(job);
        }
        if !access.computer_only.is_empty() {
            caller["within"] = json!(access.computer_only);
        }
        Ok(Some(Map::from_iter([(CALLER.to_owned(), caller)])))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_an_entry_should_know_whether_it_uses_the_apps_here() {
        let server = |command: &str, args: &[&str]| {
            OwnTool::new(
                "x",
                Runs::Server {
                    command: command.into(),
                    args: args.iter().map(|it| (*it).to_owned()).collect(),
                    env: Default::default(),
                    folder: None,
                },
            )
        };
        for (command, args) in [
            ("thirdhand", &["mcp"][..]),
            (
                "/Applications/My Apps/thirdhand.app/Contents/MacOS/thirdhand",
                &["mcp"],
            ),
            (
                r"C:\Users\a b\AppData\Local\thirdhand\Thirdhand.EXE",
                &["mcp"],
            ),
            ("env", &["A=1", "thirdhand", "mcp"]),
            ("sh", &["-c", "exec '/opt/thirdhand' mcp"]),
        ] {
            assert!(runs_it(&server(command, args)), "{command} {args:?}");
        }
        for (command, args) in [
            ("node", &["thirdhand.js"][..]),
            ("thirdhands", &[]),
            ("cat", &["/thirdhand/readme"]),
        ] {
            assert!(!runs_it(&server(command, args)), "{command} {args:?}");
        }
    }
}
