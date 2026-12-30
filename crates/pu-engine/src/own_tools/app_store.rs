//! What `app-store` is given (C13). It is thirdhand's tool for Apple's App
//! Store, and its key reaches every app of a team. So its secrets go neither
//! into its environment, which any program of the same person can read, nor to
//! whatever else is where it should be:
//!
//! 1. It is started responsible for itself. Otherwise it would have what
//!    PurePoint is allowed on this Mac, such as other apps' windows. Where
//!    macOS can't do that, it isn't started.
//! 2. The process that runs is checked, by its audit token and never by its
//!    file, which can be exchanged: Developer ID, PurePoint's team, its
//!    identifier, the hardened runtime, and nothing that lets others inside.
//! 3. Only then its secrets go into a pipe, which it has as descriptor 3:
//!    a JSON object with a text for each name.
//!
//! The token is asked for by the process's ID, which isn't safe in general,
//! as the ID can be another's by then. This one is a child that nobody has
//! waited for, so its ID stays its own.

use std::io::{PipeWriter, Write as _};
use std::os::fd::AsRawFd as _;
use std::path::Path;
use std::time::{Duration, Instant};

use tokio::process::Command;

use crate::app_proof::{Token, is_delivered_as, token_of};
use crate::chat::{AgentChild, AgentStream, Containment, spawn_contained};
use crate::guardian::responsibility::{responsible_for, trampoline};

/// Its place in thirdhand's app. One beside `thirdhand` itself would have what
/// that is allowed.
pub(super) const PLACE: &str =
    "/Applications/thirdhand.app/Contents/Helpers/app-store.app/Contents/MacOS/app-store";

const IDENTIFIER: &str = "dev.purepoint.thirdhand.app-store";

/// Where it reads its secrets.
const DESCRIPTOR: i32 = 3;

/// How long it takes to become that program, at the most.
const STARTS_WITHIN: Duration = Duration::from_secs(5);

/// How long it takes to check and give it its secrets, at the most.
const GIVEN_WITHIN: Duration = Duration::from_secs(20);

/// The other end of its pipe.
pub(super) struct Secretly(PipeWriter);

/// Start it, without its secrets.
pub(super) fn spawn(
    args: &[String],
    env: &[(String, String)],
    folder: &Path,
) -> Result<((AgentChild, Containment), Secretly), String> {
    let loose = trampoline().ok_or(
        "macOS can't start it without what PurePoint is allowed on this Mac, so it isn't started",
    )?;
    if !Path::new(PLACE).is_file() {
        return Err(format!(
            "thirdhand's app isn't installed: there is no {PLACE}"
        ));
    }
    start(loose, PLACE, args, env, folder)
}

/// Start the program at `place` through `loose`, which makes it responsible
/// for itself.
fn start(
    loose: &Path,
    place: &str,
    args: &[String],
    env: &[(String, String)],
    folder: &Path,
) -> Result<((AgentChild, Containment), Secretly), String> {
    let failed = |error: std::io::Error| format!("it couldn't be started: {error}");
    let (read, write) = std::io::pipe().map_err(failed)?;
    let mut process = Command::from(pu_core::process::command(loose));
    process
        .args(["responsible-exec", "--or-nothing", "--", place])
        .args(args)
        .env_clear()
        .envs(env.iter().map(|(name, value)| (name, value)))
        .current_dir(folder)
        .kill_on_drop(true);
    let from = read.as_raw_fd();
    // SAFETY: both calls are async-signal-safe, and `read` is open until the
    // process has been started.
    unsafe {
        process.pre_exec(move || {
            // A copy stays open in the program that comes; the original doesn't.
            let done = match from == DESCRIPTOR {
                true => libc::fcntl(from, libc::F_SETFD, 0),
                false => libc::dup2(from, DESCRIPTOR),
            };
            match done < 0 {
                true => Err(std::io::Error::last_os_error()),
                false => Ok(()),
            }
        });
    }
    let streams = [AgentStream::Piped, AgentStream::Piped, AgentStream::Piped];
    let started = spawn_contained(&mut process, streams).map_err(failed)?;
    Ok((started, Secretly(write)))
}

impl Secretly {
    /// Give `secrets` to the process `pid`, a child that hasn't been waited
    /// for, if it is `app-store`.
    pub(super) async fn give(self, pid: u32, secrets: String) -> Result<(), String> {
        let given = tokio::task::spawn_blocking(move || {
            let checked = || {
                is_it(pid, Path::new(PLACE), |token| {
                    is_delivered_as(token, IDENTIFIER)
                })
            };
            self.give_if(checked, &secrets)
        });
        match tokio::time::timeout(GIVEN_WITHIN, given).await {
            Ok(Ok(given)) => given,
            Ok(Err(_)) => Err("it couldn't be checked".into()),
            // It ends with the process, which reads no more by then.
            Err(_) => Err(format!(
                "it didn't take its secrets in {} s",
                GIVEN_WITHIN.as_secs()
            )),
        }
    }

    fn give_if(
        mut self,
        checked: impl FnOnce() -> Result<(), String>,
        secrets: &str,
    ) -> Result<(), String> {
        checked()?;
        self.0
            .write_all(secrets.as_bytes())
            .map_err(|_| "it ended before it took its secrets".to_owned())
    }
}

/// Whether the process `pid` runs the program at `place`, which `signed`
/// takes for the right one, responsible for itself.
fn is_it(
    pid: u32,
    place: &Path,
    signed: impl FnOnce(&Token) -> Result<(), String>,
) -> Result<(), String> {
    // It is the daemon's own program first, which turns into this one.
    let began = Instant::now();
    loop {
        let runs = program_of(pid).ok_or("it ended before it was given its secrets")?;
        if runs == place {
            break;
        }
        if began.elapsed() > STARTS_WITHIN {
            return Err(format!("{} runs in its place", runs.display()));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let gone = "it ended while it was checked";
    let token = token_of(pid).ok_or(gone)?;
    signed(&token).map_err(|why| format!("it isn't thirdhand's app-store: {why}"))?;
    if responsible_for(pid) != Some(pid) {
        return Err("it runs with what PurePoint is allowed on this Mac".into());
    }
    // Another program in the same process has another token.
    match token_of(pid) == Some(token) {
        true => Ok(()),
        false => Err(gone.into()),
    }
}

/// The program that `pid` runs, unless it has ended.
fn program_of(pid: u32) -> Option<std::path::PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;
    let mut path = vec![0u8; libc::PROC_PIDPATHINFO_MAXSIZE as usize];
    // SAFETY: it writes at most as many bytes as there are.
    let length =
        unsafe { libc::proc_pidpath(pid as _, path.as_mut_ptr().cast(), path.len() as u32) };
    path.truncate(usize::try_from(length).ok().filter(|it| *it > 0)?);
    Some(std::ffi::OsString::from_vec(path).into())
}

#[cfg(test)]
mod tests;
