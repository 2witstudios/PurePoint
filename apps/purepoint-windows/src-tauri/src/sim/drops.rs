//! App files dropped on a simulator pane (SIM-35, contract C6).
//!
//! The window's native drag and drop is off (REQ-WINAPP-066), so WebView2 hands the page a
//! dropped file's bytes but not its path. A pane whose simulator is on this computer sends the
//! bytes here; they are written to a folder of their own under the temp folder, and the pane
//! asks its daemon to `install` that path, then `launch` the app it answers. Once that is over
//! the copy is deleted ([`forget`]).

use std::path::{Path, PathBuf};

use tauri::ipc::{InvokeBody, Request};

use crate::daemon::client::DaemonError;

/// Where dropped files are copied, one folder per drop.
pub fn drops_root() -> PathBuf {
    std::env::temp_dir().join("purepoint-sim-drops")
}

/// The file's own name, without any folder it names: what is written is always inside its
/// drop's folder.
fn file_name(name: &str) -> Option<String> {
    let name = Path::new(name.trim())
        .file_name()?
        .to_string_lossy()
        .into_owned();
    (!name.is_empty() && name != "." && name != "..").then_some(name)
}

/// Writes `bytes` as `name` in a new folder under `root`, and returns the file's path.
pub fn save(root: &Path, name: &str, bytes: &[u8]) -> Result<PathBuf, DaemonError> {
    let name = file_name(name)
        .ok_or_else(|| DaemonError::InvalidRequest("the dropped file has no name".into()))?;
    let folder = root.join(uuid::Uuid::new_v4().simple().to_string());
    std::fs::create_dir_all(&folder).map_err(|e| DaemonError::Io(e.to_string()))?;
    let path = folder.join(name);
    std::fs::write(&path, bytes).map_err(|e| DaemonError::Io(e.to_string()))?;
    Ok(path)
}

/// Whether `name` is a drop's own folder name: a UUID's 32 hex digits, as [`save`] makes.
fn drop_folder_name(name: &std::ffi::OsStr) -> bool {
    let name = name.to_string_lossy();
    name.len() == 32 && name.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Deletes a drop's copy and its folder: only a folder directly under `root` named as [`save`]
/// names one, so `<root>/../x` (whose folder's parent is `root` too) deletes nothing.
pub fn forget(root: &Path, path: &Path) -> bool {
    let Some(folder) = path.parent() else {
        return false;
    };
    let ours = folder.parent() == Some(root) && folder.file_name().is_some_and(drop_folder_name);
    ours && std::fs::remove_dir_all(folder).is_ok()
}

/// Deletes every drop under `root`: the app does at start, for what a crash left behind.
pub fn clear(root: &Path) {
    let Ok(entries) = std::fs::read_dir(root) else {
        return;
    };
    for entry in entries.flatten() {
        if drop_folder_name(&entry.file_name()) {
            let _ = std::fs::remove_dir_all(entry.path());
        }
    }
}

/// Save a dropped file: the body is its bytes, the `x-file-name` header its name (URI
/// encoded). Returns the path of the copy on this computer. Written off the window's thread,
/// since an app can be large.
#[tauri::command(async)]
pub async fn sim_save_drop(request: Request<'_>) -> Result<String, DaemonError> {
    let InvokeBody::Raw(bytes) = request.body() else {
        return Err(DaemonError::InvalidRequest(
            "expected the file's bytes".into(),
        ));
    };
    let name = request
        .headers()
        .get("x-file-name")
        .and_then(|value| value.to_str().ok())
        .map(percent_decoded)
        .unwrap_or_default();
    let bytes = bytes.clone();
    tauri::async_runtime::spawn_blocking(move || save(&drops_root(), &name, &bytes))
        .await
        .map_err(|error| DaemonError::Io(error.to_string()))?
        .map(|path| path.to_string_lossy().into_owned())
}

/// Delete a dropped file's copy once it was installed (or refused).
#[tauri::command]
pub fn sim_forget_drop(path: String) -> bool {
    forget(&drops_root(), Path::new(&path))
}

/// `encodeURIComponent`'s inverse; a broken escape is kept as it is.
fn percent_decoded(text: &str) -> String {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let Some(byte) = text
                .get(i + 1..i + 3)
                .and_then(|hex| u8::from_str_radix(hex, 16).ok())
        {
            out.push(byte);
            i += 3;
            continue;
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_dropped_file_should_copy_it_into_a_folder_of_its_own_and_forget_it() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drops");
        let path = save(&root, "My App.apk", b"PK\x03\x04").unwrap();
        assert_eq!(path.file_name().unwrap(), "My App.apk");
        assert_eq!(path.parent().unwrap().parent().unwrap(), root);
        assert_eq!(std::fs::read(&path).unwrap(), b"PK\x03\x04");
        // A second drop of the same name gets its own folder.
        let again = save(&root, "My App.apk", b"x").unwrap();
        assert_ne!(again, path);
        assert!(forget(&root, &path));
        assert!(!path.exists() && !path.parent().unwrap().exists());
        assert!(again.exists());
    }

    #[test]
    fn given_a_name_with_folders_should_write_only_inside_its_drop() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drops");
        let path = save(&root, "../../evil.apk", b"x").unwrap();
        assert_eq!(path.file_name().unwrap(), "evil.apk");
        assert!(path.starts_with(&root));
        assert!(save(&root, "..", b"x").is_err());
        assert!(save(&root, "  ", b"x").is_err());
        // Nothing outside a drop's own folder is deleted.
        let outside = dir.path().join("keep.txt");
        std::fs::write(&outside, "x").unwrap();
        assert!(!forget(&root, &outside));
        assert!(outside.exists());
        // `<root>/../x`: its folder's parent is `root` as well, but it is no drop's folder.
        assert!(!forget(&root, &root.join("..").join("keep.txt")));
        assert!(outside.exists() && root.exists());
        // Nor is a folder under `root` that `save` did not make.
        let other = root.join("not-a-drop");
        std::fs::create_dir_all(&other).unwrap();
        assert!(!forget(&root, &other.join("x")));
        assert!(other.exists());
    }

    #[test]
    fn given_drops_a_crash_left_should_clear_them_and_nothing_else() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().join("drops");
        let left = save(&root, "Left.apk", b"x").unwrap();
        let other = root.join("not-a-drop");
        std::fs::create_dir_all(&other).unwrap();
        clear(&root);
        assert!(!left.exists() && !left.parent().unwrap().exists());
        assert!(other.exists());
        clear(&dir.path().join("none"));
    }

    #[test]
    fn given_an_encoded_name_should_decode_it() {
        assert_eq!(percent_decoded("My%20App%20%C3%A9.apk"), "My App é.apk");
        assert_eq!(percent_decoded("100%.apk"), "100%.apk");
    }
}
