//! What a page is opened by: an address, or a file on this machine.

use std::path::Path;

/// A local file as it was named (`./index.html`, `~/.pu/designs/x/index.html`)
/// as a `file://` URL; anything else as it is. `cwd` is what it is relative
/// to, and `None` where this machine's files mean nothing.
pub fn page_address(url: &str, cwd: Option<&Path>) -> String {
    let Some(cwd) = cwd else {
        return url.to_string();
    };
    let expanded = match url.strip_prefix("~/") {
        Some(rest) => match pu_core::paths::home_dir() {
            Ok(home) => home.join(rest),
            Err(_) => return url.to_string(),
        },
        None => cwd.join(url),
    };
    match pu_core::canon::canonicalize(&expanded) {
        Ok(path) if path.is_file() => file_url(&path),
        _ => url.to_string(),
    }
}

fn file_url(path: &Path) -> String {
    let path = path.to_string_lossy().replace('\\', "/");
    let encoded: String = path
        .chars()
        .map(|c| match c {
            ' ' => "%20".to_string(),
            '#' => "%23".to_string(),
            '?' => "%3F".to_string(),
            '%' => "%25".to_string(),
            c => c.to_string(),
        })
        .collect();
    if encoded.starts_with('/') {
        format!("file://{encoded}")
    } else {
        format!("file:///{encoded}")
    }
}
