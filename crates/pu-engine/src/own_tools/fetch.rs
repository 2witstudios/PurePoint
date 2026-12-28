//! Secrets that a command of the person's prints (HAND-5.9), such as
//! `pass show mail/key`. It is run each time their tool starts. What it
//! prints is written nowhere, and no message quotes it.

use std::time::Duration;

use pu_core::protocol::own_tools::Secrets;
use pu_core::protocol::{FetchedFrom, OwnTool, Response, Runs, Secret};
use tokio::io::AsyncReadExt as _;

use super::keys::{Shut, What};
use super::store::{LONGEST_SECRET, Store};
use super::{CHANGED, INVALID, OwnTools, expand, refused, spawn};
use crate::chat::{AgentStream, end_with_descendants};

/// How long a command may take: the person may have to unlock something.
const WITHIN: Duration = Duration::from_secs(30);

/// How much longer its output is read once it has ended.
const LEFT_OPEN: Duration = Duration::from_millis(500);

/// Why a tool has no secrets to start with.
pub(super) enum Without {
    /// It is something else by now.
    Changed,
    /// Nobody has given these a value.
    Missing(Vec<String>),
    /// What was saved of these is gone, or is something else.
    TypeAgain(Vec<String>),
    /// This is wrong with a command.
    Failed(String),
}

impl OwnTools {
    /// Have the entry `name` fetch `secret` from `from`, or no longer.
    pub async fn fetch(
        &self,
        name: &str,
        runs: &Runs,
        secret: &str,
        from: Option<FetchedFrom>,
    ) -> Response {
        if let Some(Err(why)) = from.as_ref().map(FetchedFrom::check) {
            return refused(INVALID, why);
        }
        let _turn = self.changing.lock().await;
        self.move_in().await;
        let before = match self.get(name) {
            Ok(kept) => kept,
            Err(refusal) => return *refusal,
        };
        // An agent may have changed it since the person saw it.
        if before.tool.runs != *runs {
            return refused("TOOL_CHANGED", format!("`{name}`: {CHANGED}"));
        }
        if !before.tool.may_fetch(secret) {
            let why = match before.tool.uses().contains(secret) {
                true => format!("`{secret}` is part of an address, so it needs a value of its own"),
                false => format!("`{name}` doesn't use a secret called `{secret}`"),
            };
            return refused(INVALID, why);
        }
        let mut kept = before.clone();
        let now = from.is_some().then_some(secret);
        match from {
            Some(from) => kept.fetched.insert(secret.to_owned(), from),
            None => kept.fetched.remove(secret),
        };
        let put = self.put_with(kept, Secrets::new(), Some(before), now);
        if let Err(refusal) = put.await {
            return *refusal;
        }
        self.end(name);
        self.tell();
        self.look_in_background(name);
        self.answer(name)
    }

    /// The secrets that `tool` starts with: those in the store, and what its
    /// commands print now.
    pub(super) async fn given(&self, tool: &OwnTool) -> Result<Secrets, Without> {
        let uses = tool.uses();
        if self.store(|store| store.is_old()).unwrap_or_default() {
            let _turn = self.changing.lock().await;
            self.move_in().await;
        }
        // What `tool` was has no claim to them.
        let now = |store: &mut Store| {
            let kept = store.get(&tool.name)?;
            let same = kept.tool.runs == tool.runs && kept.tool.off == tool.off;
            same.then(|| {
                let missing = store.missing(tool);
                let waits = store.waits(&tool.name);
                let mut held = store.held(&tool.name).values;
                held.retain(|name, _| uses.contains(name));
                (held, store.fetched(&tool.name), missing, waits)
            })
        };
        let unreadable = |_| Without::Failed("its settings can't be read".into());
        let (before, read) = loop {
            let before = self.store(now).map_err(unreadable)?;
            let Some((held, ..)) = &before else {
                return Err(Without::Changed);
            };
            let read = self.keys.values(tool, held).await;
            // What was read may have been deleted meanwhile, for a newer one.
            if self.store(now).map_err(unreadable)? == before {
                break (before, read);
            }
        };
        let (held, fetched, missing, waits) = before.clone().ok_or(Without::Changed)?;
        if !missing.is_empty() {
            return Err(Without::Missing(missing));
        }
        if let Some(what) = waits.what(tool) {
            return Err(Without::Failed(self.why_waits(&tool.name).says(&what)));
        }
        let failed =
            |why: Shut, names: Vec<String>| Without::Failed(why.says(&What::of(tool, names)));
        let (mut secrets, again) = read.map_err(|why| failed(why, held.into_keys().collect()))?;
        if !again.is_empty() {
            return Err(Without::TypeAgain(again));
        }
        if !fetched.is_empty() {
            // Without the names of any secret: nothing has a value yet.
            let env = self.env(tool, &Secrets::new(), None).await;
            let all = fetched
                .iter()
                .map(|(name, from)| self.printed(name, from, &env));
            let all = futures_util::future::try_join_all(all).await;
            secrets.extend(all.map_err(Without::Failed)?);
        }
        // The person may have waited at a question, and changed it meanwhile.
        match self.store(now).map_err(unreadable)? == before {
            true => Ok(secrets),
            false => Err(Without::Changed),
        }
    }

    /// The secret `name`, as its command prints it.
    async fn printed(
        &self,
        name: &str,
        from: &FetchedFrom,
        env: &[(String, String)],
    ) -> Result<(String, Secret), String> {
        let FetchedFrom::Command { run } = from;
        let printed = tokio::time::timeout(WITHIN, self.output(run, env)).await;
        let printed = match printed {
            Ok(printed) => printed,
            Err(_) => Err(format!("it took longer than {} s", WITHIN.as_secs())),
        };
        match printed.and_then(|bytes| one_line(&bytes)) {
            Ok(value) => Ok((name.to_owned(), Secret::new(value))),
            Err(why) => Err(format!(
                "`{name}` couldn't be fetched with `{}`: {why}",
                run.first().map(String::as_str).unwrap_or_default()
            )),
        }
    }

    /// All that `run` prints. It ends when this is dropped.
    async fn output(&self, run: &[String], env: &[(String, String)]) -> Result<Vec<u8>, String> {
        let (command, args) = run.split_first().ok_or("there is none")?;
        // As the person's shell has it, for `cat ~/.mail-key`.
        let homely = |arg: &String| match arg.starts_with("~/") || arg.starts_with("~\\") {
            true => expand(arg, &self.home).display().to_string(),
            false => arg.clone(),
        };
        let args: Vec<_> = args.iter().map(homely).collect();
        let (mut child, containment) = spawn(command, &args, env, &self.home, AgentStream::Null)?;
        let pid = child.id().unwrap_or(0);
        let mut output = child.stdout.take().expect("piped");
        let mut errors = child.stderr.take().expect("piped");
        let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
        let (ended, exit) = tokio::sync::oneshot::channel();
        let closing = self.tasks.closing.clone();
        // Its own task, so that it is ended and waited for however this stops.
        self.tasks.tracker.spawn(async move {
            tokio::select! {
                status = child.wait() => {
                    let _ = ended.send(status);
                }
                _ = stopped => {}
                () = closing.cancelled() => {}
            }
            end_with_descendants(&mut child, pid).await;
            drop((containment, child));
        });
        // Its errors are read so that it doesn't wait. They may quote the secret.
        let mut nowhere = tokio::io::sink();
        let mut errors = std::pin::pin!(tokio::io::copy(&mut errors, &mut nowhere));
        let mut exit = std::pin::pin!(exit);
        let (mut printed, mut goes_on, mut errs) = (Vec::new(), true, true);
        let status = loop {
            tokio::select! {
                read = output.read_buf(&mut printed), if goes_on => goes_on = matches!(read, Ok(1..)),
                _ = &mut errors, if errs => errs = false,
                status = &mut exit => break status,
            }
            if printed.len() > LONGEST_SECRET + 2 {
                return Ok(printed);
            }
        };
        // Something it left running, such as `gpg-agent`, may hold it open.
        let rest = async {
            while printed.len() <= LONGEST_SECRET + 2
                && matches!(output.read_buf(&mut printed).await, Ok(1..))
            {}
        };
        let _ = tokio::time::timeout(LEFT_OPEN, rest).await;
        drop(stop);
        match status {
            Ok(Ok(status)) if status.success() => Ok(printed),
            Ok(Ok(status)) => Err(match status.code() {
                Some(code) => format!(
                    "it failed with exit code {code}. Run it in a terminal outside PurePoint on this computer to see why"
                ),
                None => "it was ended by a signal".into(),
            }),
            _ => Err("it didn't end as it should".into()),
        }
    }
}

/// `bytes` as a secret: one line, without its end.
fn one_line(bytes: &[u8]) -> Result<String, String> {
    let text = std::str::from_utf8(bytes).map_err(|_| "what it printed is not text".to_owned())?;
    let line = text.strip_suffix('\n').unwrap_or(text);
    let line = line.strip_suffix('\r').unwrap_or(line);
    match line {
        "" => Err("it printed nothing".into()),
        _ if line.len() > LONGEST_SECRET => Err("it printed too much for a secret".into()),
        _ if line.contains(['\0', '\r', '\n']) => {
            Err("it printed more than one line, and a secret is one".into())
        }
        _ => Ok(line.to_owned()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_what_a_command_printed_should_take_one_line_and_never_quote_it() {
        for (printed, is) in [
            ("key\n", Some("key")),
            ("key\r\n", Some("key")),
            (" key ", Some(" key ")),
            ("", None),
            ("\n", None),
            ("key\nuser: me\n", None),
            ("k\0y", None),
        ] {
            let read = one_line(printed.as_bytes());
            assert_eq!(read.as_deref().ok(), is, "{printed:?}");
            assert!(!read.is_err_and(|why| why.contains("key")), "{printed:?}");
        }
        assert!(one_line(&[0xff]).is_err());
        assert!(one_line(&vec![b'k'; LONGEST_SECRET]).is_ok());
        assert!(one_line(&vec![b'k'; LONGEST_SECRET + 1]).is_err());
    }
}
