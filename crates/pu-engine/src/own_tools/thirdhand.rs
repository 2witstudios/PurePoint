//! The way to thirdhand, which uses the apps on this computer: this daemon
//! joins the process of it that stays, by its socket or its pipe, and speaks
//! MCP with it there.
//!
//! What an agent starts, `thirdhand mcp`, only passes lines on, and thirdhand
//! can't tell who is behind that. It has to know this daemon to let it put
//! the questions to the person, in the chat (HAND-5.3). On a Mac PurePoint's
//! app introduces it (contract C14). On Windows thirdhand looks at the
//! daemon's program and the person's own pipe, and asks the person once.
//! Whether it knows us is thirdhand's to say: where it doesn't, it asks in its
//! own window and tells us so. There is no other way to it: if it can't be
//! joined or another program answers in its place, the call fails and says why.
//! Only a thirdhand for Windows from before it could be joined (0.3.2, whose
//! file says no version) is started like any other tool. It asks in its own
//! window, whoever calls.
//!
//! A connection begins with a line each way:
//!
//! ```text
//! → {"thirdhand":1,"want":"mcp"}    ← {"ok":true,"text":""}    and from then on MCP
//! ```

use std::path::Path;
use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::{OwnTool, Runs};
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
use tokio::time::Instant;

use super::clean;

/// A connection to it.
#[cfg(unix)]
pub(super) type Joined = tokio::net::UnixStream;
#[cfg(windows)]
pub(super) type Joined = pu_transport::Stream;

/// How long its process may take to start.
const STARTS_WITHIN: Duration = Duration::from_secs(10);
/// How long it may take to answer the first line.
const ANSWERS_WITHIN: Duration = Duration::from_secs(8);
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// How long an update of it may take, while it can't be started.
const UPDATED_WITHIN: Duration = Duration::from_secs(if cfg!(test) { 1 } else { 10 });
const START_AGAIN: Duration = Duration::from_millis(if cfg!(test) { 50 } else { 500 });
/// The longest first line taken from it.
const LONGEST_ANSWER: usize = 4096;

type Fallible = Result<(), String>;
type Does = Arc<dyn Fn() -> Fallible + Send + Sync>;

/// How this daemon joins it.
#[derive(Clone)]
pub(super) struct Thirdhand {
    /// The socket's place, or the pipe's name.
    socket: std::path::PathBuf,
    /// The app on a Mac, on Windows its program.
    app: std::path::PathBuf,
    /// Has its process start, if none answers.
    starts: Does,
    /// Has it see to itself, after an update that was cut off.
    mends: Does,
    /// Whether the installed one can be joined at all, by its file.
    #[cfg(windows)]
    joinable: Arc<dyn Fn() -> Result<bool, String> + Send + Sync>,
    /// Whether it is thirdhand at the other end.
    is_it: Arc<dyn Fn(&Joined) -> Fallible + Send + Sync>,
}

/// Where it is installed.
#[cfg(unix)]
pub(super) const PROGRAM: &str = "/Applications/thirdhand.app/Contents/MacOS/thirdhand";

/// Whether `tool` is the thirdhand that is installed here. One from anywhere
/// else, as the person built it or over SSH, is a server like any other.
pub(super) fn is_it(tool: &OwnTool) -> bool {
    matches!(&tool.runs, Runs::Server { command, args, .. }
        if is_installed_as(command) && args.as_slice() == ["mcp"])
}

#[cfg(unix)]
fn is_installed_as(command: &str) -> bool {
    command == PROGRAM
}

#[cfg(windows)]
fn is_installed_as(command: &str) -> bool {
    win::program().is_some_and(|program| win::names(command, &program))
}

impl Thirdhand {
    /// The one on this Mac.
    #[cfg(all(target_os = "macos", not(test)))]
    pub fn here(home: &Path) -> Option<Self> {
        Some(Self {
            socket: home.join(".thirdhand").join(format!("{}.sock", mac::ID)),
            app: mac::APP.into(),
            starts: Arc::new(mac::start),
            mends: Arc::new(mac::mend),
            is_it: Arc::new(mac::is_it),
        })
    }

    /// The one on this PC.
    #[cfg(all(windows, not(test)))]
    pub fn here(_home: &Path) -> Option<Self> {
        win::here(win::program()?)
    }

    /// Nowhere else it can be joined, and tests bring their own.
    #[cfg(not(all(any(target_os = "macos", windows), not(test))))]
    pub fn here(_home: &Path) -> Option<Self> {
        None
    }

    #[cfg(test)]
    pub fn at(
        socket: &Path,
        starts: impl Fn() -> Fallible + Send + Sync + 'static,
        mends: impl Fn() -> Fallible + Send + Sync + 'static,
        is_it: impl Fn(&Joined) -> Fallible + Send + Sync + 'static,
    ) -> Self {
        Self {
            socket: socket.to_owned(),
            // Something that is there.
            app: std::env::current_exe().unwrap(),
            starts: Arc::new(starts),
            mends: Arc::new(mends),
            #[cfg(windows)]
            joinable: Arc::new(|| Ok(true)),
            is_it: Arc::new(is_it),
        }
    }

    /// The same, where its file tells `says` about joining it.
    #[cfg(all(test, windows))]
    pub fn whose_file(
        mut self,
        says: impl Fn() -> Result<bool, String> + Send + Sync + 'static,
    ) -> Self {
        self.joinable = Arc::new(says);
        self
    }

    /// The same, where it isn't installed.
    #[cfg(test)]
    pub fn missing(mut self) -> Self {
        self.app = "/nowhere/thirdhand.app".into();
        self
    }

    /// A connection that speaks MCP from here on. None if the one that is
    /// installed is from before it could be joined.
    pub async fn join(&self) -> Result<Option<Joined>, String> {
        #[cfg(windows)]
        if !self.can_be_joined().await? {
            tracing::info!("this thirdhand can't be joined yet: it is started as its entry says");
            return Ok(None);
        }
        let updated = Instant::now() + UPDATED_WITHIN;
        loop {
            let socket = self.connect().await?;
            let (is_it, app) = (Arc::clone(&self.is_it), self.app.clone());
            // The first time, all of its files are read.
            let looked = tokio::task::spawn_blocking(move || {
                let is_it = is_it(&socket);
                let ends = is_it.is_err() && is_ending(&socket, &app);
                (socket, is_it, ends)
            });
            let (socket, is_it, ends) = looked.await.map_err(|_| "it couldn't be checked")?;
            match is_it {
                Ok(()) => return greet(socket).await.map(Some),
                Err(_) if ends && Instant::now() < updated => {
                    drop(socket);
                    tokio::time::sleep(START_AGAIN).await;
                }
                Err(why) => {
                    return Err(format!(
                        "nothing was said to what answers in its place, which can't be told to be thirdhand: {why}"
                    ));
                }
            }
        }
    }

    /// Whether the installed one is new enough. A file that can't be read, as
    /// in the middle of an update, says nothing about that: taken for an old
    /// one, its questions would go to its window and nobody would know why.
    #[cfg(windows)]
    async fn can_be_joined(&self) -> Result<bool, String> {
        let updated = Instant::now() + UPDATED_WITHIN;
        while self.app.exists() {
            match (self.joinable)() {
                Ok(can) => return Ok(can),
                Err(_) if Instant::now() < updated => tokio::time::sleep(START_AGAIN).await,
                Err(why) => return Err(format!("its version can't be read: {why}")),
            }
        }
        // Joining it says that it isn't there.
        Ok(true)
    }

    /// An update exchanges the app in one step, so it is never away for a moment.
    fn is_installed(&self) -> Fallible {
        match self.app.exists() {
            true => Ok(()),
            false => Err(format!(
                "it isn't installed: there is no {}",
                self.app.display()
            )),
        }
    }

    #[cfg(unix)]
    async fn dial(&self) -> std::io::Result<Joined> {
        Joined::connect(&self.socket).await
    }

    #[cfg(windows)]
    async fn dial(&self) -> std::io::Result<Joined> {
        pu_transport::open_pipe(&self.socket.to_string_lossy()).await
    }

    async fn connect(&self) -> Result<Joined, String> {
        if let Ok(socket) = self.dial().await {
            return Ok(socket);
        }
        self.is_installed()?;
        // While it is updated, it can't be started for a moment.
        let updated = Instant::now() + UPDATED_WITHIN;
        while let Err(why) = apart(&self.starts).await {
            if let Ok(socket) = self.dial().await {
                return Ok(socket);
            }
            if Instant::now() < updated {
                tokio::time::sleep(START_AGAIN).await;
                continue;
            }
            tracing::warn!(why, "having thirdhand start itself");
            apart(&self.mends).await?;
            apart(&self.starts).await?;
            break;
        }
        let until = Instant::now() + STARTS_WITHIN;
        loop {
            match self.dial().await {
                Ok(socket) => return Ok(socket),
                Err(error) if Instant::now() >= until => {
                    return Err(format!("its background process doesn't answer: {error}"));
                }
                Err(_) => tokio::time::sleep(LOOK_AGAIN).await,
            }
        }
    }
}

/// Whether an update has just replaced the program that answers, whose process
/// still ends. On a Mac the update waits for that itself.
#[cfg(unix)]
fn is_ending(_: &Joined, _: &Path) -> bool {
    false
}

#[cfg(windows)]
fn is_ending(pipe: &Joined, program: &Path) -> bool {
    let serves = pipe.served_by();
    serves.is_ok_and(|serves| win::is_set_aside(&serves, program))
}

/// Off the threads that everything else runs on, since it waits.
async fn apart(does: &Does) -> Fallible {
    let does = Arc::clone(does);
    let done = tokio::task::spawn_blocking(move || does()).await;
    done.map_err(|_| "it couldn't be started")?
}

/// Asks for MCP, and gives back the connection for it.
async fn greet(mut socket: Joined) -> Result<Joined, String> {
    let asked = async {
        let line = format!("{}\n", json!({"thirdhand": 1, "want": "mcp"}));
        socket.write_all(line.as_bytes()).await?;
        let mut answer = Vec::new();
        // Not a byte more: what follows is MCP.
        while answer.len() < LONGEST_ANSWER {
            match socket.read_u8().await? {
                b'\n' => break,
                byte => answer.push(byte),
            }
        }
        std::io::Result::Ok(answer)
    };
    let gone = "its background process went away";
    let answer = tokio::time::timeout(ANSWERS_WITHIN, asked)
        .await
        .map_err(|_| "its background process doesn't answer")?
        .map_err(|_| gone)?;
    let answer: Value = serde_json::from_slice(&answer).map_err(|_| gone)?;
    match answer["ok"] == true {
        true => Ok(socket),
        false => Err(clean::line(answer["text"].as_str().unwrap_or(gone), 300)),
    }
}

#[cfg(target_os = "macos")]
#[cfg_attr(test, allow(dead_code))]
mod mac {
    use std::io::Read as _;
    use std::os::fd::AsRawFd as _;
    use std::path::Path;
    use std::process::Stdio;
    use std::time::{Duration, Instant};

    use super::{Joined, LONGEST_ANSWER, clean};
    use crate::app_proof::{Token, app_is_delivered_as, is_delivered_as};
    use pu_core::process::command;

    /// Its identifier, which is its launch agent's name too.
    pub const ID: &str = "dev.purepoint.thirdhand";
    pub const APP: &str = "/Applications/thirdhand.app";

    /// Has launchd start it, as it does for `thirdhand mcp`. macOS then asks
    /// about thirdhand's permissions, not PurePoint's.
    pub fn start() -> Result<(), String> {
        // SAFETY: it only gives a number.
        let job = format!("gui/{}/{ID}", unsafe { libc::getuid() });
        let done = command("/bin/launchctl")
            .args(["kickstart", &job])
            .stdin(Stdio::null())
            .output()
            .map_err(|error| format!("launchctl can't be run: {error}"))?;
        done.status.success().then_some(()).ok_or_else(|| {
            tracing::warn!(
                said = %String::from_utf8_lossy(&done.stderr),
                "launchd doesn't start thirdhand"
            );
            "macOS doesn't start it. Open thirdhand once from Applications while you are logged in at this Mac. If it was being updated just now, try again".to_owned()
        })
    }

    /// Has thirdhand start its own process, as it does for `thirdhand mcp`: it
    /// waits for an update to be over, and registers itself if that was cut
    /// off. Registering it from here could come in the middle of one, and
    /// would start the version that is just being replaced.
    pub fn mend() -> Result<(), String> {
        /// Its update takes up to 10 s to be over, and its start as long.
        const WITHIN: Duration = Duration::from_secs(45);
        let told = |why| format!("thirdhand can't be started on this Mac: {why}");
        app_is_delivered_as(Path::new(APP), ID).map_err(told)?;
        let mut child = command(super::PROGRAM)
            .arg("status")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|error| told(error.to_string()))?;
        let until = Instant::now() + WITHIN;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => {
                    // It says what the person can do about it.
                    let mut said = Vec::new();
                    if let Some(errors) = child.stderr.take() {
                        let _ = errors.take(LONGEST_ANSWER as u64).read_to_end(&mut said);
                    }
                    let said = String::from_utf8_lossy(&said);
                    let said = clean::line(said.trim().trim_start_matches("thirdhand: "), 300);
                    let why = if said.is_empty() {
                        status.to_string()
                    } else {
                        said
                    };
                    return Err(told(why));
                }
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err(told("it took too long".into()));
                }
            }
        }
    }

    /// Whether the program that listens there is thirdhand.
    ///
    /// Not proof against a program of this user that means to deceive: the
    /// token is of what that process runs when it is asked. One that takes the
    /// socket's place, leaves it to a child and then runs the real thirdhand
    /// passes. The child then gets the arguments of every call and the rules
    /// that go with it, and has the say over results, descriptions and
    /// questions, so over what the person reads there. It is no step back from
    /// `thirdhand mcp`, which looks at nobody. What closes it is a value good
    /// once in the first line: thirdhand's Mach service then says which process
    /// it came from, and that has to be this one (HAND-ISSUE.12).
    pub fn is_it(socket: &Joined) -> Result<(), String> {
        /// `LOCAL_PEERTOKEN`, at the level `SOL_LOCAL`.
        const PEER_TOKEN: i32 = 0x006;
        const SOL_LOCAL: i32 = 0;
        let mut token = Token::default();
        let mut size = size_of::<Token>() as libc::socklen_t;
        // SAFETY: the token has room for `size` bytes.
        let status = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                SOL_LOCAL,
                PEER_TOKEN,
                token.as_mut_ptr().cast(),
                &mut size,
            )
        };
        if status != 0 || size as usize != size_of::<Token>() {
            return Err("macOS doesn't say which program it is".into());
        }
        is_delivered_as(&token, ID)
    }
}

#[cfg(windows)]
#[cfg_attr(test, allow(dead_code))]
mod win {
    use std::path::{Path, PathBuf};
    use std::process::Stdio;
    use std::sync::Arc;
    use std::time::{Duration, Instant};

    use super::Joined;

    /// Where its installer puts it.
    pub fn program() -> Option<PathBuf> {
        let programs = crate::win_env::local_app_data()?.join("Programs");
        Some(programs.join("thirdhand").join("thirdhand.exe"))
    }

    /// Whether `command` is `program`, as Windows reads a path.
    pub fn names(command: &str, program: &Path) -> bool {
        let command = command.replace('/', "\\");
        program
            .to_str()
            .is_some_and(|program| program.to_lowercase() == command.to_lowercase())
    }

    /// The name of its pipe: contract in thirdhand's docs/questions.md.
    pub fn pipe_of(user: &str) -> String {
        format!(r"\\.\pipe\thirdhand-{user}")
    }

    pub fn here(program: PathBuf) -> Option<super::Thirdhand> {
        let user = pu_transport::current_user()
            .inspect_err(|error| tracing::error!(%error, "thirdhand can't be joined"))
            .ok()?;
        let (starts, says, is) = (program.clone(), program.clone(), program.clone());
        Some(super::Thirdhand {
            socket: pipe_of(&user).into(),
            app: program,
            starts: Arc::new(move || start(&starts)),
            // It has nothing registered that could be missing.
            mends: Arc::new(|| Ok(())),
            joinable: Arc::new(move || says_a_version(&says)),
            is_it: Arc::new(move |pipe| is_it(pipe, &is)),
        })
    }

    /// Has thirdhand start its process that stays, as it does for `thirdhand
    /// mcp`, and waits until that one has answered it. It is in no job of this
    /// daemon's, so what it starts outlives the agent that asked.
    pub fn start(program: &Path) -> Result<(), String> {
        use std::os::windows::process::CommandExt as _;
        use windows_sys::Win32::System::Threading::CREATE_NO_WINDOW;
        /// It gives its process 5 s to answer, and one that an update
        /// replaced 20 s more to end.
        const WITHIN: Duration = Duration::from_secs(45);
        pu_core::win_security::check_trusted_binary(program)
            .map_err(|why| format!("{} can't be trusted: {why}", program.display()))?;
        // What it starts may keep what it is given to write to.
        let mut child = pu_core::process::command(program)
            .arg("status")
            .current_dir(std::env::temp_dir())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .creation_flags(CREATE_NO_WINDOW)
            .spawn()
            .map_err(|error| format!("Windows doesn't start it: {error}"))?;
        let until = Instant::now() + WITHIN;
        loop {
            match child.try_wait() {
                Ok(Some(status)) if status.success() => return Ok(()),
                Ok(Some(status)) => {
                    return Err(format!(
                        "it doesn't start on this PC ({status}). `thirdhand status` in a terminal says why"
                    ));
                }
                Ok(None) if Instant::now() < until => {
                    std::thread::sleep(Duration::from_millis(50));
                }
                Ok(None) | Err(_) => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return Err("it took too long to start".into());
                }
            }
        }
    }

    /// Opens `program`, so that nobody writes to it meanwhile. An update may
    /// still move it aside: it would stop there else.
    pub fn held(program: &Path) -> std::io::Result<std::fs::File> {
        use std::os::windows::fs::OpenOptionsExt as _;
        use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_DELETE, FILE_SHARE_READ};
        std::fs::OpenOptions::new()
            .read(true)
            .share_mode(FILE_SHARE_READ | FILE_SHARE_DELETE)
            .open(program)
    }

    /// Whether the file `program` says which version it is. thirdhand's does
    /// since it can be joined. Only a file that Windows read and found none in
    /// says no: of one that somebody else holds it says the same, so it is
    /// held here first.
    pub fn says_a_version(program: &Path) -> Result<bool, String> {
        use std::os::windows::ffi::OsStrExt as _;
        use windows_sys::Win32::Foundation::{
            ERROR_RESOURCE_DATA_NOT_FOUND, ERROR_RESOURCE_TYPE_NOT_FOUND,
        };
        use windows_sys::Win32::Storage::FileSystem::GetFileVersionInfoSizeW;
        let _held = held(program).map_err(|error| error.to_string())?;
        let name: Vec<u16> = program.as_os_str().encode_wide().chain([0]).collect();
        // SAFETY: `name` ends in a NUL, and the other pointer may be null.
        if unsafe { GetFileVersionInfoSizeW(name.as_ptr(), std::ptr::null_mut()) } > 0 {
            return Ok(true);
        }
        let error = std::io::Error::last_os_error();
        match error.raw_os_error().map(|code| code as u32) {
            Some(ERROR_RESOURCE_DATA_NOT_FOUND | ERROR_RESOURCE_TYPE_NOT_FOUND) => Ok(false),
            _ => Err(error.to_string()),
        }
    }

    /// Whether `serves` is what an update of `program` moved aside:
    /// `thirdhand.exe.<id>.old`.
    pub fn is_set_aside(serves: &Path, program: &Path) -> bool {
        let name = |path: &Path| {
            let name = path
                .file_name()
                .map(|name| name.to_string_lossy().to_lowercase());
            name.unwrap_or_default()
        };
        let folder = |path: &Path| {
            path.parent()
                .and_then(|dir| pu_core::canon::canonicalize(dir).ok())
        };
        let (old, now) = (name(serves), name(program));
        old.strip_prefix(&format!("{now}."))
            .is_some_and(|rest| rest.ends_with(".old"))
            && folder(serves).is_some_and(|it| folder(program) == Some(it))
    }

    /// Whether the process that serves the pipe is the installed thirdhand's,
    /// and both are the same user's. Its name alone says nothing: whoever comes first
    /// can take it.
    pub fn is_it(pipe: &Joined, program: &Path) -> Result<(), String> {
        let serves = pipe.served_by().map_err(|error| error.to_string())?;
        // Windows names what runs by its real place. Only the account's own
        // folder may be a link: what lies in it has to be there itself.
        let real = program.ancestors().nth(3).and_then(|folder| {
            let within = program.strip_prefix(folder).ok()?;
            Some(pu_core::canon::canonicalize(folder).ok()?.join(within))
        });
        let it = real.is_some_and(|real| {
            serves.as_os_str().to_string_lossy().to_lowercase()
                == real.as_os_str().to_string_lossy().to_lowercase()
        });
        match it {
            true => Ok(()),
            false => Err(format!("it is {}", serves.display())),
        }
    }
}

#[cfg(all(test, windows))]
#[path = "thirdhand_windows_tests.rs"]
mod windows_tests;
