//! Input Git supplies to a single managed hook invocation.
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

pub const MAX_PUSH_INPUT: usize = 128 * 1024;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(tag = "phase", rename_all = "snake_case")]
pub enum GitHookInput {
    PreCommit {
        index_path: String,
        index_digest: Option<String>,
    },
    PrePush {
        /// Empty for a direct URL or path supplied to Git.
        #[serde(default)]
        #[cfg_attr(feature = "ts", ts(optional = nullable))]
        remote_name: Option<String>,
        updates: String,
    },
}

/// Git may choose a private index for a partial commit or `commit -a`.
pub fn commit_index_path(cwd: &Path) -> io::Result<PathBuf> {
    let path = match std::env::var_os("GIT_INDEX_FILE") {
        Some(path) => PathBuf::from(path),
        None => {
            let output = crate::process::command("git")
                .args(["rev-parse", "--path-format=absolute", "--git-path", "index"])
                .current_dir(cwd)
                .output()?;
            if !output.status.success() {
                return Err(io::Error::other("Git could not resolve the hook index"));
            }
            let path = std::str::from_utf8(&output.stdout).map_err(io::Error::other)?;
            PathBuf::from(path.trim_end_matches(['\r', '\n']))
        }
    };
    if path.as_os_str().is_empty() {
        return Err(io::Error::other("Git supplied an empty index path"));
    }
    Ok(cwd.join(path))
}

/// Optionally copy the exact bytes being hashed to the daemon's private snapshot.
pub fn capture_index(path: &Path, mut copy: impl Write) -> io::Result<Option<String>> {
    let mut source = match std::fs::File::open(path) {
        Ok(file) if file.metadata()?.is_file() => file,
        Ok(_) => return Err(io::Error::other("Git index is not a regular file")),
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let mut hash = Sha256::new();
    let mut buffer = [0; 16 * 1024];
    loop {
        let len = source.read(&mut buffer)?;
        if len == 0 {
            break;
        }
        hash.update(&buffer[..len]);
        copy.write_all(&buffer[..len])?;
    }
    use std::fmt::Write as _;
    let mut digest = String::with_capacity(64);
    for byte in hash.finalize() {
        write!(&mut digest, "{byte:02x}").expect("String writes cannot fail");
    }
    Ok(Some(digest))
}

pub fn push_updates(input: &str) -> io::Result<Vec<[&str; 4]>> {
    if input.len() > MAX_PUSH_INPUT || (!input.is_empty() && !input.ends_with('\n')) {
        return Err(io::Error::other("invalid Git pre-push input length"));
    }
    input
        .lines()
        .map(|line| {
            let fields: [_; 4] = line
                .split(' ')
                .collect::<Vec<_>>()
                .try_into()
                .map_err(|_| io::Error::other("invalid Git pre-push update"))?;
            let [local, from, remote, to] = fields;
            let valid_oid = |oid: &str| {
                (oid.len() == 40 || oid.len() == 64)
                    && oid.bytes().all(|byte| byte.is_ascii_hexdigit())
            };
            let valid_ref = |name: &str| {
                !name.is_empty()
                    && !name
                        .bytes()
                        .any(|byte| byte.is_ascii_control() || byte == b' ')
            };
            let deleted = from.bytes().all(|byte| byte == b'0');
            if !valid_ref(local)
                || (local == "(delete)") != deleted
                || (deleted && to.bytes().all(|byte| byte == b'0'))
                || !remote.starts_with("refs/")
                || !valid_ref(remote)
                || !valid_oid(from)
                || !valid_oid(to)
                || from.len() != to.len()
            {
                return Err(io::Error::other("invalid Git pre-push update"));
            }
            Ok(fields)
        })
        .collect()
}

/// A configured remote name is useful to gates. An anonymous destination is
/// intentionally opaque, and URLs cannot be carried as a remote name.
pub fn safe_remote_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || b"-_./".contains(&byte))
}
