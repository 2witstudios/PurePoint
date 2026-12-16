//! The hub's project mirror (MESH-MIRROR, D-H9 amended): the offline path
//! for exact-commit placement.
//!
//! The hub keeps a bare mirror per project ID, made the first time a
//! location asks for one (`<state dir>/mirrors/<project ID>.git`). It
//! syncs from the project's origin with the hub's own git credentials: on
//! demand when it lacks a commit asked of it, and every
//! [`SYNC_INTERVAL`] for every mirror it keeps. The origin is the remote
//! of the hub's own checkout of the project, else the network URL a
//! location named, accepted only when its remote key is the project's ID.
//!
//! Commits travel over mesh sessions as git bundles, base64 in
//! `MirrorChunk` lines ending in `MirrorDone` (length and SHA-256): a
//! location fetches one that carries the commit without what it already
//! holds (`MirrorFetch`), and a computer puts an unpushed commit into the
//! mirror (`MirrorPush`, from `MirrorPublish`) so every location can start
//! from it with no internet. Pushed commits are kept under
//! `refs/pu/pushed/<commit>`; the mirror never pushes to the origin, so
//! publishing work stays its author's choice.

use std::path::{Path, PathBuf};
use std::sync::{Arc, Weak};
use std::time::Duration;

use base64::Engine as _;
use pu_core::git_identity as gid;
use pu_core::protocol::{MIRROR_UNAVAILABLE, Request, Response, SOURCE_UNAVAILABLE};
use sha2::{Digest, Sha256};
use tokio::io::{AsyncBufRead, AsyncBufReadExt, AsyncReadExt, AsyncWrite, AsyncWriteExt};

use super::Engine;
use super::source::{has_commit, is_full_commit};
use crate::git::{local_git, remote_git_output};

/// Raw bytes per `MirrorChunk` line: base64 keeps a line well under the
/// daemon's 1 MiB message limit.
const CHUNK: usize = 512 * 1024;
/// The largest bundle either side accepts.
const MAX_BUNDLE: u64 = 4 * 1024 * 1024 * 1024;
/// The longest line either side reads while a bundle moves.
const LINE_LIMIT: u64 = 1024 * 1024;
/// How long either side waits for the next line of a bundle.
const LINE_DEADLINE: Duration = Duration::from_secs(60);
/// At most this many commits are named as already held.
const MAX_TIPS: usize = 256;
/// How often the hub syncs every mirror it keeps from its origin.
const SYNC_INTERVAL: Duration = Duration::from_secs(15 * 60);

fn unavailable(message: impl Into<String>) -> Response {
    Response::error(MIRROR_UNAVAILABLE, message)
}

/// The network URL `url` as the hub may fetch it for `project_id`: no
/// credentials, not a path on the hub, and its remote key is the
/// project's ID (so a caller cannot point a project's mirror elsewhere).
fn verified_origin(project_id: &str, url: &str) -> Option<String> {
    if gid::local_remote_path(url).is_some() || gid::carries_credentials(url) {
        return None;
    }
    let key = gid::remote_key(url)?;
    (gid::project_id(&key) == project_id).then(|| url.to_owned())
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

/// A bundle in `repo` holding `commit` and everything it needs that `not`
/// (commits, ignored where `repo` lacks them) does not reach.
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
    // A bundle carries refs, not bare commits: name it for the moment.
    let name = format!("refs/pu/bundle/{}", pu_core::id::session_id());
    local_git(&["update-ref", &name, commit], repo)
        .await
        .map_err(|e| e.to_string())?;
    let file = tempfile::Builder::new()
        .prefix("pu-mirror-")
        .suffix(".bundle")
        .tempfile()
        .map(tempfile::NamedTempFile::into_temp_path)
        .map_err(|e| e.to_string());
    let made = match &file {
        Ok(path) => {
            let path = path.to_string_lossy().into_owned();
            let mut args = vec!["bundle", "create", "--quiet", path.as_str(), name.as_str()];
            if !known.is_empty() {
                args.push("--not");
                args.extend(known.iter().map(String::as_str));
            }
            local_git(&args, repo).await.map_err(|e| e.to_string())
        }
        Err(error) => Err(error.clone()),
    };
    let _ = local_git(&["update-ref", "-d", &name], repo).await;
    made?;
    file
}

/// Unpack `bundle` into `repo` and check that `commit` arrived; with
/// `keep`, name it there so it is never collected.
async fn import_bundle(repo: &Path, bundle: &Path, commit: &str, keep: bool) -> Result<(), String> {
    let bundle = bundle.to_string_lossy();
    // Objects from another computer are checked as a fetch's would be.
    local_git(
        &[
            "-c",
            "transfer.fsckObjects=true",
            "bundle",
            "unbundle",
            &bundle,
        ],
        repo,
    )
    .await
    .map_err(|e| e.to_string())?;
    if !has_commit(repo, commit).await {
        return Err(format!("the bundle did not hold {commit}"));
    }
    if keep {
        let name = format!("refs/pu/pushed/{commit}");
        local_git(&["update-ref", &name, commit], repo)
            .await
            .map_err(|e| e.to_string())?;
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

/// Read a bundle as `MirrorChunk` lines into a temporary file, checking its
/// length and digest against the closing `MirrorDone`. An `Error` line on
/// the way is returned as it is.
async fn receive_bundle<R: AsyncBufRead + Unpin>(
    reader: &mut R,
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
                if bytes > MAX_BUNDLE {
                    return Err(refused("the bundle is larger than 4 GiB".into()));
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

    /// This hub's mirror of `project_id`, made if it has none, with an
    /// origin when one is known.
    async fn mirror_repo(
        &self,
        project_id: &str,
        remote_url: Option<&str>,
    ) -> Result<PathBuf, Response> {
        let dir = self.keeps_mirrors().map_err(|refusal| *refusal)?;
        if !gid::is_project_id(project_id) {
            return Err(Response::error(
                "INVALID_ARGUMENT",
                format!("{project_id:?} is not a project ID"),
            ));
        }
        let repo = dir.join(format!("{project_id}.git"));
        let failed = |e: std::io::Error| unavailable(format!("the mirror could not be made: {e}"));
        if !repo.join("HEAD").exists() {
            std::fs::create_dir_all(&repo).map_err(failed)?;
            local_git(&["init", "--bare", "--quiet"], &repo)
                .await
                .map_err(failed)?;
        }
        let has_origin = local_git(&["config", "--get", "remote.origin.url"], &repo)
            .await
            .is_ok_and(|url| !url.is_empty());
        if !has_origin {
            let origin = match self.checkout_origin(project_id).await {
                Some(url) => Some(url),
                None => remote_url.and_then(|url| verified_origin(project_id, url)),
            };
            if let Some(url) = origin {
                local_git(&["config", "--", "remote.origin.url", &url], &repo)
                    .await
                    .map_err(failed)?;
            }
        }
        Ok(repo)
    }

    /// Sync `repo` from its origin: `commit` by its ID when the server
    /// allows it (kept under `refs/pu/fetched/`), else every branch and tag.
    async fn sync_mirror(&self, repo: &Path, commit: Option<&str>) -> Result<(), String> {
        let has_origin = local_git(&["config", "--get", "remote.origin.url"], repo)
            .await
            .is_ok_and(|url| !url.is_empty());
        if !has_origin {
            return Err("the mirror has no origin to sync from".into());
        }
        let _fetching = self.lock_repository_fetch(repo).await;
        if let Some(commit) = commit {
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
                let name = format!("refs/pu/fetched/{commit}");
                let _ = local_git(&["update-ref", &name, commit], repo).await;
                return Ok(());
            }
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
        remote_url: Option<&str>,
    ) -> Result<tempfile::TempPath, Response> {
        if !is_full_commit(commit) {
            return Err(Response::error(
                "INVALID_ARGUMENT",
                format!("{commit:?} is not a full commit ID"),
            ));
        }
        let repo = self.mirror_repo(project_id, remote_url).await?;
        if !has_commit(&repo, commit).await {
            let synced = self.sync_mirror(&repo, Some(commit)).await;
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

    /// `MirrorFetch` on the hub: the bundle, or the refusal, on `writer`.
    pub(crate) async fn serve_mirror_fetch<W: AsyncWrite + Unpin>(
        &self,
        writer: &mut W,
        request: &Request,
    ) -> std::io::Result<()> {
        let Request::MirrorFetch {
            project_id,
            commit,
            have,
            remote_url,
        } = request
        else {
            return Ok(());
        };
        match self
            .mirror_bundle(project_id, commit, have, remote_url.as_deref())
            .await
        {
            Ok(bundle) => send_bundle(writer, &bundle).await,
            Err(refusal) => write_line(writer, &refusal).await,
        }
    }

    /// `MirrorPush` on the hub: say what the mirror has, then take the
    /// caller's bundle and keep the commit.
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
        let Request::MirrorPush {
            project_id,
            commit,
            remote_url,
        } = request
        else {
            return Ok(());
        };
        if !is_full_commit(commit) {
            let refusal = Response::error(
                "INVALID_ARGUMENT",
                format!("{commit:?} is not a full commit ID"),
            );
            return write_line(writer, &refusal).await;
        }
        let repo = match self.mirror_repo(project_id, remote_url.as_deref()).await {
            Ok(repo) => repo,
            Err(refusal) => return write_line(writer, &refusal).await,
        };
        if has_commit(&repo, commit).await {
            let _ = local_git(
                &["update-ref", &format!("refs/pu/pushed/{commit}"), commit],
                &repo,
            )
            .await;
            return write_line(
                writer,
                &Response::MirrorPushReady {
                    has: true,
                    tips: vec![],
                },
            )
            .await;
        }
        let ready = Response::MirrorPushReady {
            has: false,
            tips: tips(&repo).await,
        };
        write_line(writer, &ready).await?;
        let answer = match receive_bundle(reader).await {
            Ok(bundle) => {
                let _importing = self.lock_repository_fetch(&repo).await;
                match import_bundle(&repo, &bundle, commit, true).await {
                    Ok(()) => Response::Ok,
                    Err(why) => unavailable(format!("the hub could not keep {commit}: {why}")),
                }
            }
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

    /// Fetch `commit` into `root` from the hub's mirror of `project_id`:
    /// over the mesh, or from this computer's own mirror on the hub.
    pub(super) async fn fetch_from_mirror(
        &self,
        root: &Path,
        hub: &str,
        project_id: &str,
        remote_url: Option<&str>,
        commit: &str,
    ) -> Result<(), String> {
        let have = tips(root).await;
        let bundle = if self.is_me(hub) {
            self.mirror_bundle(project_id, commit, &have, remote_url)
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
                remote_url: remote_url.map(str::to_owned),
            };
            let mut line = serde_json::to_vec(&request).map_err(|e| e.to_string())?;
            line.push(b'\n');
            write.write_all(&line).await.map_err(|e| e.to_string())?;
            let mut reader = tokio::io::BufReader::new(read);
            receive_bundle(&mut reader)
                .await
                .map_err(|refusal| refusal_text(&refusal))?
        };
        let _fetching = self.lock_repository_fetch(root).await;
        import_bundle(root, &bundle, commit, false).await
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
        let identity = self.git_identity(project_root).await;
        let Some(project_id) = identity.project_id else {
            return Response::error("INVALID_ARGUMENT", "this project has no ID");
        };
        let hub = match self.mirror_hub() {
            Ok(hub) => hub,
            Err(refusal) => return *refusal,
        };
        let remote_url = identity.remote_url;
        if self.is_me(&hub) {
            let repo = match self.mirror_repo(&project_id, remote_url.as_deref()).await {
                Ok(repo) => repo,
                Err(refusal) => return refusal,
            };
            let kept = async {
                let bundle = create_bundle(root, commit, &tips(&repo).await).await?;
                let _importing = self.lock_repository_fetch(&repo).await;
                import_bundle(&repo, &bundle, commit, true).await
            };
            return match kept.await {
                Ok(()) => Response::Ok,
                Err(why) => unavailable(format!("the mirror could not keep {commit}: {why}")),
            };
        }
        match self
            .push_to_hub(root, &hub, &project_id, remote_url, commit)
            .await
        {
            Ok(()) => Response::Ok,
            Err(refusal) => refusal,
        }
    }

    async fn push_to_hub(
        &self,
        root: &Path,
        hub: &str,
        project_id: &str,
        remote_url: Option<String>,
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
            remote_url,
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
}

fn refusal_text(response: &Response) -> String {
    match response {
        Response::Error { code, message, .. } => format!("{message} ({code})"),
        other => format!("{other:?}"),
    }
}

/// On the hub, sync every mirror from its origin every [`SYNC_INTERVAL`],
/// so the mirror has what an offline mesh will ask for.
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
        sync_all(&engine, &dir).await;
    }
}

async fn sync_all(engine: &Arc<Engine>, dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let repo = entry.path();
        if repo.extension().is_some_and(|ext| ext == "git")
            && let Err(why) = engine.sync_mirror(&repo, None).await
        {
            tracing::info!(mirror = %repo.display(), "mirror sync failed: {why}");
        }
    }
}

#[cfg(test)]
#[path = "mirror_tests.rs"]
mod tests;
