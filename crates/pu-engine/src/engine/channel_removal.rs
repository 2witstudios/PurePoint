//! The project channel was removed. A previous daemon kept it in each
//! project's `.pu/channel.json` (and in `~/.pu/` for one run from the home
//! directory), beside a lock file and, after an interrupted write,
//! `channel.json.tmp.*` leftovers; the daemon deletes them once at start.
use std::path::Path;
use std::sync::Arc;

use pu_core::paths;

use super::Engine;

impl Engine {
    pub fn start_channel_removal(self: &Arc<Self>) {
        let engine = Arc::clone(self);
        tokio::spawn(async move {
            if let Ok(dir) = paths::global_pu_dir() {
                remove_channel_files(&dir).await;
            }
            for root in engine.registered_projects() {
                remove_channel_files(&paths::pu_dir(Path::new(&root))).await;
            }
        });
    }
}

async fn remove_channel_files(pu_dir: &Path) {
    let Ok(mut entries) = tokio::fs::read_dir(pu_dir).await else {
        return;
    };
    while let Ok(Some(entry)) = entries.next_entry().await {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        if name != "channel.json"
            && name != "channel.json.lock"
            && !name.starts_with("channel.json.tmp.")
        {
            continue;
        }
        let path = entry.path();
        match tokio::fs::remove_file(&path).await {
            Ok(()) => tracing::info!(path = %path.display(), "removed project channel file"),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            Err(error) => {
                tracing::warn!(path = %path.display(), %error, "could not remove project channel file");
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[tokio::test]
    async fn given_channel_files_should_remove_only_them() {
        let tmp = tempfile::tempdir().unwrap();
        let pu = tmp.path().join(".pu");
        std::fs::create_dir_all(&pu).unwrap();
        for name in ["channel.json", "channel.json.lock", "channel.json.tmp.0b6c"] {
            std::fs::write(pu.join(name), "{}").unwrap();
        }
        std::fs::write(pu.join("workspaces.json"), "{}").unwrap();
        std::fs::write(pu.join("channels.txt"), "keep").unwrap();

        super::remove_channel_files(&pu).await;
        super::remove_channel_files(&pu).await;

        let mut left: Vec<_> = std::fs::read_dir(&pu)
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        left.sort();
        assert_eq!(left, ["channels.txt", "workspaces.json"]);
    }
}
