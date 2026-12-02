//! Read chat attachments from verified handles. Agents never read a project path
//! supplied as an attachment.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

use pu_core::canon::CanonicalPath;
use pu_core::conversation::{Attachment, DriverKind, PreparedAttachment, UserMessage};
use pu_core::private_fs;

use crate::chat::ChatError;

// The same bound as AttachFile, also across all parts in a single message.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const CHUNK_BYTES: u64 = 128 * 1024;
pub(crate) const CACHE_DIR: &str = ".conversation";

pub(crate) fn prepare(
    project: &Path,
    cwd: &Path,
    message: &mut UserMessage,
) -> Result<Vec<std::sync::Arc<[u8]>>, ChatError> {
    if message.attachments.is_empty() {
        return Ok(Vec::new());
    }
    let uploads = pu_core::paths::global_pu_dir()
        .ok()
        .map(|p| p.join("attachments"));
    let roots: Vec<_> = [project, cwd]
        .into_iter()
        .chain(uploads.as_deref())
        .filter_map(|root| root.canonical().ok())
        .collect();
    let mut remaining = MAX_BYTES;
    message
        .attachments
        .iter_mut()
        .map(|attachment| {
            let (path, bytes) =
                read(cwd.join(&attachment.path), &roots, remaining).map_err(|error| {
                    ChatError::InvalidState(format!("attachment {}: {error}", attachment.path))
                })?;
            remaining -= bytes.len() as u64;
            attachment.path = path.to_string_lossy().into_owned();
            Ok(bytes.into())
        })
        .collect()
}

fn read(path: PathBuf, roots: &[PathBuf], limit: u64) -> io::Result<(PathBuf, Vec<u8>)> {
    let file = private_fs::open_no_follow(&path)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("only regular files can be attached"));
    }
    let path = opened_path(&file)?;
    if !roots.iter().any(|root| path.starts_with(root)) {
        return Err(io::Error::other(
            "file is outside the project and attachment uploads",
        ));
    }
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other(
            "message attachments exceed the 64 MiB limit",
        ));
    }
    Ok((path, bytes))
}

pub(crate) fn cache_for_delivery(
    kind: DriverKind,
    agent_id: &str,
    item_id: &str,
    message: &UserMessage,
    bytes: Vec<std::sync::Arc<[u8]>>,
) -> Result<Vec<PreparedAttachment>, ChatError> {
    if bytes.is_empty() {
        return Ok(Vec::new());
    }
    let cached = (|| {
        let base = cache_root()?;
        std::fs::create_dir_all(
            base.parent()
                .and_then(Path::parent)
                .expect("upload directory"),
        )?;
        private_dir(base.parent().expect("upload directory"))?;
        private_dir(&base)?;
        let agent = base.join(component(agent_id)?);
        private_dir(&agent)?;
        let item = agent.join(component(item_id)?);
        private_dir(&item)?;
        message
            .attachments
            .iter()
            .zip(bytes)
            .enumerate()
            .map(|(index, (part, bytes))| {
                let path = item.join(copy_name(index, &part.path));
                private_fs::write_private_file(&path, &bytes)?;
                Ok(if kind == DriverKind::Codex {
                    PreparedAttachment::PrivatePath(path.to_string_lossy().into_owned())
                } else {
                    PreparedAttachment::Bytes(bytes)
                })
            })
            .collect::<io::Result<Vec<_>>>()
    })();
    cached.map_err(|error| {
        ChatError::InvalidState(format!("could not save attachment copy: {error}"))
    })
}

fn component(value: &str) -> io::Result<&str> {
    if !value.is_empty()
        && value.len() <= 128
        && value
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-' || byte == b'_')
    {
        Ok(value)
    } else {
        Err(io::Error::other("invalid attachment cache key"))
    }
}

fn cache_root() -> io::Result<PathBuf> {
    Ok(pu_core::paths::global_pu_dir()?
        .join("attachments")
        .join(CACHE_DIR))
}

fn copy_name(index: usize, source: &str) -> PathBuf {
    let mut path = PathBuf::from(index.to_string());
    if let Some(extension) = Path::new(source).extension().and_then(|ext| ext.to_str())
        && extension.len() <= 12
        && extension.bytes().all(|byte| byte.is_ascii_alphanumeric())
    {
        path.set_extension(extension);
    }
    path
}

fn private_dir(path: &Path) -> io::Result<()> {
    match private_fs::create_new_private_dir(path) {
        Ok(()) => {}
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error),
    }
    verify_private_dir(path)
}

fn verify_private_dir(path: &Path) -> io::Result<()> {
    if !path.symlink_metadata()?.is_dir() {
        return Err(io::Error::other(
            "attachment cache must be a regular directory",
        ));
    }
    private_fs::check_private(path)
}

pub(crate) fn read_cached(
    agent_id: &str,
    item_id: &str,
    index: usize,
    attachment: &Attachment,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    let missing = || ChatError::AttachmentNotFound(item_id.to_owned(), index);
    let root = cache_root().map_err(|_| missing())?;
    let agent = root.join(component(agent_id).map_err(|_| missing())?);
    let item = agent.join(component(item_id).map_err(|_| missing())?);
    for directory in [&root, &agent, &item] {
        verify_private_dir(directory).map_err(|_| missing())?;
    }
    let path = item.join(copy_name(index, &attachment.path));
    let mut file = private_fs::open_private_no_follow(&path).map_err(|_| missing())?;
    let real = opened_path(&file).map_err(|_| missing())?;
    let item = item.canonical().map_err(|_| missing())?;
    if real != item.join(copy_name(index, &attachment.path)) {
        return Err(missing());
    }
    read_chunk(&mut file, offset).map_err(|error| ChatError::InvalidState(error.to_string()))
}

fn read_chunk(file: &mut File, offset: u64) -> io::Result<(Vec<u8>, bool)> {
    let size = file.metadata()?.len();
    if offset > size {
        return Err(io::Error::other(
            "attachment offset is past the end of the file",
        ));
    }
    file.seek(SeekFrom::Start(offset))?;
    let mut bytes = Vec::new();
    file.take(CHUNK_BYTES).read_to_end(&mut bytes)?;
    let done = offset + bytes.len() as u64 == size;
    Ok((bytes, done))
}

pub(crate) fn remove_agent_cache(agent_id: &str) {
    if let Ok(root) = cache_root()
        && let Ok(agent_id) = component(agent_id)
        && verify_private_dir(&root).is_ok()
    {
        let _ = pu_core::fs_retry::remove_dir_all(root.join(agent_id));
    }
}

#[cfg(target_os = "linux")]
fn opened_path(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd;
    std::fs::read_link(format!("/proc/self/fd/{}", file.as_raw_fd()))
}

#[cfg(target_os = "macos")]
fn opened_path(file: &File) -> io::Result<PathBuf> {
    use std::ffi::{CStr, OsStr};
    use std::os::{fd::AsRawFd, unix::ffi::OsStrExt};
    let mut path = [0 as libc::c_char; libc::MAXPATHLEN as usize];
    // SAFETY: F_GETPATH accepts a live descriptor and a writable MAXPATHLEN buffer.
    if unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETPATH, path.as_mut_ptr()) } < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: on success F_GETPATH stores a NUL-terminated path.
    let path = unsafe { CStr::from_ptr(path.as_ptr()) };
    Ok(PathBuf::from(OsStr::from_bytes(path.to_bytes())))
}

#[cfg(windows)]
fn opened_path(file: &File) -> io::Result<PathBuf> {
    use std::ffi::OsString;
    use std::os::windows::{ffi::OsStringExt, io::AsRawHandle};
    use windows_sys::Win32::Storage::FileSystem::GetFinalPathNameByHandleW;
    let mut path = vec![0; 1024];
    loop {
        // SAFETY: the handle is live and path has the given writable length.
        let size = unsafe {
            GetFinalPathNameByHandleW(
                file.as_raw_handle(),
                path.as_mut_ptr(),
                path.len() as u32,
                0,
            )
        } as usize;
        if size == 0 {
            return Err(io::Error::last_os_error());
        }
        if size < path.len() {
            return Ok(pu_core::canon::normalize(Path::new(&OsString::from_wide(
                &path[..size],
            ))));
        }
        path.resize(size + 1, 0);
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos", windows)))]
fn opened_path(_file: &File) -> io::Result<PathBuf> {
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "cannot verify an opened attachment on this platform",
    ))
}
