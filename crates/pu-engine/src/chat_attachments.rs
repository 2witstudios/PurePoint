//! Read chat attachments from verified handles. Agents never read a project path
//! supplied as an attachment.
use std::fs::File;
use std::io::{self, Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};

use pu_core::canon::CanonicalPath;
use pu_core::conversation::{Attachment, DriverKind, PreparedAttachment, UserMessage};
use pu_core::private_fs;

use crate::chat::ChatError;

// The same bound as AttachFile, also across all parts in a single message.
const MAX_BYTES: u64 = 64 * 1024 * 1024;
const CHUNK_BYTES: u64 = pu_core::protocol::CHUNK_BYTES as u64;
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
    let (path, file) = open_checked(&path, roots)?;
    Ok((path, read_bytes(file, limit)?))
}

fn open_checked(requested: &Path, roots: &[PathBuf]) -> io::Result<(PathBuf, File)> {
    let file = private_fs::open_no_follow(requested)?;
    if !file.metadata()?.is_file() {
        return Err(io::Error::other("only regular files can be attached"));
    }
    let path = opened_path(&file)?;
    if !roots.iter().any(|root| path.starts_with(root)) {
        return Err(io::Error::other(
            "file is outside the project and attachment uploads",
        ));
    }
    Ok((path, file))
}

fn read_bytes(file: File, limit: u64) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    file.take(limit + 1).read_to_end(&mut bytes)?;
    if bytes.len() as u64 > limit {
        return Err(io::Error::other(
            "message attachments exceed the 64 MiB limit",
        ));
    }
    Ok(bytes)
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
    cache_root()
        .and_then(|root| copy_parts(&root, kind, agent_id, item_id, message, bytes))
        .map_err(|error| {
            ChatError::InvalidState(format!("could not save attachment copy: {error}"))
        })
}

fn copy_parts(
    root: &Path,
    kind: DriverKind,
    agent_id: &str,
    item_id: &str,
    message: &UserMessage,
    bytes: Vec<std::sync::Arc<[u8]>>,
) -> io::Result<Vec<PreparedAttachment>> {
    let uploads = root.parent().expect("upload directory");
    std::fs::create_dir_all(uploads.parent().expect("PurePoint directory"))?;
    let item = create_cache_item(root, agent_id, item_id)?;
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
        .collect()
}

fn create_cache_item(root: &Path, agent_id: &str, item_id: &str) -> io::Result<PathBuf> {
    let agent = root.join(component(agent_id)?);
    let item = agent.join(component(item_id)?);
    for directory in [
        root.parent().expect("upload directory"),
        root,
        &agent,
        &item,
    ] {
        private_dir(directory)?;
    }
    Ok(item)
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
    project_root: &Path,
    agent_id: &str,
    item_id: &str,
    index: usize,
    attachment: &Attachment,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    let root =
        cache_root().map_err(|_| ChatError::AttachmentNotFound(item_id.to_owned(), index))?;
    read_cached_at(
        &root,
        project_root,
        agent_id,
        item_id,
        index,
        attachment,
        offset,
    )
}

/// The image file types a generated image may be, by extension, with the
/// bytes each must start with.
fn generated_kind(path: &str) -> Option<(&'static str, &'static [u8])> {
    let extension = Path::new(path).extension()?.to_str()?.to_ascii_lowercase();
    match extension.as_str() {
        "png" => Some(("image/png", b"\x89PNG\r\n\x1a\n")),
        "gif" => Some(("image/gif", b"GIF8")),
        _ => None,
    }
}

/// Serve an image the agent generated (a `generated_image` item, index 0).
/// The file must be a PNG or GIF, with matching bytes, inside one of
/// `generated_roots` (such as `$CODEX_HOME/generated_images`). The first
/// read keeps a private copy, so the image outlives the agent's file.
pub(crate) fn read_generated(
    generated_roots: &[PathBuf],
    agent_id: &str,
    item_id: &str,
    path: &str,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    let root = cache_root().map_err(|_| ChatError::AttachmentNotFound(item_id.to_owned(), 0))?;
    read_generated_at(&root, generated_roots, agent_id, item_id, path, offset)
}

fn read_generated_at(
    root: &Path,
    generated_roots: &[PathBuf],
    agent_id: &str,
    item_id: &str,
    path: &str,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    let missing = || ChatError::AttachmentNotFound(item_id.to_owned(), 0);
    let (mime, magic) = generated_kind(path).ok_or_else(missing)?;
    let attachment = Attachment {
        path: path.to_owned(),
        mime: mime.to_owned(),
    };
    let mut file = match open_cached(root, agent_id, item_id, 0, &attachment) {
        Ok(file) => file,
        Err(error) if error.kind() == io::ErrorKind::NotFound => {
            copy_generated(root, generated_roots, agent_id, item_id, &attachment, magic)
                .map_err(|_| missing())?
        }
        Err(_) => return Err(missing()),
    };
    read_chunk(&mut file, offset).map_err(|error| ChatError::InvalidState(error.to_string()))
}

fn copy_generated(
    root: &Path,
    generated_roots: &[PathBuf],
    agent_id: &str,
    item_id: &str,
    attachment: &Attachment,
    magic: &[u8],
) -> io::Result<File> {
    let requested = Path::new(&attachment.path);
    if !requested.is_absolute() {
        return Err(io::Error::other("a generated image needs an absolute path"));
    }
    let roots: Vec<_> = generated_roots
        .iter()
        .filter_map(|allowed| allowed.canonical().ok())
        .collect();
    let (_, source) = open_checked(requested, &roots)?;
    let bytes = read_bytes(source, MAX_BYTES)?;
    if !bytes.starts_with(magic) {
        return Err(io::Error::other(
            "the generated file is not the image it names",
        ));
    }
    keep_generated(root, agent_id, item_id, attachment, &bytes)
}

/// Publish `bytes` as the private copy of a generated image and open it.
fn keep_generated(
    root: &Path,
    agent_id: &str,
    item_id: &str,
    attachment: &Attachment,
    bytes: &[u8],
) -> io::Result<File> {
    let base = root
        .parent()
        .and_then(Path::parent)
        .expect("PurePoint directory");
    std::fs::create_dir_all(base)?;
    let root = canonical_uploads(root)?.join(CACHE_DIR);
    let item = create_cache_item(&root, agent_id, item_id)?;
    let destination = item.join(copy_name(0, &attachment.path));
    publish_legacy_copy(&item, &destination, bytes)?;
    open_cached(&root, agent_id, item_id, 0, attachment)
}

/// The names a generated image the agent sent inline is kept under, by type.
const INLINE_GENERATED: [&str; 2] = ["generated.png", "generated.gif"];

/// Keep an image the agent sent inline (`data_base64`, when it saved no
/// file) as the private copy [`read_inline_generated`] serves. The bytes
/// must be a PNG or GIF. Keeping the same item twice keeps the first.
pub(crate) fn keep_inline_generated(agent_id: &str, item_id: &str, data: &str) -> io::Result<()> {
    keep_inline_generated_at(&cache_root()?, agent_id, item_id, data)
}

fn keep_inline_generated_at(
    root: &Path,
    agent_id: &str,
    item_id: &str,
    data: &str,
) -> io::Result<()> {
    use base64::Engine as _;
    if data.len() as u64 > MAX_BYTES / 3 * 4 + 4 {
        return Err(io::Error::other("generated image exceeds the 64 MiB limit"));
    }
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(data.trim())
        .map_err(io::Error::other)?;
    let name = INLINE_GENERATED
        .into_iter()
        .find(|name| generated_kind(name).is_some_and(|(_, magic)| bytes.starts_with(magic)))
        .ok_or_else(|| io::Error::other("the inline image is not a PNG or GIF"))?;
    let (mime, _) = generated_kind(name).expect("a known name");
    let attachment = Attachment {
        path: name.to_owned(),
        mime: mime.to_owned(),
    };
    if open_cached(root, agent_id, item_id, 0, &attachment).is_ok() {
        return Ok(());
    }
    keep_generated(root, agent_id, item_id, &attachment, &bytes).map(drop)
}

/// Serve the private copy [`keep_inline_generated`] kept.
pub(crate) fn read_inline_generated(
    agent_id: &str,
    item_id: &str,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    let root = cache_root().map_err(|_| ChatError::AttachmentNotFound(item_id.to_owned(), 0))?;
    read_inline_generated_at(&root, agent_id, item_id, offset)
}

fn read_inline_generated_at(
    root: &Path,
    agent_id: &str,
    item_id: &str,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    for name in INLINE_GENERATED {
        let (mime, _) = generated_kind(name).expect("a known name");
        let attachment = Attachment {
            path: name.to_owned(),
            mime: mime.to_owned(),
        };
        if let Ok(mut file) = open_cached(root, agent_id, item_id, 0, &attachment) {
            return read_chunk(&mut file, offset)
                .map_err(|error| ChatError::InvalidState(error.to_string()));
        }
    }
    Err(ChatError::AttachmentNotFound(item_id.to_owned(), 0))
}

#[allow(clippy::too_many_arguments)]
fn read_cached_at(
    root: &Path,
    project_root: &Path,
    agent_id: &str,
    item_id: &str,
    index: usize,
    attachment: &Attachment,
    offset: u64,
) -> Result<(Vec<u8>, bool), ChatError> {
    let missing = || ChatError::AttachmentNotFound(item_id.to_owned(), index);
    let mut file = match open_cached(root, agent_id, item_id, index, attachment) {
        Ok(file) => file,
        Err(error)
            if error.kind() == io::ErrorKind::NotFound && attachment.mime.starts_with("image/") =>
        {
            recover_legacy_image(root, project_root, agent_id, item_id, index, attachment)
                .map_err(|_| missing())?
        }
        Err(_) => return Err(missing()),
    };
    read_chunk(&mut file, offset).map_err(|error| ChatError::InvalidState(error.to_string()))
}

fn recover_legacy_image(
    root: &Path,
    project_root: &Path,
    agent_id: &str,
    item_id: &str,
    index: usize,
    attachment: &Attachment,
) -> io::Result<File> {
    let requested = Path::new(&attachment.path);
    if !requested.is_absolute() {
        return Err(io::Error::other(
            "legacy attachment requires an absolute path",
        ));
    }

    let project = project_root.canonical().ok();
    let uploads = canonical_uploads(root).ok();
    let roots: Vec<_> = project.into_iter().chain(uploads.iter().cloned()).collect();
    let (real, source) = open_checked(requested, &roots)?;
    if let Some(uploads) = uploads.as_deref()
        && let Ok(relative) = real.strip_prefix(uploads)
    {
        validate_legacy_upload(uploads, relative)?;
    }
    let bytes = read_bytes(source, MAX_BYTES)?;

    let base = root
        .parent()
        .and_then(Path::parent)
        .expect("PurePoint directory");
    std::fs::create_dir_all(base)?;
    let root = canonical_uploads(root)?.join(CACHE_DIR);
    let item = create_cache_item(&root, agent_id, item_id)?;
    let destination = item.join(copy_name(index, &attachment.path));
    publish_legacy_copy(&item, &destination, &bytes)?;
    open_cached(&root, agent_id, item_id, index, attachment)
}

fn validate_legacy_upload(uploads: &Path, relative: &Path) -> io::Result<()> {
    verify_private_dir(uploads)?;
    let mut parts = relative.components();
    let upload_id = parts.next().and_then(|part| part.as_os_str().to_str());
    let filename = parts.next();
    let Some(upload_id) = upload_id.filter(|id| component(id).is_ok()) else {
        return Err(io::Error::other(
            "legacy attachment is not a completed upload",
        ));
    };
    if filename.is_none_or(|name| name.as_os_str() == ".partial") || parts.next().is_some() {
        return Err(io::Error::other(
            "legacy attachment is not a completed upload",
        ));
    }
    // AttachFile protects the upload directory. Unix upload files can have
    // the process's default file mode because the directory is owner-only.
    verify_private_dir(&uploads.join(upload_id))
}

/// Publish a complete private file without replacing an existing cache entry.
/// Concurrent first reads then agree on one copy for every subsequent chunk.
fn publish_legacy_copy(directory: &Path, destination: &Path, bytes: &[u8]) -> io::Result<()> {
    let temporary = directory.join(format!(".preview-{}", pu_core::id::session_id()));
    let mut file = private_fs::create_new_private_file(&temporary)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    let published = written.and_then(|()| match std::fs::hard_link(&temporary, destination) {
        Err(error) if error.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        result => result,
    });
    let _ = pu_core::fs_retry::remove_file(&temporary);
    published
}

fn canonical_uploads(root: &Path) -> io::Result<PathBuf> {
    let uploads = root.parent().expect("upload directory");
    // Resolve the trusted base without following any upload or cache entry.
    Ok(uploads
        .parent()
        .expect("PurePoint directory")
        .canonical()?
        .join("attachments"))
}

fn open_cached(
    root: &Path,
    agent_id: &str,
    item_id: &str,
    index: usize,
    attachment: &Attachment,
) -> io::Result<File> {
    let uploads = canonical_uploads(root)?;
    let root = uploads.join(CACHE_DIR);
    let agent = root.join(component(agent_id)?);
    let item = agent.join(component(item_id)?);
    for directory in [&uploads, &root, &agent, &item] {
        verify_private_dir(directory)?;
    }

    let path = item.join(copy_name(index, &attachment.path));
    let file = private_fs::open_private_no_follow(&path)?;
    private_fs::check_private_file(&file, &path)?;
    if opened_path(&file)? != path {
        return Err(io::Error::other("attachment cache entry moved"));
    }
    Ok(file)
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_legacy_project_image_should_cache_it_and_serve_the_copy_after_deletion() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        std::fs::create_dir(&project).unwrap();
        let root = dir
            .path()
            .join("daemon")
            .join("attachments")
            .join(CACHE_DIR);
        let original = project.join("legacy.png");
        let mut content = vec![b'b'; CHUNK_BYTES as usize];
        content.extend_from_slice(b"project image");
        std::fs::write(&original, &content).unwrap();
        let attachment = Attachment {
            path: original.to_string_lossy().into_owned(),
            mime: "image/png".into(),
        };

        let first =
            read_cached_at(&root, &project, "ag-test", "user-legacy", 0, &attachment, 0).unwrap();
        assert_eq!(first, (vec![b'b'; CHUNK_BYTES as usize], false));
        std::fs::remove_file(&original).unwrap();
        let last = read_cached_at(
            &root,
            &project,
            "ag-test",
            "user-legacy",
            0,
            &attachment,
            CHUNK_BYTES,
        )
        .unwrap();
        assert_eq!(last, (b"project image".to_vec(), true));
    }

    #[cfg(unix)]
    #[test]
    fn given_a_project_image_path_redirected_to_another_project_should_refuse_the_preview() {
        let dir = tempfile::tempdir().unwrap();
        let project = dir.path().join("project");
        let outside = dir.path().join("other-project");
        std::fs::create_dir(&project).unwrap();
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("image.png"), b"outside").unwrap();
        std::os::unix::fs::symlink(&outside, project.join("images")).unwrap();
        let root = dir.path().join("attachments").join(CACHE_DIR);
        let attachment = Attachment {
            path: project
                .join("images/image.png")
                .to_string_lossy()
                .into_owned(),
            mime: "image/png".into(),
        };
        assert!(matches!(
            read_cached_at(&root, &project, "ag-test", "user-legacy", 0, &attachment, 0),
            Err(ChatError::AttachmentNotFound(..))
        ));
        assert!(!root.exists());
    }

    #[test]
    fn given_a_legacy_attachment_should_cache_the_valid_upload_then_keep_its_bytes() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = dir.path().join("attachments");
        let root = uploads.join(CACHE_DIR);
        private_dir(&uploads).unwrap();
        let upload = uploads.join("old-upload");
        private_dir(&upload).unwrap();
        let original = upload.join("legacy.png");
        let mut bytes = vec![b'a'; CHUNK_BYTES as usize];
        bytes.extend_from_slice(b"original");
        std::fs::write(&original, &bytes).unwrap();
        let attachment = Attachment {
            path: original.to_string_lossy().into_owned(),
            mime: "image/png".into(),
        };

        let first = read_cached_at(
            &root,
            &dir.path().join("project"),
            "ag-test",
            "user-legacy",
            2,
            &attachment,
            0,
        )
        .unwrap();
        assert_eq!(first, (vec![b'a'; CHUNK_BYTES as usize], false));
        private_fs::write_private_file(&original, b"replacement").unwrap();

        let last = read_cached_at(
            &root,
            &dir.path().join("project"),
            "ag-test",
            "user-legacy",
            2,
            &attachment,
            CHUNK_BYTES,
        )
        .unwrap();
        assert_eq!(last, (b"original".to_vec(), true));
    }

    #[cfg(unix)]
    #[test]
    fn given_a_legacy_upload_redirected_outside_the_uploads_should_refuse_to_cache_it() {
        let dir = tempfile::tempdir().unwrap();
        let uploads = dir.path().join("attachments");
        let root = uploads.join(CACHE_DIR);
        private_dir(&uploads).unwrap();
        let outside = dir.path().join("outside");
        private_dir(&outside).unwrap();
        let target = outside.join("secret.png");
        private_fs::write_private_file(&target, b"private").unwrap();
        let upload = uploads.join("old-upload");
        std::os::unix::fs::symlink(&outside, &upload).unwrap();
        let attachment = Attachment {
            path: upload.join("secret.png").to_string_lossy().into_owned(),
            mime: "image/png".into(),
        };
        assert!(matches!(
            read_cached_at(
                &root,
                &dir.path().join("project"),
                "ag-test",
                "user-legacy",
                0,
                &attachment,
                0
            ),
            Err(ChatError::AttachmentNotFound(..))
        ));
        assert!(!root.exists());
    }

    #[test]
    fn given_a_saved_attachment_should_read_the_same_private_copy_in_chunks() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("attachments").join(CACHE_DIR);
        let original = dir.path().join("original.png");
        std::fs::write(&original, b"original").unwrap();
        let attachment = Attachment {
            path: original.to_string_lossy().into_owned(),
            mime: "image/png".into(),
        };
        let message = UserMessage {
            attachments: vec![attachment.clone()],
            ..UserMessage::default()
        };
        let mut content = vec![b'a'; CHUNK_BYTES as usize];
        content.extend_from_slice(b"end");
        let prepared = copy_parts(
            &root,
            DriverKind::Codex,
            "ag-test",
            "user-test",
            &message,
            vec![content.into()],
        )
        .unwrap();
        std::fs::write(original, b"replacement").unwrap();

        let [PreparedAttachment::PrivatePath(path)] = prepared.as_slice() else {
            panic!("Codex must receive a private path");
        };
        assert_eq!(Path::new(path), root.join("ag-test/user-test/0.png"));
        let mut cache = open_cached(&root, "ag-test", "user-test", 0, &attachment).unwrap();
        let (first, done) = read_chunk(&mut cache, 0).unwrap();
        assert_eq!(first, vec![b'a'; CHUNK_BYTES as usize]);
        assert!(!done);
        assert_eq!(
            read_chunk(&mut cache, CHUNK_BYTES).unwrap(),
            (b"end".to_vec(), true)
        );
        assert!(read_chunk(&mut cache, CHUNK_BYTES + 4).is_err());
        assert!(open_cached(&root, "ag-test", "user-test", 1, &attachment).is_err());
        assert!(open_cached(&root, "ag-other", "user-test", 0, &attachment).is_err());
        #[cfg(unix)]
        {
            let target = dir.path().join("other.png");
            std::fs::write(&target, b"outside").unwrap();
            std::fs::remove_file(path).unwrap();
            std::os::unix::fs::symlink(target, path).unwrap();
            assert!(open_cached(&root, "ag-test", "user-test", 0, &attachment).is_err());
        }
    }

    fn generated_fixture() -> (tempfile::TempDir, PathBuf, PathBuf) {
        let dir = tempfile::tempdir().unwrap();
        let images = dir.path().join("codex").join("generated_images");
        std::fs::create_dir_all(images.join("thread-1")).unwrap();
        let root = dir
            .path()
            .join("daemon")
            .join("attachments")
            .join(CACHE_DIR);
        (dir, images, root)
    }

    const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage bytes";

    #[test]
    fn given_a_generated_png_under_an_allowed_root_should_serve_a_copy_that_outlives_it() {
        // given
        let (_dir, images, root) = generated_fixture();
        let file = images.join("thread-1").join("exec-1.png");
        std::fs::write(&file, PNG).unwrap();
        let path = file.to_string_lossy().into_owned();

        // when
        let first = read_generated_at(
            &root,
            std::slice::from_ref(&images),
            "ag-1",
            "img-1",
            &path,
            0,
        );
        std::fs::remove_file(&file).unwrap();
        let again = read_generated_at(&root, &[images], "ag-1", "img-1", &path, 0);

        // then
        assert_eq!(first.unwrap(), (PNG.to_vec(), true));
        assert_eq!(again.unwrap(), (PNG.to_vec(), true));
    }

    #[test]
    fn given_a_generated_path_outside_the_allowed_roots_should_refuse_it() {
        let (dir, images, root) = generated_fixture();
        let outside = dir.path().join("secret.png");
        std::fs::write(&outside, PNG).unwrap();
        let read = read_generated_at(
            &root,
            &[images],
            "ag-1",
            "img-1",
            &outside.to_string_lossy(),
            0,
        );
        assert!(matches!(read, Err(ChatError::AttachmentNotFound(..))));
    }

    #[test]
    fn given_a_generated_file_that_is_not_the_image_it_names_should_refuse_it() {
        let (_dir, images, root) = generated_fixture();
        let fake = images.join("thread-1").join("exec-2.png");
        std::fs::write(&fake, b"not an image").unwrap();
        let text = images.join("thread-1").join("notes.txt");
        std::fs::write(&text, PNG).unwrap();
        for path in [fake, text] {
            let read = read_generated_at(
                &root,
                std::slice::from_ref(&images),
                "ag-1",
                "img-2",
                &path.to_string_lossy(),
                0,
            );
            assert!(
                matches!(read, Err(ChatError::AttachmentNotFound(..))),
                "{path:?}"
            );
        }
    }

    #[cfg(unix)]
    #[test]
    fn given_a_generated_path_linked_out_of_the_root_should_refuse_it() {
        let (dir, images, root) = generated_fixture();
        let outside = dir.path().join("elsewhere");
        std::fs::create_dir(&outside).unwrap();
        std::fs::write(outside.join("exec-3.png"), PNG).unwrap();
        std::os::unix::fs::symlink(&outside, images.join("linked")).unwrap();
        let path = images.join("linked").join("exec-3.png");
        let read = read_generated_at(
            &root,
            &[images],
            "ag-1",
            "img-3",
            &path.to_string_lossy(),
            0,
        );
        assert!(matches!(read, Err(ChatError::AttachmentNotFound(..))));
    }

    #[test]
    fn given_an_inline_generated_png_should_keep_it_privately_and_serve_it() {
        use base64::Engine as _;
        let (_dir, _images, root) = generated_fixture();
        let data = base64::engine::general_purpose::STANDARD.encode(PNG);

        keep_inline_generated_at(&root, "ag-1", "img-9", &data).unwrap();
        keep_inline_generated_at(&root, "ag-1", "img-9", &data).unwrap();

        assert_eq!(
            read_inline_generated_at(&root, "ag-1", "img-9", 0).unwrap(),
            (PNG.to_vec(), true)
        );
        assert!(matches!(
            read_inline_generated_at(&root, "ag-1", "img-other", 0),
            Err(ChatError::AttachmentNotFound(..))
        ));
    }

    #[test]
    fn given_inline_data_that_is_not_an_image_should_keep_nothing() {
        use base64::Engine as _;
        let (_dir, _images, root) = generated_fixture();
        let text = base64::engine::general_purpose::STANDARD.encode(b"<svg onload=x>");
        assert!(keep_inline_generated_at(&root, "ag-1", "img-x", &text).is_err());
        assert!(keep_inline_generated_at(&root, "ag-1", "img-x", "%%% not base64").is_err());
        assert!(read_inline_generated_at(&root, "ag-1", "img-x", 0).is_err());
    }
}
