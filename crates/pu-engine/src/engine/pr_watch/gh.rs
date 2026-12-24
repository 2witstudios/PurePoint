//! Reading pull requests through the signed-in `gh` CLI: no stored token. One
//! GraphQL query finds a branch's open pull request, one reads it.

use std::future::Future;
use std::io;
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{
    Author, Check, CheckOutcome, Comment, Mergeable, PrReading, PrState, Review, ReviewVerdict,
};

/// How long one `gh` or `git` command may take.
const COMMAND_TIMEOUT: Duration = Duration::from_secs(60);
/// The longest failure detail kept from stderr, in characters.
const DETAIL_MAX_CHARS: usize = 300;

/// Why a read gave no answer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum GhError {
    /// `gh` isn't installed.
    Missing,
    /// `gh` has no signed-in account.
    SignedOut,
    /// GitHub asked us to slow down; not a failure.
    RateLimited,
    /// Anything else, with what `gh` said.
    Failed(String),
}

/// What a finished command printed.
#[derive(Debug, Clone, Default)]
pub(crate) struct Output {
    pub code: Option<i32>,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// Runs `gh` and `git`. Tests answer with a fake; nothing in a test reaches
/// GitHub.
pub(crate) trait Runner: Send + Sync {
    fn run(
        &self,
        program: &str,
        cwd: &Path,
        args: &[String],
    ) -> impl Future<Output = io::Result<Output>> + Send;
}

/// The real programs, found on the login shell's `PATH` as `git_exec` finds
/// them: the daemon may run under launchd with a minimal one (C3.5).
#[derive(Debug, Clone, Default)]
pub(crate) struct Programs {
    pub path: Option<String>,
}

impl Programs {
    /// How `program` runs: in `cwd`, on the login `PATH`, without the Git
    /// variables of a hook that started the daemon, and never stopping to ask.
    pub(crate) fn command(
        &self,
        program: &str,
        cwd: &Path,
        args: &[String],
    ) -> tokio::process::Command {
        let mut command = tokio::process::Command::from(pu_core::process::command(program));
        // GIT_DIR, GIT_INDEX_FILE and the like would name another repository.
        crate::git::clear_hook_git_env(&mut command);
        command
            .args(args)
            .current_dir(cwd)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true)
            // Repository config can't run hooks or an fsmonitor for us, and
            // nothing may stop to ask a question.
            .env(
                "GIT_CONFIG_PARAMETERS",
                "'safe.bareRepository=explicit' 'core.fsmonitor=' 'core.hooksPath=/dev/null'",
            )
            .env("GIT_TERMINAL_PROMPT", "0")
            .env("GH_PROMPT_DISABLED", "1")
            .env("GH_NO_UPDATE_NOTIFIER", "1")
            .env("NO_COLOR", "1");
        if let Some(path) = &self.path {
            command.env("PATH", path);
        }
        command
    }
}

impl Runner for Programs {
    async fn run(&self, program: &str, cwd: &Path, args: &[String]) -> io::Result<Output> {
        // Spawning in a missing folder fails with NotFound too: say which
        // went missing, so a deleted folder never reads as gh missing.
        if !cwd.is_dir() {
            return Err(io::Error::other(format!("{} is gone", cwd.display())));
        }
        let mut command = self.command(program, cwd, args);
        let output = tokio::time::timeout(COMMAND_TIMEOUT, command.output())
            .await
            .map_err(|_| {
                io::Error::new(
                    io::ErrorKind::TimedOut,
                    format!("{program} took over a minute"),
                )
            })??;
        Ok(Output {
            code: output.status.code(),
            stdout: output.stdout,
            stderr: output.stderr,
        })
    }
}

/// A pull request, by repository and number.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub(crate) struct PrRef {
    /// The base repository, `owner/name`.
    pub repo: String,
    pub number: u64,
}

const FIND_QUERY: &str = "query($owner:String!,$name:String!,$head:String!){repository(owner:$owner,name:$name){\
pullRequests(headRefName:$head,states:OPEN,first:20,orderBy:{field:CREATED_AT,direction:DESC}){\
nodes{number url title headRepository{nameWithOwner}}}}}";

const READ_QUERY: &str = "query($owner:String!,$name:String!,$number:Int!){viewer{login}\
repository(owner:$owner,name:$name){collaborators(first:100){pageInfo{hasNextPage} edges{permission node{login}}}\
pullRequest(number:$number){number url title state closedAt mergeable headRefOid \
commits(last:1){nodes{commit{statusCheckRollup{contexts(first:100){pageInfo{hasNextPage} nodes{__typename \
...on CheckRun{name status conclusion detailsUrl startedAt checkSuite{workflowRun{workflow{name}}} \
isRequired(pullRequestNumber:$number)} \
...on StatusContext{context state targetUrl createdAt isRequired(pullRequestNumber:$number)}}}}}}} \
reviews(last:50){nodes{id state body url createdAt submittedAt authorAssociation author{__typename login}}} \
reviewThreads(last:50){nodes{path comments(last:20){nodes{id body url createdAt authorAssociation author{__typename login} pullRequestReview{id}}}}} \
comments(last:50){nodes{id body url createdAt authorAssociation author{__typename login}}}}}}";

/// An open pull request found for a branch.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Found {
    pub pr: PrRef,
    pub url: String,
    pub title: String,
}

/// The open pull request whose head is `branch` in the repository it is
/// pushed to (a fork, or the base itself), or none.
pub(crate) async fn find(
    runner: &impl Runner,
    cwd: &Path,
    branch: &str,
) -> Result<Option<Found>, GhError> {
    let base = gh_json(
        runner,
        cwd,
        &strings(&["repo", "view", "--json", "nameWithOwner"]),
    )
    .await?;
    let base = base["nameWithOwner"]
        .as_str()
        .ok_or_else(|| GhError::Failed("gh repo view gave no repository".into()))?
        .to_string();
    let (head_repo, head_ref) = match push_target(runner, cwd, branch).await? {
        Some(target) => target,
        None => (base.clone(), branch.to_string()),
    };
    let (owner, name) = split_repo(&base)?;
    let found = graphql(
        runner,
        cwd,
        FIND_QUERY,
        &[("owner", owner), ("name", name), ("head", &head_ref)],
        &[],
    )
    .await?;
    let nodes = found["data"]["repository"]["pullRequests"]["nodes"]
        .as_array()
        .cloned()
        .unwrap_or_default();
    Ok(nodes
        .iter()
        .find(|node| {
            node["headRepository"]["nameWithOwner"]
                .as_str()
                .is_some_and(|repo| repo.eq_ignore_ascii_case(&head_repo))
        })
        .and_then(|node| {
            Some(Found {
                pr: PrRef {
                    repo: base,
                    number: node["number"].as_u64()?,
                },
                url: node["url"].as_str()?.to_string(),
                title: node["title"].as_str()?.to_string(),
            })
        }))
}

/// Read one pull request. Authors with write access, or on `allowed_bots`,
/// are trusted.
pub(crate) async fn read(
    runner: &impl Runner,
    cwd: &Path,
    pr: &PrRef,
    allowed_bots: &[String],
) -> Result<PrReading, GhError> {
    let (owner, name) = split_repo(&pr.repo)?;
    let number = pr.number.to_string();
    let response = graphql(
        runner,
        cwd,
        READ_QUERY,
        &[("owner", owner), ("name", name)],
        &[("number", &number)],
    )
    .await?;
    let data: Data = serde_json::from_value(response["data"].clone())
        .map_err(|e| GhError::Failed(format!("unexpected answer from GitHub: {e}")))?;
    let repository = data
        .repository
        .ok_or_else(|| GhError::Failed(format!("repository {} not found", pr.repo)))?;
    let pull = repository
        .pull_request
        .ok_or_else(|| GhError::Failed(format!("pull request #{} not found", pr.number)))?;
    // Listing collaborators needs push access; without it nobody but an
    // allowed bot is trusted, and who can write is GitHub's best word.
    let all_listed = repository
        .collaborators
        .as_ref()
        .is_some_and(|c| !c.page_info.has_next_page);
    let writers: Vec<String> = repository
        .collaborators
        .map(|c| {
            c.edges
                .into_iter()
                .filter(|e| matches!(e.permission.as_str(), "WRITE" | "MAINTAIN" | "ADMIN"))
                .map(|e| e.node.login)
                .collect()
        })
        .unwrap_or_default();
    let author = |actor: Option<Actor>, association: &str| {
        let bot = actor
            .as_ref()
            .is_some_and(|a| a.kind.as_deref() == Some("Bot"));
        let login = actor.map(|a| a.login).unwrap_or_else(|| "ghost".into());
        // A user account can take a bot's name: only GitHub's word counts.
        let writes = writers.iter().any(|w| w.eq_ignore_ascii_case(&login));
        let belongs = matches!(association, "OWNER" | "MEMBER" | "COLLABORATOR");
        Author {
            trusted: writes
                || (bot && allowed_bots.iter().any(|allowed| same_bot(allowed, &login))),
            wakes: writes || bot || (!all_listed && belongs),
            login,
        }
    };

    let rollup = pull
        .commits
        .nodes
        .into_iter()
        .next_back()
        .and_then(|n| n.commit.status_check_rollup);
    let checks_complete = rollup
        .as_ref()
        .is_none_or(|r| !r.contexts.page_info.has_next_page);
    let checks = rollup
        .map(|r| newest_runs(r.contexts.nodes.into_iter().filter_map(check)))
        .unwrap_or_default();

    let mut reviews: Vec<Review> = pull
        .reviews
        .nodes
        .into_iter()
        .filter_map(|r| {
            let verdict = match r.state.as_str() {
                "APPROVED" => ReviewVerdict::Approved,
                "CHANGES_REQUESTED" => ReviewVerdict::ChangesRequested,
                "COMMENTED" | "DISMISSED" => ReviewVerdict::Commented,
                _ => return None,
            };
            Some(Review {
                id: r.id,
                author: author(r.author, &r.author_association),
                verdict,
                at: r.submitted_at.unwrap_or(r.created_at),
                body: r.body,
                url: r.url,
                comments: Vec::new(),
            })
        })
        .collect();

    let mut comments: Vec<Comment> = Vec::new();
    for thread in pull.review_threads.nodes {
        for c in thread.comments.nodes {
            let review_id = c.pull_request_review.map(|r| r.id);
            let comment = Comment {
                id: c.id,
                author: author(c.author, &c.author_association),
                at: c.created_at,
                body: c.body,
                url: c.url,
                path: thread.path.clone(),
            };
            match reviews
                .iter_mut()
                .find(|r| Some(&r.id) == review_id.as_ref())
            {
                Some(review) => review.comments.push(comment),
                None => comments.push(comment),
            }
        }
    }
    comments.extend(pull.comments.nodes.into_iter().map(|c| Comment {
        id: c.id,
        author: author(c.author, &c.author_association),
        at: c.created_at,
        body: c.body,
        url: c.url,
        path: None,
    }));

    Ok(PrReading {
        number: pull.number,
        url: pull.url,
        title: pull.title,
        state: match pull.state.as_str() {
            "MERGED" => PrState::Merged,
            "CLOSED" => PrState::Closed,
            _ => PrState::Open,
        },
        closed_at: pull.closed_at,
        head_sha: pull.head_ref_oid,
        mergeable: match pull.mergeable.as_str() {
            "MERGEABLE" => Mergeable::Clean,
            "CONFLICTING" => Mergeable::Conflicting,
            _ => Mergeable::Unknown,
        },
        checks,
        checks_complete,
        reviews,
        comments,
        viewer: data.viewer.login,
        read_at: Utc::now(),
    })
}

/// Bot logins read `name` in GraphQL and `name[bot]` elsewhere.
fn same_bot(allowed: &str, login: &str) -> bool {
    let bare = |s: &str| s.strip_suffix("[bot]").unwrap_or(s).to_ascii_lowercase();
    bare(allowed) == bare(login)
}

/// One run of a check, and when it started (none while queued: the newest).
fn check(node: Context) -> Option<(Check, Option<DateTime<Utc>>)> {
    Some(match node {
        Context::CheckRun {
            name,
            status,
            conclusion,
            details_url,
            started_at,
            check_suite,
            is_required,
        } => {
            let workflow = check_suite
                .and_then(|s| s.workflow_run)
                .map(|r| r.workflow.name);
            let check = Check {
                name: match workflow {
                    Some(workflow) => format!("{workflow} / {name}"),
                    None => name,
                },
                outcome: match (status.as_str(), conclusion.as_deref()) {
                    ("COMPLETED", Some("SUCCESS")) => CheckOutcome::Passed,
                    ("COMPLETED", Some("NEUTRAL" | "SKIPPED" | "STALE")) => CheckOutcome::Neutral,
                    ("COMPLETED", Some("CANCELLED")) => CheckOutcome::Cancelled,
                    ("COMPLETED", _) => CheckOutcome::Failed,
                    _ => CheckOutcome::Pending,
                },
                required: is_required,
                url: details_url,
            };
            (check, started_at)
        }
        Context::Status {
            context,
            state,
            target_url,
            created_at,
            is_required,
        } => {
            let check = Check {
                name: context,
                outcome: match state.as_str() {
                    "SUCCESS" => CheckOutcome::Passed,
                    "FAILURE" | "ERROR" => CheckOutcome::Failed,
                    _ => CheckOutcome::Pending,
                },
                required: is_required,
                url: target_url,
            };
            (check, Some(created_at))
        }
        Context::Other => return None,
    })
}

/// One result per check: of several runs with one name (a rerun, or a second
/// event on the same commit), the newest. Order of first appearance is kept.
fn newest_runs(runs: impl Iterator<Item = (Check, Option<DateTime<Utc>>)>) -> Vec<Check> {
    let mut newest: Vec<(Check, Option<DateTime<Utc>>)> = Vec::new();
    for (check, started) in runs {
        // Queued (no start time) is newer than any started run.
        let key = |t: Option<DateTime<Utc>>| (t.is_none(), t);
        match newest.iter_mut().find(|(c, _)| c.name == check.name) {
            Some(slot) if key(started) >= key(slot.1) => *slot = (check, started),
            Some(_) => {}
            None => newest.push((check, started)),
        }
    }
    newest.into_iter().map(|(check, _)| check).collect()
}

/// Where `branch` is pushed: the repository (`owner/name`) and branch name
/// there, or none when it has no push destination.
async fn push_target(
    runner: &impl Runner,
    cwd: &Path,
    branch: &str,
) -> Result<Option<(String, String)>, GhError> {
    let push = git(
        runner,
        cwd,
        &[
            "rev-parse",
            "--abbrev-ref",
            "--symbolic-full-name",
            &format!("{branch}@{{push}}"),
        ],
    )
    .await;
    let Some(push) = push else { return Ok(None) };
    let remotes = git(runner, cwd, &["remote"]).await.unwrap_or_default();
    // Remote names may contain `/`: the longest one that prefixes it wins.
    let Some((remote, remote_branch)) = remotes
        .lines()
        .filter_map(|remote| Some((remote, push.strip_prefix(remote)?.strip_prefix('/')?)))
        .max_by_key(|(remote, _)| remote.len())
    else {
        return Ok(None);
    };
    let Some(url) = git(runner, cwd, &["remote", "get-url", remote]).await else {
        return Ok(None);
    };
    Ok(repo_from_url(&url).map(|repo| (repo, remote_branch.to_string())))
}

/// `owner/name` from a GitHub remote URL (https, ssh or scp form).
fn repo_from_url(url: &str) -> Option<String> {
    let path = url.trim().trim_end_matches('/').trim_end_matches(".git");
    let mut parts = path.rsplit(['/', ':']);
    let name = parts.next().filter(|s| !s.is_empty())?;
    let owner = parts.next().filter(|s| !s.is_empty() && !s.contains('@'))?;
    Some(format!("{owner}/{name}"))
}

fn split_repo(repo: &str) -> Result<(&str, &str), GhError> {
    repo.split_once('/')
        .filter(|(owner, name)| !owner.is_empty() && !name.is_empty())
        .ok_or_else(|| GhError::Failed(format!("not a repository: {repo}")))
}

/// A git command's trimmed output, or none when it fails.
async fn git(runner: &impl Runner, cwd: &Path, args: &[&str]) -> Option<String> {
    let output = runner.run("git", cwd, &strings(args)).await.ok()?;
    let text = String::from_utf8_lossy(&output.stdout).trim().to_string();
    (output.code == Some(0) && !text.is_empty()).then_some(text)
}

async fn gh_json(runner: &impl Runner, cwd: &Path, args: &[String]) -> Result<Value, GhError> {
    let output = runner.run("gh", cwd, args).await.map_err(spawn_error)?;
    let value: Option<Value> = serde_json::from_slice(&output.stdout).ok();
    match value {
        Some(value) if output.code == Some(0) => Ok(value),
        _ => Err(classify(&output, None)),
    }
}

async fn graphql(
    runner: &impl Runner,
    cwd: &Path,
    query: &str,
    fields: &[(&str, &str)],
    numbers: &[(&str, &str)],
) -> Result<Value, GhError> {
    let mut args = strings(&["api", "graphql", "-f"]);
    args.push(format!("query={query}"));
    for (key, value) in fields {
        args.push("-f".into());
        args.push(format!("{key}={value}"));
    }
    for (key, value) in numbers {
        args.push("-F".into());
        args.push(format!("{key}={value}"));
    }
    let output = runner.run("gh", cwd, &args).await.map_err(spawn_error)?;
    // GraphQL answers partial data with `errors` (and gh exits 1): the data
    // stands unless it is missing or GitHub said to slow down.
    let value: Option<Value> = serde_json::from_slice(&output.stdout).ok();
    match value {
        Some(value) if !rate_limited(&value) && value["data"].is_object() => Ok(value),
        value => Err(classify(&output, value.as_ref())),
    }
}

fn rate_limited(value: &Value) -> bool {
    value["errors"]
        .as_array()
        .is_some_and(|errors| errors.iter().any(|e| e["type"] == "RATE_LIMITED"))
}

fn spawn_error(error: io::Error) -> GhError {
    if error.kind() == io::ErrorKind::NotFound {
        GhError::Missing
    } else {
        GhError::Failed(error.to_string())
    }
}

/// Name a failed `gh` call. gh exits 4 when it needs a sign-in.
fn classify(output: &Output, value: Option<&Value>) -> GhError {
    let stderr = String::from_utf8_lossy(&output.stderr);
    let lower = stderr.to_ascii_lowercase();
    if value.is_some_and(rate_limited) || lower.contains("rate limit") {
        return GhError::RateLimited;
    }
    if output.code == Some(4) || lower.contains("gh auth login") || lower.contains("not logged in")
    {
        return GhError::SignedOut;
    }
    let message = value
        .and_then(|v| v["errors"][0]["message"].as_str())
        .map(str::to_string)
        .unwrap_or_else(|| {
            stderr
                .trim()
                .lines()
                .next()
                .unwrap_or("gh failed")
                .to_string()
        });
    GhError::Failed(message.chars().take(DETAIL_MAX_CHARS).collect())
}

fn strings(args: &[&str]) -> Vec<String> {
    args.iter().map(|s| s.to_string()).collect()
}

#[derive(Deserialize)]
struct Data {
    viewer: Actor,
    repository: Option<Repository>,
}

#[derive(Deserialize)]
struct Actor {
    login: String,
    /// `Bot`, `User`, ... as GitHub says; asked for authors only.
    #[serde(rename = "__typename", default)]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Repository {
    collaborators: Option<Collaborators>,
    pull_request: Option<Pull>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Collaborators {
    page_info: PageInfo,
    edges: Vec<Collaborator>,
}

#[derive(Deserialize)]
struct Collaborator {
    permission: String,
    node: Actor,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Pull {
    number: u64,
    url: String,
    title: String,
    state: String,
    closed_at: Option<DateTime<Utc>>,
    mergeable: String,
    head_ref_oid: String,
    commits: Nodes<CommitNode>,
    reviews: Nodes<ReviewNode>,
    review_threads: Nodes<Thread>,
    comments: Nodes<CommentNode>,
}

#[derive(Deserialize)]
struct Nodes<T> {
    nodes: Vec<T>,
}

#[derive(Deserialize)]
struct CommitNode {
    commit: Commit,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Commit {
    status_check_rollup: Option<Rollup>,
}

#[derive(Deserialize)]
struct Rollup {
    contexts: Contexts,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Contexts {
    page_info: PageInfo,
    nodes: Vec<Context>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct PageInfo {
    has_next_page: bool,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CheckSuite {
    workflow_run: Option<WorkflowRun>,
}

#[derive(Deserialize)]
struct WorkflowRun {
    workflow: Workflow,
}

#[derive(Deserialize)]
struct Workflow {
    name: String,
}

#[derive(Deserialize)]
#[serde(tag = "__typename")]
enum Context {
    #[serde(rename_all = "camelCase")]
    CheckRun {
        name: String,
        status: String,
        conclusion: Option<String>,
        details_url: Option<String>,
        started_at: Option<DateTime<Utc>>,
        check_suite: Option<CheckSuite>,
        is_required: bool,
    },
    #[serde(rename = "StatusContext", rename_all = "camelCase")]
    Status {
        context: String,
        state: String,
        target_url: Option<String>,
        created_at: DateTime<Utc>,
        is_required: bool,
    },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ReviewNode {
    id: String,
    state: String,
    body: String,
    url: String,
    created_at: DateTime<Utc>,
    submitted_at: Option<DateTime<Utc>>,
    author: Option<Actor>,
    #[serde(default)]
    author_association: String,
}

#[derive(Deserialize)]
struct Thread {
    path: Option<String>,
    comments: Nodes<ThreadComment>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct ThreadComment {
    id: String,
    body: String,
    url: String,
    created_at: DateTime<Utc>,
    author: Option<Actor>,
    #[serde(default)]
    author_association: String,
    pull_request_review: Option<ReviewRef>,
}

#[derive(Deserialize)]
struct ReviewRef {
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct CommentNode {
    id: String,
    body: String,
    url: String,
    created_at: DateTime<Utc>,
    author: Option<Actor>,
    #[serde(default)]
    author_association: String,
}

#[cfg(test)]
mod tests;
