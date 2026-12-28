//! The way to thirdhand, which uses the apps on this Mac: this daemon joins
//! the process of it that stays, by its socket, and speaks MCP with it there.
//!
//! What an agent starts, `thirdhand mcp`, only passes lines on, and thirdhand
//! can't tell who is behind that. It has to know this daemon to let it put
//! the questions to the person, in the chat (HAND-5.3). PurePoint's app
//! introduces it (contract C14). Whether that happened is thirdhand's to say:
//! where it didn't, thirdhand asks in its own window and tells us so. There is
//! no other way to it: if the socket can't be joined or is another program's,
//! the call fails and says why.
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
use tokio::net::UnixStream;
use tokio::time::Instant;

use super::clean;

/// How long its process may take to start.
const STARTS_WITHIN: Duration = Duration::from_secs(10);
/// How long it may take to answer the first line.
const ANSWERS_WITHIN: Duration = Duration::from_secs(8);
const LOOK_AGAIN: Duration = Duration::from_millis(100);
/// The longest first line taken from it.
const LONGEST_ANSWER: usize = 4096;

type Fallible = Result<(), String>;

/// How this daemon joins it.
#[derive(Clone)]
pub(super) struct Thirdhand {
    socket: std::path::PathBuf,
    /// Has its process start, if none answers.
    starts: Arc<dyn Fn() -> Fallible + Send + Sync>,
    /// Whether it is thirdhand at the other end.
    is_it: Arc<dyn Fn(&UnixStream) -> Fallible + Send + Sync>,
}

/// Where it is installed.
pub(super) const PROGRAM: &str = "/Applications/thirdhand.app/Contents/MacOS/thirdhand";

/// Whether `tool` is the thirdhand that is installed here. One from anywhere
/// else, as the person built it or over SSH, is a server like any other.
pub(super) fn is_it(tool: &OwnTool) -> bool {
    matches!(&tool.runs, Runs::Server { command, args, .. }
        if command == PROGRAM && args.as_slice() == ["mcp"])
}

impl Thirdhand {
    /// The one on this Mac.
    #[cfg(all(target_os = "macos", not(test)))]
    pub fn here(home: &Path) -> Option<Self> {
        Some(Self {
            socket: home.join(".thirdhand").join(format!("{}.sock", mac::ID)),
            starts: Arc::new(mac::start),
            is_it: Arc::new(mac::is_it),
        })
    }

    /// Nowhere else it has a socket, and tests bring their own.
    #[cfg(not(all(target_os = "macos", not(test))))]
    pub fn here(_home: &Path) -> Option<Self> {
        None
    }

    #[cfg(test)]
    pub fn at(
        socket: &Path,
        starts: impl Fn() -> Fallible + Send + Sync + 'static,
        is_it: impl Fn(&UnixStream) -> Fallible + Send + Sync + 'static,
    ) -> Self {
        Self {
            socket: socket.to_owned(),
            starts: Arc::new(starts),
            is_it: Arc::new(is_it),
        }
    }

    /// A connection that speaks MCP from here on.
    pub async fn join(&self) -> Result<UnixStream, String> {
        let socket = self.connect().await?;
        let (socket, is_it) = {
            let is_it = Arc::clone(&self.is_it);
            // The first time, all of its files are read.
            tokio::task::spawn_blocking(move || {
                let is_it = is_it(&socket);
                (socket, is_it)
            })
            .await
            .map_err(|_| "it couldn't be checked")?
        };
        is_it.map_err(|why| {
            format!("what answers in its place isn't thirdhand as it was released: {why}")
        })?;
        greet(socket).await
    }

    async fn connect(&self) -> Result<UnixStream, String> {
        if let Ok(socket) = UnixStream::connect(&self.socket).await {
            return Ok(socket);
        }
        let starts = Arc::clone(&self.starts);
        tokio::task::spawn_blocking(move || starts())
            .await
            .map_err(|_| "it couldn't be started")??;
        let until = Instant::now() + STARTS_WITHIN;
        loop {
            match UnixStream::connect(&self.socket).await {
                Ok(socket) => return Ok(socket),
                Err(error) if Instant::now() >= until => {
                    return Err(format!("its background process doesn't answer: {error}"));
                }
                Err(_) => tokio::time::sleep(LOOK_AGAIN).await,
            }
        }
    }
}

/// Asks for MCP, and gives back the connection for it.
async fn greet(mut socket: UnixStream) -> Result<UnixStream, String> {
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
    use std::os::fd::AsRawFd as _;
    use std::path::Path;
    use std::process::{Command, Stdio};

    use tokio::net::UnixStream;

    use crate::app_proof::{Token, is_delivered_as};

    /// Its identifier, which is its launch agent's name too.
    pub const ID: &str = "dev.purepoint.thirdhand";
    const APP: &str = "/Applications/thirdhand.app";

    /// Has launchd start it, as it does for `thirdhand mcp`. macOS then asks
    /// about thirdhand's permissions, not PurePoint's.
    pub fn start() -> Result<(), String> {
        if !Path::new(APP).is_dir() {
            return Err(format!("thirdhand isn't installed: there is no {APP}"));
        }
        // SAFETY: it only gives a number.
        let job = format!("gui/{}/{ID}", unsafe { libc::getuid() });
        let done = Command::new("/bin/launchctl")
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

    /// Whether the program that listens there is thirdhand. The token is of
    /// what that process runs now, so one that turned into thirdhand and left
    /// the socket to a child would pass. It would get the person's answers to
    /// questions it made up itself, and nothing else.
    pub fn is_it(socket: &UnixStream) -> Result<(), String> {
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
