//! The hub's project mirror (MESH-MIRROR, D-H9 amended): the offline path
//! for exact-commit placement.
//!
//! The hub keeps a bare mirror per project ID (`<state dir>/mirrors/<project
//! ID>.git`), only for a project it has a checkout of or has in its project
//! settings (MESH-PROJ.6), never for any project ID a caller names. The
//! mirror's origin is always the hub's checkout's remote, set again on every
//! use and sync, and never a URL a caller names; with no checkout the mirror
//! has no origin and keeps only what computers push. It syncs with the hub's own git credentials:
//! on demand when it lacks a commit asked of it (a full fetch at most once
//! per caller per [`FULL_FETCH_EVERY`]), and every [`SYNC_INTERVAL`].
//!
//! Commits travel over mesh sessions as git bundles, base64 in
//! `MirrorChunk` lines ending in `MirrorDone` (length and SHA-256): a
//! location fetches one that carries the commit without what it already
//! holds (`MirrorFetch`), and a computer puts an unpushed commit into the
//! mirror (`MirrorPush`, from `MirrorPublish`) so every location can start
//! from it with no internet. The mirror never pushes to the origin, so
//! publishing work stays its author's choice.
//!
//! A bundle is made and taken through a scratch repository that borrows the
//! real one's objects (`objects/info/alternates`), so no ref is ever written
//! to the repository it is made from. It is taken with `git fetch` under
//! `transfer.fsckObjects` twice (bundle to scratch, then only the commit's
//! closure from scratch to the repository), so a hostile tree (a `.git`
//! entry, say) or objects the commit does not reach never land.
//!
//! Bounds: at most [`MAX_MIRRORS`] mirrors and [`MIRRORS_TOTAL`] bytes on a
//! hub, [`MIRROR_QUOTA`] bytes per mirror (checked before a push is read,
//! against the new objects before they land, and after). Kept commits are
//! `refs/pu/<pushed|fetched>/<unix seconds>/<commit>`; one is dropped once a
//! branch or tag reaches it or after [`KEEP_FOR`], and the mirror is then
//! collected. A mirror unused for [`UNUSED_FOR`], or whose project the hub
//! no longer mirrors, is removed.

use std::path::{Path, PathBuf};
use std::sync::Weak;
use std::time::{Duration, SystemTime};

use base64::Engine as _;
use pu_core::git_identity as gid;
use pu_core::protocol::{MIRROR_UNAVAILABLE, Request, Response, SOURCE_UNAVAILABLE};
use pu_core::types::LaunchedBy;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::Engine;
use super::source::{FULL_FETCH_EVERY, has_commit, is_full_commit, may_fetch_in_full};
use crate::git::{local_git, remote_git_output};

/// Raw bytes per `MirrorChunk` line: base64 keeps a line well under the
/// daemon's 1 MiB message limit.
const CHUNK: usize = 512 * 1024;
/// The largest bundle either side accepts.
const MAX_BUNDLE: u64 = 4 * GIB;
/// The longest line either side reads while a bundle moves.
const LINE_LIMIT: u64 = 1024 * 1024;
/// How long either side waits for the next line of a bundle.
const LINE_DEADLINE: Duration = Duration::from_secs(60);
/// At most this many commits are named as already held.
const MAX_TIPS: usize = 256;
/// How often the hub syncs every mirror it keeps from its origin.
const SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);
const GIB: u64 = 1024 * 1024 * 1024;
/// The most mirrors a hub keeps.
const MAX_MIRRORS: usize = 64;
/// The most bytes all of a hub's mirrors take together.
const MIRRORS_TOTAL: u64 = 64 * GIB;
/// The most bytes one mirror takes.
const MIRROR_QUOTA: u64 = 8 * GIB;
/// How long a pushed or fetched commit no branch reaches is kept.
const KEEP_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// How long a mirror nobody asks of is kept.
const UNUSED_FOR: Duration = Duration::from_secs(30 * 24 * 60 * 60);
/// The file in a mirror whose modification time is its last use.
const USED_MARK: &str = "pu-used";

fn unavailable(message: impl Into<String>) -> Response {
    Response::error(MIRROR_UNAVAILABLE, message)
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_secs())
}

/// The bytes under `path`, links not followed.
async fn dir_size(path: &Path) -> u64 {
    fn walk(path: &Path) -> u64 {
        let Ok(meta) = path.symlink_metadata() else {
            return 0;
        };
        if !meta.is_dir() {
            return meta.len();
        }
        std::fs::read_dir(path)
            .map(|entries| entries.flatten().map(|e| walk(&e.path())).sum())
            .unwrap_or(0)
    }
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || walk(&path))
        .await
        .unwrap_or(0)
}

/// The mirrors in `dir`: `<project ID>.git` folders.
fn mirrors_in(dir: &Path) -> Vec<(String, PathBuf)> {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return Vec::new();
    };
    entries
        .flatten()
        .filter_map(|entry| {
            let path = entry.path();
            let name = path.file_name()?.to_str()?;
            let id = name.strip_suffix(".git")?;
            (path.is_dir() && gid::is_project_id(id)).then(|| (id.to_owned(), path.clone()))
        })
        .collect()
}

/// The commits `repo`'s branches, remote-tracking branches and kept
/// commits point at, at most [`MAX_TIPS`].
async fn tips(repo: &Path) -> Vec<String> {
    let listed = local_git(
        &[
            "for-each-ref",
            "--format=%(objectname)",
            "refs/heads",
            "refs/remotes",
            "refs/pu/pushed",
            "refs/pu/fetched",
        ],
        repo,
    )
    .await
    .unwrap_or_default();
    let mut tips: Vec<String> = Vec::new();
    for tip in listed.lines().map(str::trim).filter(|t| is_full_commit(t)) {
        if !tips.iter().any(|t| t == tip) {
            tips.push(tip.to_owned());
        }
        if tips.len() == MAX_TIPS {
            break;
        }
    }
    tips
}

/// A commit kept in a mirror: its ref, when it was kept, and the commit.
struct Kept {
    name: String,
    at: u64,
    commit: String,
}

async fn kept(repo: &Path) -> Vec<Kept> {
    let listed = local_git(
        &[
            "for-each-ref",
            "--format=%(refname)",
            "refs/pu/pushed",
            "refs/pu/fetched",
        ],
        repo,
    )
    .await
    .unwrap_or_default();
    listed
        .lines()
        .filter_map(|name| {
            let mut parts = name.trim().rsplitn(3, '/');
            let commit = parts.next()?.to_owned();
            let at = parts.next()?.parse().ok()?;
            Some(Kept {
                name: name.trim().to_owned(),
                at,
                commit,
            })
        })
        .collect()
}

/// Keep `commit` in `repo` as `kind` (`pushed` or `fetched`), from now.
async fn keep(repo: &Path, kind: &str, commit: &str) -> Result<(), String> {
    unkeep(repo, Some(kind), commit).await;
    let name = format!("refs/pu/{kind}/{}/{commit}", now_secs());
    local_git(&["update-ref", &name, commit], repo)
        .await
        .map(drop)
        .map_err(|e| e.to_string())
}

/// Stop keeping `commit` in `repo` (as `kind`, or as anything).
async fn unkeep(repo: &Path, kind: Option<&str>, commit: &str) {
    for entry in kept(repo).await {
        let of_kind = kind.is_none_or(|kind| entry.name.starts_with(&format!("refs/pu/{kind}/")));
        if entry.commit == commit && of_kind {
            let _ = local_git(&["update-ref", "-d", &entry.name], repo).await;
        }
    }
}

/// Drop the kept commits of `repo` a branch or tag now reaches, or kept
/// longer than [`KEEP_FOR`]; collect the mirror if any went. Answers how
/// many went.
async fn expire(repo: &Path, now: u64) -> usize {
    let mut dropped = 0;
    for entry in kept(repo).await {
        let stale = now.saturating_sub(entry.at) > KEEP_FOR.as_secs();
        let reached = !stale
            && local_git(
                &[
                    "for-each-ref",
                    "--count=1",
                    "--format=%(refname)",
                    "--contains",
                    &entry.commit,
                    "refs/heads",
                    "refs/tags",
                ],
                repo,
            )
            .await
            .is_ok_and(|out| !out.trim().is_empty());
        if (stale || reached)
            && local_git(&["update-ref", "-d", &entry.name], repo)
                .await
                .is_ok()
        {
            dropped += 1;
        }
    }
    if dropped > 0 {
        let _ = local_git(&["gc", "--quiet"], repo).await;
    }
    dropped
}

/// A scratch bare repository that borrows `repo`'s objects: what is
/// written to it never touches `repo`.
async fn scratch_over(repo: &Path) -> Result<tempfile::TempDir, String> {
    let common = local_git(
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
        repo,
    )
    .await
    .map_err(|e| e.to_string())?;
    let objects = Path::new(common.trim()).join("objects");
    let scratch = tempfile::Builder::new()
        .prefix("pu-mirror-")
        .tempdir()
        .map_err(|e| e.to_string())?;
    local_git(&["init", "--bare", "--quiet"], scratch.path())
        .await
        .map_err(|e| e.to_string())?;
    let alternates = scratch.path().join("objects/info/alternates");
    std::fs::write(&alternates, format!("{}\n", objects.display())).map_err(|e| e.to_string())?;
    Ok(scratch)
}

/// A bundle of `repo`'s `commit` and everything it needs that `not`
/// (commits, ignored where `repo` lacks them) does not reach. Made in a
/// scratch repository: `repo` gets no ref.
async fn create_bundle(
    repo: &Path,
    commit: &str,
    not: &[String],
) -> Result<tempfile::TempPath, String> {
    let mut known = Vec::new();
    for tip in not
        .iter()
        .filter(|t| is_full_commit(t) && *t != commit)
        .take(MAX_TIPS)
    {
        if has_commit(repo, tip).await {
            known.push(tip.clone());
        }
    }
    let scratch = scratch_over(repo).await?;
    // A bundle carries refs, not bare commits: name it in the scratch.
    let name = "refs/pu/bundle";
    local_git(&["update-ref", name, commit], scratch.path())
        .await
        .map_err(|e| e.to_string())?;
    let file = tempfile::Builder::new()
        .prefix("pu-mirror-")
        .suffix(".bundle")
        .tempfile()
        .map(tempfile::NamedTempFile::into_temp_path)
        .map_err(|e| e.to_string())?;
    let path = file.to_string_lossy().into_owned();
    let mut args = vec!["bundle", "create", "--quiet", path.as_str(), name];
    if !known.is_empty() {
        args.push("--not");
        args.extend(known.iter().map(String::as_str));
    }
    local_git(&args, scratch.path())
        .await
        .map_err(|e| e.to_string())?;
    Ok(file)
}

/// Take `commit` from `bundle` into `repo`: only its closure, every object
/// checked as a fetch's would be. With `room`, refused before anything
/// lands when the new objects would take more than that many bytes.
async fn import_bundle(
    repo: &Path,
    bundle: &Path,
    commit: &str,
    room: Option<u64>,
) -> Result<(), String> {
    let scratch = scratch_over(repo).await?;
    let bundle = bundle.to_string_lossy();
    let checked = |from: &str, refspec: &str| {
        [
            "-c",
            "transfer.fsckObjects=true",
            "fetch",
            "--quiet",
            "--no-tags",
            "--no-write-fetch-head",
            "--",
            from,
            refspec,
        ]
        .map(str::to_owned)
    };
    let args = checked(&bundle, "+refs/*:refs/in/*");
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    local_git(&args, scratch.path())
        .await
        .map_err(|e| format!("the bundle was refused: {e}"))?;
    if !has_commit(scratch.path(), commit).await {
        return Err(format!("the bundle did not hold {commit}"));
    }
    if let Some(room) = room {
        let new = dir_size(&scratch.path().join("objects")).await;
        if new > room {
            return Err(format!(
                "it would take {new} bytes, more than the {room} the mirror has room for"
            ));
        }
    }
    let from = scratch.path().to_string_lossy().into_owned();
    let args = checked(&from, commit);
    let args: Vec<&str> = args.iter().map(String::as_str).collect();
    local_git(&args, repo)
        .await
        .map_err(|e| format!("the commit was refused: {e}"))?;
    if !has_commit(repo, commit).await {
        return Err(format!("{commit} did not arrive"));
    }
    Ok(())
}

/// Write `bundle` as `MirrorChunk` lines and a `MirrorDone`.
async fn send_bundle<W: AsyncWrite + Unpin>(writer: &mut W, bundle: &Path) -> std::io::Result<()> {
    let mut file = tokio::fs::File::open(bundle).await?;
    let mut digest = Sha256::new();
    let (mut buf, mut bytes) = (vec![0u8; CHUNK], 0u64);
    loop {
        let mut filled = 0;
        while filled < CHUNK {
            let n = file.read(&mut buf[filled..]).await?;
            if n == 0 {
                break;
            }
            filled += n;
        }
        if filled == 0 {
            break;
        }
        digest.update(&buf[..filled]);
        bytes += filled as u64;
        let data = base64::engine::general_purpose::STANDARD.encode(&buf[..filled]);
        write_line(writer, &Response::MirrorChunk { data }).await?;
    }
    let sha256 = pu_core::mesh::root::hex(&digest.finalize());
    write_line(writer, &Response::MirrorDone { bytes, sha256 }).await
}

async fn write_line<W: AsyncWrite + Unpin>(
    writer: &mut W,
    response: &Response,
) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(response).map_err(std::io::Error::other)?;
    line.push(b'\n');
    writer.write_all(&line).await?;
    writer.flush().await
}

/// The next line from `reader`, as a response.
async fn read_line<R: AsyncBufRead + Unpin>(reader: &mut R) -> Result<Response, String> {
    let mut line = Vec::new();
    let read = tokio::time::timeout(
        LINE_DEADLINE,
        (&mut *reader)
            .take(LINE_LIMIT + 1)
            .read_until(b'\n', &mut line),
    )
    .await;
    match read {
        Err(_) => return Err("the other computer stopped sending".into()),
        Ok(Err(error)) => return Err(error.to_string()),
        Ok(Ok(0)) => return Err("the connection closed".into()),
        Ok(Ok(_)) if line.len() as u64 > LINE_LIMIT => return Err("a line was too long".into()),
        Ok(Ok(_)) => {}
    }
    serde_json::from_slice(&line).map_err(|e| format!("an unreadable line: {e}"))
}

/// Read a bundle of at most `limit` bytes as `MirrorChunk` lines into a
/// temporary file, checking its length and digest against the closing
/// `MirrorDone`. An `Error` line on the way is returned as it is.
async fn receive_bundle<R: AsyncBufRead + Unpin>(
    reader: &mut R,
    limit: u64,
) -> Result<tempfile::TempPath, Response> {
    let refused = |message: String| unavailable(message);
    let file = tempfile::Builder::new()
        .prefix("pu-mirror-")
        .suffix(".bundle")
        .tempfile()
        .map_err(|e| refused(e.to_string()))?;
    let (std_file, path) = file.into_parts();
    let mut out = tokio::fs::File::from_std(std_file);
    let mut digest = Sha256::new();
    let mut bytes = 0u64;
    loop {
        match read_line(reader).await.map_err(refused)? {
            Response::MirrorChunk { data } => {
                let chunk = base64::engine::general_purpose::STANDARD
                    .decode(data.as_bytes())
                    .map_err(|e| refused(format!("a chunk was not base64: {e}")))?;
                bytes += chunk.len() as u64;
                if bytes > limit {
                    return Err(refused(format!(
                        "the bundle is larger than the {limit} bytes there is room for"
                    )));
                }
                digest.update(&chunk);
                out.write_all(&chunk)
                    .await
                    .map_err(|e| refused(e.to_string()))?;
            }
            Response::MirrorDone {
                bytes: said,
                sha256,
            } => {
                out.flush().await.map_err(|e| refused(e.to_string()))?;
                let got = pu_core::mesh::root::hex(&digest.finalize());
                if said != bytes || sha256 != got {
                    return Err(refused("the bundle arrived damaged".into()));
                }
                return Ok(path);
            }
            error @ Response::Error { .. } => return Err(error),
            other => {
                return Err(refused(format!("an unexpected line: {other:?}")));
            }
        }
    }
}

impl Engine {
    fn mirrors_dir(&self) -> Option<PathBuf> {
        self.engine_state()
            .map(|state| state.path().with_file_name("mirrors"))
    }

    /// Whether this computer keeps project mirrors: it is the hub and the
    /// `hubMirror` setting is not off.
    fn keeps_mirrors(&self) -> Result<PathBuf, Box<Response>> {
        if !self.is_mesh_hub() {
            return Err(Box::new(unavailable("this computer is not the mesh hub")));
        }
        let off = pu_core::config::load_global_agent_settings()
            .is_ok_and(|settings| settings.hub_mirror == Some(false));
        if off {
            return Err(Box::new(unavailable(
                "this hub keeps no project mirrors (hubMirror is off)",
            )));
        }
        self.mirrors_dir()
            .ok_or_else(|| Box::new(unavailable("this hub keeps no state to keep mirrors in")))
    }

    /// The raw URL of the identifying remote of this computer's own
    /// checkout of `project_id`, with whatever credentials it is set up
    /// with here.
    async fn checkout_origin(&self, project_id: &str) -> Option<String> {
        for root in self.registered_projects() {
            if self.git_identity(&root).await.project_id.as_deref() != Some(project_id) {
                continue;
            }
            let remote = self.identifying_remote_name(&root).await?;
            if let Ok(url) =
                local_git(&["remote", "get-url", "--", &remote], Path::new(&root)).await
                && !url.is_empty()
            {
                return Some(url);
            }
        }
        None
    }

    /// Whether the hub mirrors `project_id`: it has a checkout of it, or
    /// the project is in its project settings (MESH-PROJ.6).
    async fn mirrors_project(&self, project_id: &str) -> bool {
        let settings = self.project_settings();
        settings.projects.contains_key(project_id)
            || settings.order.iter().any(|id| id == project_id)
            || self.checkout_origin(project_id).await.is_some()
    }

    /// Point `repo`'s origin at the remote of the hub's own checkout of
    /// `project_id`; with no checkout, the mirror has no origin (it keeps
    /// only what computers push) and this answers `false`.
    async fn set_origin(&self, project_id: &str, repo: &Path) -> Result<bool, std::io::Error> {
        let current = local_git(&["config", "--get", "remote.origin.url"], repo)
            .await
            .unwrap_or_default();
        let Some(url) = self.checkout_origin(project_id).await else {
            if !current.trim().is_empty() {
                local_git(&["config", "--unset", "remote.origin.url"], repo).await?;
            }
            return Ok(false);
        };
        if current.trim() != url {
            local_git(&["config", "--", "remote.origin.url", &url], repo).await?;
        }
        Ok(true)
    }

    /// This hub's mirror of `project_id`, made if it has none and there is
    /// room for another, its origin set from the hub's own checkout. Only a
    /// project the hub has a checkout of, or has in its project settings,
    /// gets a mirror: never any project ID a caller names.
    async fn mirror_repo(&self, project_id: &str) -> Result<PathBuf, Response> {
        let dir = self.keeps_mirrors().map_err(|refusal| *refusal)?;
        if !gid::is_project_id(project_id) {
            return Err(Response::error(
                "INVALID_ARGUMENT",
                format!("{project_id:?} is not a project ID"),
            ));
        }
        if !self.mirrors_project(project_id).await {
            return Err(unavailable(format!(
                "this hub has no checkout of {project_id} and it is not in the project settings, \
                 so it keeps no mirror of it"
            )));
        }
        let repo = dir.join(format!("{project_id}.git"));
        let failed = |e: std::io::Error| unavailable(format!("the mirror could not be made: {e}"));
        if !repo.join("HEAD").exists() {
            if mirrors_in(&dir).len() >= MAX_MIRRORS {
                return Err(unavailable(format!(
                    "this hub already keeps {MAX_MIRRORS} project mirrors"
                )));
            }
            if dir_size(&dir).await >= MIRRORS_TOTAL {
                return Err(unavailable(format!(
                    "this hub's mirrors already take {} GiB",
                    MIRRORS_TOTAL / GIB
                )));
            }
            std::fs::create_dir_all(&repo).map_err(failed)?;
            local_git(&["init", "--bare", "--quiet"], &repo)
                .await
                .map_err(failed)?;
        }
        self.set_origin(project_id, &repo).await.map_err(failed)?;
        let _ = std::fs::write(repo.join(USED_MARK), now_secs().to_string());
        Ok(repo)
    }

    /// The bytes a push may still add to `repo`: under its quota and the
    /// hub's total.
    async fn room(&self, repo: &Path) -> u64 {
        let used = dir_size(repo).await;
        let total = match self.mirrors_dir() {
            Some(dir) => dir_size(&dir).await,
            None => used,
        };
        MIRROR_QUOTA
            .saturating_sub(used)
            .min(MIRRORS_TOTAL.saturating_sub(total))
    }

    /// Keep `commit` from `bundle` in `repo` within its `room`; taken back
    /// out if the mirror ends up over its quota all the same.
    async fn keep_bundle(
        &self,
        repo: &Path,
        bundle: &Path,
        commit: &str,
        room: u64,
    ) -> Result<(), String> {
        let _importing = self.lock_repository_fetch(repo).await;
        import_bundle(repo, bundle, commit, Some(room)).await?;
        keep(repo, "pushed", commit).await?;
        if dir_size(repo).await > MIRROR_QUOTA {
            unkeep(repo, None, commit).await;
            let _ = local_git(&["gc", "--quiet", "--prune=now"], repo).await;
            return Err(format!(
                "it took the mirror past its {} GiB quota",
                MIRROR_QUOTA / GIB
            ));
        }
        Ok(())
    }

    /// Sync `repo` from its origin: `commit` by its ID when the server
    /// allows it (kept under `refs/pu/fetched/`), else every branch and tag,
    /// for a caller (`by`) at most once per [`FULL_FETCH_EVERY`].
    async fn sync_mirror(
        &self,
        repo: &Path,
        commit: Option<&str>,
        by: Option<&LaunchedBy>,
    ) -> Result<(), String> {
        let has_origin = local_git(&["config", "--get", "remote.origin.url"], repo)
            .await
            .is_ok_and(|url| !url.trim().is_empty());
        if !has_origin {
            return Err("the hub has no checkout of the project to sync its mirror from".into());
        }
        let _fetching = self.lock_repository_fetch(repo).await;
        if let Some(commit) = commit {
            if has_commit(repo, commit).await {
                return Ok(());
            }
            let by_id = [
                "fetch",
                "--no-tags",
                "--no-write-fetch-head",
                "origin",
                commit,
            ];
            if matches!(remote_git_output(&by_id, repo).await, Ok(o) if o.status.success())
                && has_commit(repo, commit).await
            {
                return keep(repo, "fetched", commit).await;
            }
        }
        if let Some(by) = by
            && !may_fetch_in_full(by, repo)
        {
            return Err(format!(
                "its origin gave no such commit by ID, and was fetched in full for this caller                  under {}s ago",
                FULL_FETCH_EVERY.as_secs()
            ));
        }
        let all = [
            "fetch",
            "--prune",
            "--no-tags",
            "origin",
            "+refs/heads/*:refs/heads/*",
            "+refs/tags/*:refs/tags/*",
        ];
        match remote_git_output(&all, repo).await {
            Ok(output) if output.status.success() => Ok(()),
            Ok(output) => Err(gid::redact_credentials(
                String::from_utf8_lossy(&output.stderr).trim(),
                "",
            )),
            Err(error) => Err(error.to_string()),
        }
    }

    /// A bundle from this hub's mirror of `project_id` holding `commit`,
    /// synced from the origin first when the mirror lacks it.
    async fn mirror_bundle(
        &self,
        project_id: &str,
        commit: &str,
        have: &[String],
        by: &LaunchedBy,
    ) -> Result<tempfile::TempPath, Response> {
        if !is_full_commit(commit) {
            return Err(Response::error(
                "INVALID_ARGUMENT",
                format!("{commit:?} is not a full commit ID"),
            ));
        }
        let repo = self.mirror_repo(project_id).await?;
        if !has_commit(&repo, commit).await {
            let synced = self.sync_mirror(&repo, Some(commit), Some(by)).await;
            if !has_commit(&repo, commit).await {
                let why = synced
                    .err()
                    .unwrap_or_else(|| "its origin does not have it".into());
                return Err(Response::error(
                    SOURCE_UNAVAILABLE,
                    format!("the hub's mirror does not have {commit} ({why})"),
                ));
            }
        }
        create_bundle(&repo, commit, have)
            .await
            .map_err(|e| unavailable(format!("the hub could not bundle {commit}: {e}")))
    }

    /// `MirrorFetch` on the hub, for `by`: the bundle, or the refusal, on
    /// `writer`.
    pub(crate) async fn serve_mirror_fetch<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut W,
        request: &Request,
        by: &LaunchedBy,
    ) -> std::io::Result<()> {
        let Request::MirrorFetch {
            project_id,
            commit,
            have,
        } = request
        else {
            return Ok(());
        };
        match self.mirror_bundle(project_id, commit, have, by).await {
            Ok(bundle) => send_bundle(writer, &bundle).await,
            Err(refusal) => write_line(writer, &refusal).await,
        }
    }

    /// `MirrorPush` on the hub: say what the mirror has, then take the
    /// caller's bundle, within the mirror's room, and keep the commit.
    pub(crate) async fn serve_mirror_push<R, W>(
        &self,
        reader: &mut R,
        writer: &mut W,
        request: &Request,
    ) -> std::io::Result<()>
    where
        R: AsyncBufRead + Unpin,
        W: AsyncWrite + Unpin,
    {
        let Request::MirrorPush { project_id, commit } = request else {
            return Ok(());
        };
        if !is_full_commit(commit) {
            let refusal = Response::error(
                "INVALID_ARGUMENT",
                format!("{commit:?} is not a full commit ID"),
            );
            return write_line(writer, &refusal).await;
        }
        let repo = match self.mirror_repo(project_id).await {
            Ok(repo) => repo,
            Err(refusal) => return write_line(writer, &refusal).await,
        };
        if has_commit(&repo, commit).await {
            let _ = keep(&repo, "pushed", commit).await;
            return write_line(
                writer,
                &Response::MirrorPushReady {
                    has: true,
                    tips: vec![],
                },
            )
            .await;
        }
        let room = self.room(&repo).await;
        if room == 0 {
            let full = unavailable(format!("the hub's mirror of {project_id} is full"));
            return write_line(writer, &full).await;
        }
        let ready = Response::MirrorPushReady {
            has: false,
            tips: tips(&repo).await,
        };
        write_line(writer, &ready).await?;
        let answer = match receive_bundle(reader, room.min(MAX_BUNDLE)).await {
            Ok(bundle) => match self.keep_bundle(&repo, &bundle, commit, room).await {
                Ok(()) => Response::Ok,
                Err(why) => unavailable(format!("the hub could not keep {commit}: {why}")),
            },
            Err(refusal) => refusal,
        };
        write_line(writer, &answer).await
    }

    /// The hub's member ID, when the mesh has one.
    fn mirror_hub(&self) -> Result<String, Box<Response>> {
        self.mesh_policy()
            .and_then(|policy| policy.hub.clone())
            .ok_or_else(|| Box::new(unavailable("this mesh has no hub to keep a mirror")))
    }

    fn is_me(&self, member: &str) -> bool {
        self.mesh_identity()
            .is_ok_and(|identity| identity.me.member_id == member)
    }

    /// Fetch `commit` into `root` for `by` from the hub's mirror of
    /// `project_id`: over the mesh, or from this computer's own mirror on
    /// the hub.
    pub(super) async fn fetch_from_mirror(
        &self,
        root: &Path,
        hub: &str,
        project_id: &str,
        commit: &str,
        by: &LaunchedBy,
    ) -> Result<(), String> {
        let have = tips(root).await;
        let bundle = if self.is_me(hub) {
            self.mirror_bundle(project_id, commit, &have, by)
                .await
                .map_err(|refusal| refusal_text(&refusal))?
        } else {
            let engine = self.mesh_arc().ok_or("this computer is not in a mesh")?;
            let route = engine.mesh_route(hub).await.map_err(|e| e.message)?;
            let (read, mut write, _in_use) = route.open().await.map_err(|e| e.message)?;
            let request = Request::MirrorFetch {
                project_id: project_id.to_owned(),
                commit: commit.to_owned(),
                have,
            };
            let mut line = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
            line.push(b'\n');
            write.write_all(&line).await.map_err(|e| e.to_string())?;
            let mut reader = tokio::io::BufReader::new(read);
            receive_bundle(&mut reader, MAX_BUNDLE)
                .await
                .map_err(|refusal| refusal_text(&refusal))?
        };
        let _fetching = self.lock_repository_fetch(root).await;
        import_bundle(root, &bundle, commit, None).await
    }

    /// `MirrorPublish`: put `commit` from `project_root` into the hub's
    /// mirror of the project.
    pub(super) async fn handle_mirror_publish(&self, project_root: &str, commit: &str) -> Response {
        let root = Path::new(project_root);
        if !is_full_commit(commit) || !has_commit(root, commit).await {
            return Response::error(
                "INVALID_ARGUMENT",
                format!("{commit:?} is not a full commit ID in this repository"),
            );
        }
        let Some(project_id) = self.git_identity(project_root).await.project_id else {
            return Response::error("INVALID_ARGUMENT", "this project has no ID");
        };
        let hub = match self.mirror_hub() {
            Ok(hub) => hub,
            Err(refusal) => return *refusal,
        };
        if self.is_me(&hub) {
            let repo = match self.mirror_repo(&project_id).await {
                Ok(repo) => repo,
                Err(refusal) => return refusal,
            };
            let kept = async {
                if has_commit(&repo, commit).await {
                    return keep(&repo, "pushed", commit).await;
                }
                let bundle = create_bundle(root, commit, &tips(&repo).await).await?;
                let room = self.room(&repo).await;
                self.keep_bundle(&repo, &bundle, commit, room).await
            };
            return match kept.await {
                Ok(()) => Response::Ok,
                Err(why) => unavailable(format!("the mirror could not keep {commit}: {why}")),
            };
        }
        match self.push_to_hub(root, &hub, &project_id, commit).await {
            Ok(()) => Response::Ok,
            Err(refusal) => refusal,
        }
    }

    async fn push_to_hub(
        &self,
        root: &Path,
        hub: &str,
        project_id: &str,
        commit: &str,
    ) -> Result<(), Response> {
        let failed =
            |message: String| unavailable(format!("the hub could not be reached: {message}"));
        let engine = self
            .mesh_arc()
            .ok_or_else(|| unavailable("this computer is not in a mesh"))?;
        let route = engine
            .mesh_route(hub)
            .await
            .map_err(|e| failed(e.message))?;
        let (read, mut write, _in_use) = route.open().await.map_err(|e| failed(e.message))?;
        let request = Request::MirrorPush {
            project_id: project_id.to_owned(),
            commit: commit.to_owned(),
        };
        let mut line = serde_json::to_vec(&request).map_err(|e| failed(e.to_string()))?;
        line.push(b'\n');
        write
            .write_all(&line)
            .await
            .map_err(|e| failed(e.to_string()))?;
        let mut reader = tokio::io::BufReader::new(read);
        let tips = match read_line(&mut reader).await.map_err(failed)? {
            Response::MirrorPushReady { has: true, .. } => return Ok(()),
            Response::MirrorPushReady { has: false, tips } => tips,
            error @ Response::Error { .. } => return Err(error),
            other => return Err(failed(format!("an unexpected answer: {other:?}"))),
        };
        let bundle = create_bundle(root, commit, &tips)
            .await
            .map_err(|e| unavailable(format!("{commit} could not be bundled: {e}")))?;
        send_bundle(&mut write, &bundle)
            .await
            .map_err(|e| failed(e.to_string()))?;
        match read_line(&mut reader).await.map_err(failed)? {
            Response::Ok => Ok(()),
            error @ Response::Error { .. } => Err(error),
            other => Err(failed(format!("an unexpected answer: {other:?}"))),
        }
    }

    /// One round of upkeep over the mirrors in `dir`: remove those unused
    /// for [`UNUSED_FOR`] or whose project the hub no longer mirrors; sync
    /// the rest from their origin (when they have one) and expire their
    /// kept commits.
    async fn tend_mirrors(&self, dir: &Path, now: u64) {
        for (project_id, repo) in mirrors_in(dir) {
            let used = std::fs::read_to_string(repo.join(USED_MARK))
                .ok()
                .and_then(|at| at.trim().parse::<u64>().ok())
                .unwrap_or(0);
            let unused = now.saturating_sub(used) > UNUSED_FOR.as_secs();
            if unused || !self.mirrors_project(&project_id).await {
                let _fetching = self.lock_repository_fetch(&repo).await;
                if let Err(error) = std::fs::remove_dir_all(&repo) {
                    tracing::info!(mirror = %repo.display(), %error, "mirror not removed");
                }
                continue;
            }
            let has_origin = matches!(self.set_origin(&project_id, &repo).await, Ok(true));
            if has_origin && let Err(why) = self.sync_mirror(&repo, None, None).await {
                tracing::info!(mirror = %repo.display(), "mirror sync failed: {why}");
            }
            let _fetching = self.lock_repository_fetch(&repo).await;
            expire(&repo, now).await;
        }
    }
}

fn refusal_text(response: &Response) -> String {
    match response {
        Response::Error { code, message, .. } => format!("{message} ({code})"),
        other => format!("{other:?}"),
    }
}

/// On the hub, tend every mirror every [`SYNC_INTERVAL`], so the mirror
/// has what an offline mesh will ask for and nothing it no longer needs.
pub(crate) async fn upkeep(engine: Weak<Engine>) {
    let mut every = tokio::time::interval(SYNC_INTERVAL);
    every.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    every.tick().await;
    loop {
        every.tick().await;
        let Some(engine) = engine.upgrade() else {
            return;
        };
        let Ok(dir) = engine.keeps_mirrors() else {
            continue;
        };
        engine.tend_mirrors(&dir, now_secs()).await;
    }
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
