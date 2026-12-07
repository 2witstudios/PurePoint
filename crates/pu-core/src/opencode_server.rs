//! The pure half of the OpenCode server-API sidecar (OC-F).
//!
//! The daemon runs one `opencode serve --stdio --port 0` per worktree next to
//! `opencode acp`. Both are clients of OpenCode's one SQLite store, so the
//! sidecar sees and changes the ACP session by ID (see
//! `docs/research/cli-parity-audits/opencode-server-captures.md`). This module
//! builds the HTTP requests, parses the responses and SSE frames, and works
//! out undo/redo boundaries. Spawning, HTTP and timing are the engine's job.

use base64::Engine as _;
use serde_json::{Value, json};

/// The sidecar's argv after the `opencode` binary. `--stdio` prints one
/// readiness line and exits when stdin closes; `--port 0` picks a free port;
/// the hostname defaults to 127.0.0.1.
pub fn launch_args() -> [&'static str; 4] {
    ["serve", "--stdio", "--port", "0"]
}

/// The env var the sidecar reads its password from.
pub const PASSWORD_ENV: &str = "OPENCODE_PASSWORD";

/// A fresh sidecar password: 32 random bytes, base64url (what OpenCode
/// itself generates for its private servers).
pub fn new_password() -> String {
    let bytes: [u8; 32] = rand::random();
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(bytes)
}

/// The user name OpenCode's Basic auth expects.
const USER: &str = "opencode";

/// The URL from the sidecar's readiness line (`{"url":"http://127.0.0.1:N"}`).
/// Anything not on loopback is refused: the sidecar must never be reachable
/// from the network.
pub fn parse_announcement(line: &str) -> Option<String> {
    let value: Value = serde_json::from_str(line.trim()).ok()?;
    let url = value.get("url")?.as_str()?;
    let rest = url.strip_prefix("http://")?;
    let host = rest.split(['/', ':']).next()?;
    let loopback = host == "127.0.0.1" || host == "localhost" || rest.starts_with("[::1]");
    loopback.then(|| url.trim_end_matches('/').to_owned())
}

/// The `Authorization` header value for a sidecar password.
pub fn basic_auth(password: &str) -> String {
    let token = base64::engine::general_purpose::STANDARD.encode(format!("{USER}:{password}"));
    format!("Basic {token}")
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Method {
    Get,
    Post,
    Patch,
    Delete,
}

impl Method {
    pub fn as_str(self) -> &'static str {
        match self {
            Method::Get => "GET",
            Method::Post => "POST",
            Method::Patch => "PATCH",
            Method::Delete => "DELETE",
        }
    }
}

/// One sidecar call: method, path with query, and JSON body.
#[derive(Debug, Clone, PartialEq)]
pub struct Request {
    pub method: Method,
    pub path: String,
    pub body: Option<Value>,
}

impl Request {
    fn new(method: Method, path: String) -> Self {
        Self {
            method,
            path,
            body: None,
        }
    }

    fn with_body(mut self, body: Value) -> Self {
        self.body = Some(body);
        self
    }

    /// `server.info`: the health check.
    pub fn info() -> Self {
        Self::new(Method::Get, "/api/info".into())
    }

    /// `session.get`: title, staged revert, tokens and cost.
    pub fn session(session_id: &str) -> Self {
        Self::new(Method::Get, format!("/api/session/{}", seg(session_id)))
    }

    /// `session.message.list`, newest first.
    pub fn messages(session_id: &str) -> Self {
        Self::new(
            Method::Get,
            format!("/api/session/{}/message", seg(session_id)),
        )
    }

    /// `session.revert.stage`: hide the messages from `message_id` on, and
    /// with `files` undo their file changes on disk.
    pub fn revert_stage(session_id: &str, message_id: &str, files: bool) -> Self {
        Self::new(
            Method::Post,
            format!("/api/session/{}/revert/stage", seg(session_id)),
        )
        .with_body(json!({"messageID": message_id, "files": files}))
    }

    /// `session.revert.clear`: drop the staged boundary (redo everything).
    pub fn revert_clear(session_id: &str) -> Self {
        Self::new(
            Method::Delete,
            format!("/api/session/{}/revert", seg(session_id)),
        )
    }

    /// `session.revert.commit`: make the staged boundary permanent.
    pub fn revert_commit(session_id: &str) -> Self {
        Self::new(
            Method::Post,
            format!("/api/session/{}/revert/commit", seg(session_id)),
        )
    }

    /// `session.update` with a new title.
    pub fn rename(session_id: &str, title: &str) -> Self {
        Self::new(Method::Patch, format!("/api/session/{}", seg(session_id)))
            .with_body(json!({"title": title}))
    }

    /// `experimental.session.stats` with per-tool reliability, scoped to
    /// a project when given (unscoped it walks every local session).
    pub fn stats(project_id: Option<&str>) -> Self {
        let mut path = "/api/experimental/session/stats?tools=detail".to_owned();
        if let Some(project) = project_id {
            path.push_str(&format!("&project={}", query(project)));
        }
        Self::new(Method::Get, path)
    }

    /// `mcp.list` for a worktree.
    pub fn mcp_list(directory: &str) -> Self {
        Self::new(Method::Get, format!("/api/mcp?{}", location(directory)))
    }

    /// `integration.list`: MCP servers show up here with their OAuth method.
    pub fn integrations(directory: &str) -> Self {
        Self::new(
            Method::Get,
            format!("/api/integration?{}", location(directory)),
        )
    }

    /// `integration.oauth.connect`: start a sign-in.
    pub fn oauth_connect(directory: &str, integration_id: &str, method_id: &str) -> Self {
        Self::new(
            Method::Post,
            format!(
                "/api/integration/{}/connect/oauth?{}",
                seg(integration_id),
                location(directory)
            ),
        )
        .with_body(json!({"methodID": method_id}))
    }

    /// `integration.oauth.status`.
    pub fn oauth_status(directory: &str, integration_id: &str, attempt_id: &str) -> Self {
        Self::new(
            Method::Get,
            oauth_attempt_path(directory, integration_id, attempt_id, ""),
        )
    }

    /// `integration.oauth.complete` for `code` mode.
    pub fn oauth_complete(
        directory: &str,
        integration_id: &str,
        attempt_id: &str,
        code: &str,
    ) -> Self {
        Self::new(
            Method::Post,
            oauth_attempt_path(directory, integration_id, attempt_id, "/complete"),
        )
        .with_body(json!({"code": code}))
    }

    /// `integration.oauth.cancel`.
    pub fn oauth_cancel(directory: &str, integration_id: &str, attempt_id: &str) -> Self {
        Self::new(
            Method::Delete,
            oauth_attempt_path(directory, integration_id, attempt_id, ""),
        )
    }

    /// `experimental.mcp.connect`: (re)connect a server.
    pub fn mcp_connect(directory: &str, server: &str) -> Self {
        Self::new(
            Method::Post,
            format!(
                "/api/experimental/mcp/{}/connect?{}",
                seg(server),
                location(directory)
            ),
        )
    }

    /// `experimental.mcp.disconnect`.
    pub fn mcp_disconnect(directory: &str, server: &str) -> Self {
        Self::new(
            Method::Post,
            format!(
                "/api/experimental/mcp/{}/disconnect?{}",
                seg(server),
                location(directory)
            ),
        )
    }

    /// `permission.saved.list`, per project when given.
    pub fn saved_permissions(project_id: Option<&str>) -> Self {
        let path = match project_id {
            Some(project) => format!("/api/permission/saved?projectID={}", query(project)),
            None => "/api/permission/saved".into(),
        };
        Self::new(Method::Get, path)
    }

    /// `permission.saved.remove`.
    pub fn revoke_permission(id: &str) -> Self {
        Self::new(Method::Delete, format!("/api/permission/saved/{}", seg(id)))
    }

    /// `event.subscribe`: the SSE stream.
    pub fn events() -> Self {
        Self::new(Method::Get, "/api/event".into())
    }
}

fn oauth_attempt_path(
    directory: &str,
    integration_id: &str,
    attempt_id: &str,
    tail: &str,
) -> String {
    format!(
        "/api/integration/{}/connect/oauth/{}{tail}?{}",
        seg(integration_id),
        seg(attempt_id),
        location(directory)
    )
}

/// The deepObject `location` query parameter.
fn location(directory: &str) -> String {
    format!("location%5Bdirectory%5D={}", query(directory))
}

/// Percent-encode everything but RFC 3986 unreserved characters.
fn encode(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for byte in text.bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'.' | b'~') {
            out.push(byte as char);
        } else {
            out.push_str(&format!("%{byte:02X}"));
        }
    }
    out
}

fn seg(text: &str) -> String {
    encode(text)
}

fn query(text: &str) -> String {
    encode(text)
}

// ---- responses

/// `data` of a `{"data": …}` envelope, or the value itself.
fn data(body: &Value) -> &Value {
    body.get("data").unwrap_or(body)
}

fn string(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn number(value: &Value, key: &str) -> u64 {
    value
        .get(key)
        .and_then(Value::as_f64)
        .map_or(0, |n| n.max(0.0) as u64)
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct TokenUsage {
    pub input: u64,
    pub output: u64,
    pub reasoning: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl TokenUsage {
    fn parse(value: &Value) -> Self {
        let cache = value.get("cache").cloned().unwrap_or(Value::Null);
        Self {
            input: number(value, "input"),
            output: number(value, "output"),
            reasoning: number(value, "reasoning"),
            cache_read: number(&cache, "read"),
            cache_write: number(&cache, "write"),
        }
    }
}

/// What a file goes through when a revert boundary is staged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FileRevertStatus {
    Added,
    Deleted,
    Modified,
}

#[derive(Debug, Clone, PartialEq)]
pub struct FileRevert {
    pub file: String,
    pub status: FileRevertStatus,
    pub additions: u64,
    pub deletions: u64,
}

/// A staged revert boundary: messages from `message_id` on are hidden, and
/// `files` were restored on disk (empty when staged without files, or when
/// OpenCode recorded no snapshots).
#[derive(Debug, Clone, PartialEq)]
pub struct RevertState {
    pub message_id: String,
    pub files: Vec<FileRevert>,
}

impl RevertState {
    fn parse(value: &Value) -> Option<Self> {
        let message_id = string(value, "messageID")?;
        let files = value
            .get("files")
            .and_then(Value::as_array)
            .map(|files| {
                files
                    .iter()
                    .filter_map(|f| {
                        let status = match f.get("status")?.as_str()? {
                            "added" => FileRevertStatus::Added,
                            "deleted" => FileRevertStatus::Deleted,
                            _ => FileRevertStatus::Modified,
                        };
                        Some(FileRevert {
                            file: string(f, "file")?,
                            status,
                            additions: number(f, "additions"),
                            deletions: number(f, "deletions"),
                        })
                    })
                    .collect()
            })
            .unwrap_or_default();
        Some(Self { message_id, files })
    }

    /// The body of a `revert/stage` response.
    pub fn parse_response(body: &Value) -> Option<Self> {
        Self::parse(data(body))
    }
}

/// The parts of `session.get` that SessionInfo carries.
#[derive(Debug, Clone, PartialEq)]
pub struct SessionState {
    pub id: String,
    pub project_id: Option<String>,
    pub title: Option<String>,
    pub revert: Option<RevertState>,
    pub tokens: TokenUsage,
    pub cost: f64,
}

impl SessionState {
    pub fn parse(body: &Value) -> Option<Self> {
        let session = data(body);
        Some(Self {
            id: string(session, "id")?,
            project_id: string(session, "projectID"),
            title: string(session, "title").filter(|t| !t.is_empty()),
            revert: session.get("revert").and_then(RevertState::parse),
            tokens: session
                .get("tokens")
                .map(TokenUsage::parse)
                .unwrap_or_default(),
            cost: session.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
        })
    }
}

/// The session's user-message IDs, oldest first: the points a revert
/// boundary can sit on.
pub fn user_messages(body: &Value) -> Vec<String> {
    let mut users: Vec<String> = data(body)
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("user"))
        .filter_map(|m| string(m, "id"))
        .collect();
    // OpenCode lists newest first; its IDs sort by creation time.
    users.sort();
    users
}

/// Where the next undo puts the boundary: on the last prompt, or the one
/// before the current boundary. `None` when there is nothing left to undo.
pub fn undo_target(users: &[String], boundary: Option<&str>) -> Option<String> {
    match boundary.and_then(|b| users.iter().position(|u| u == b)) {
        Some(index) => index.checked_sub(1).map(|i| users[i].clone()),
        // No boundary, or one the list no longer holds: start from the end.
        None => users.last().cloned(),
    }
}

/// What the next redo does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RedoStep {
    /// Move the boundary forward to this prompt.
    Stage(String),
    /// Drop the boundary: everything is back.
    Clear,
}

/// The next redo, or `None` when no boundary is staged.
pub fn redo_step(users: &[String], boundary: Option<&str>) -> Option<RedoStep> {
    let boundary = boundary?;
    match users.iter().position(|u| u == boundary) {
        Some(index) if index + 1 < users.len() => Some(RedoStep::Stage(users[index + 1].clone())),
        _ => Some(RedoStep::Clear),
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum McpStatus {
    Connected,
    Pending,
    Disabled,
    Failed(String),
    NeedsAuth(String),
    /// A status this build does not know, kept rather than dropped.
    Unknown(String),
}

impl McpStatus {
    pub fn parse(value: &Value) -> Self {
        let error = || string(value, "error").unwrap_or_default();
        match value
            .get("status")
            .and_then(Value::as_str)
            .unwrap_or_default()
        {
            "connected" => Self::Connected,
            "pending" => Self::Pending,
            "disabled" => Self::Disabled,
            "failed" => Self::Failed(error()),
            "needs_auth" => Self::NeedsAuth(error()),
            other => Self::Unknown(other.to_owned()),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpServer {
    pub name: String,
    pub status: McpStatus,
    /// The integration that signs this server in (OAuth-capable remotes).
    pub integration_id: Option<String>,
}

impl McpServer {
    pub fn parse_list(body: &Value) -> Vec<Self> {
        data(body)
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|s| {
                Some(Self {
                    name: string(s, "name")?,
                    status: s
                        .get("status")
                        .map_or(McpStatus::Unknown(String::new()), McpStatus::parse),
                    integration_id: string(s, "integrationID"),
                })
            })
            .collect()
    }
}

/// The OAuth method ID of an integration, if it signs in with OAuth.
pub fn oauth_method(integrations: &Value, integration_id: &str) -> Option<String> {
    data(integrations)
        .as_array()?
        .iter()
        .find(|i| i.get("id").and_then(Value::as_str) == Some(integration_id))?
        .get("methods")?
        .as_array()?
        .iter()
        .find(|m| m.get("type").and_then(Value::as_str) == Some("oauth"))
        .and_then(|m| string(m, "id"))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum OAuthMode {
    /// The browser redirects to the sidecar's loopback callback.
    Auto,
    /// The person pastes a code back.
    Code,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct OAuthAttempt {
    pub attempt_id: String,
    pub url: String,
    pub instructions: String,
    pub mode: OAuthMode,
    pub expires_at_ms: u64,
}

impl OAuthAttempt {
    pub fn parse(body: &Value) -> Option<Self> {
        let attempt = data(body);
        Some(Self {
            attempt_id: string(attempt, "attemptID")?,
            url: string(attempt, "url")?,
            instructions: string(attempt, "instructions").unwrap_or_default(),
            mode: match attempt.get("mode").and_then(Value::as_str) {
                Some("code") => OAuthMode::Code,
                _ => OAuthMode::Auto,
            },
            expires_at_ms: attempt.get("time").map_or(0, |t| number(t, "expires")),
        })
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum OAuthStatus {
    Pending,
    Complete,
    Failed(String),
    Expired,
}

impl OAuthStatus {
    pub fn parse(body: &Value) -> Option<Self> {
        let status = data(body);
        Some(match status.get("status")?.as_str()? {
            "pending" => Self::Pending,
            "complete" => Self::Complete,
            "failed" => Self::Failed(string(status, "message").unwrap_or_default()),
            "expired" => Self::Expired,
            _ => return None,
        })
    }
}

/// A saved "always" rule (stored per project).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SavedPermission {
    pub id: String,
    pub project_id: String,
    /// The tool, e.g. `shell`, `edit`.
    pub action: String,
    /// The pattern, e.g. `echo *`.
    pub resource: String,
    pub created_ms: u64,
    pub updated_ms: u64,
}

impl SavedPermission {
    pub fn parse_list(body: &Value) -> Vec<Self> {
        data(body)
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(|p| {
                let time = p.get("time").cloned().unwrap_or(Value::Null);
                Some(Self {
                    id: string(p, "id")?,
                    project_id: string(p, "projectID").unwrap_or_default(),
                    action: string(p, "action")?,
                    resource: string(p, "resource")?,
                    created_ms: number(&time, "created"),
                    updated_ms: number(&time, "updated"),
                })
            })
            .collect()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolTotals {
    pub calls: u64,
    pub succeeded: u64,
    pub failed: u64,
    pub unfinished: u64,
}

/// One tool's reliability (`tools=detail`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ToolStat {
    pub name: String,
    pub calls: u64,
    pub failed: u64,
}

#[derive(Debug, Clone, PartialEq)]
pub struct ModelUsage {
    /// `provider/model`.
    pub model: String,
    pub steps: u64,
    pub tokens: TokenUsage,
    pub cost: f64,
}

/// `experimental.session.stats`.
#[derive(Debug, Clone, PartialEq)]
pub struct Stats {
    pub from_ms: u64,
    pub to_ms: u64,
    pub sessions: u64,
    pub subagents: u64,
    pub prompts: u64,
    pub steps: u64,
    pub tokens: TokenUsage,
    pub cost: f64,
    pub tools: Option<ToolTotals>,
    /// Per tool, most used first, when asked for in detail.
    pub tool_usage: Vec<ToolStat>,
    pub active_days: u64,
    pub streak: u64,
    pub models: Vec<ModelUsage>,
}

impl Stats {
    pub fn parse(body: &Value) -> Option<Self> {
        let stats = data(body);
        let range = stats.get("range")?;
        let tools = stats
            .get("tools")
            .and_then(|t| t.get("totals"))
            .map(|t| ToolTotals {
                calls: number(t, "calls"),
                succeeded: number(t, "succeeded"),
                failed: number(t, "failed"),
                unfinished: number(t, "unfinished"),
            });
        let tool_usage = stats
            .get("tools")
            .and_then(|t| t.get("usage"))
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter_map(|t| {
                Some(ToolStat {
                    name: string(t, "name")?,
                    calls: number(t, "calls"),
                    failed: number(t, "failed"),
                })
            })
            .collect();
        let models = stats
            .get("models")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .map(|m| {
                let model = m.get("model").cloned().unwrap_or(Value::Null);
                let name = match (string(&model, "providerID"), string(&model, "id")) {
                    (Some(provider), Some(id)) => format!("{provider}/{id}"),
                    (None, Some(id)) => id,
                    _ => String::new(),
                };
                ModelUsage {
                    model: name,
                    steps: number(m, "steps"),
                    tokens: m.get("tokens").map(TokenUsage::parse).unwrap_or_default(),
                    cost: m.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
                }
            })
            .collect();
        Some(Self {
            from_ms: number(range, "from"),
            to_ms: number(range, "to"),
            sessions: number(stats, "sessions"),
            subagents: number(stats, "subagents"),
            prompts: number(stats, "prompts"),
            steps: number(stats, "steps"),
            tokens: stats
                .get("tokens")
                .map(TokenUsage::parse)
                .unwrap_or_default(),
            cost: stats.get("cost").and_then(Value::as_f64).unwrap_or(0.0),
            tools,
            tool_usage,
            active_days: number(stats, "activeDays"),
            streak: number(stats, "streak"),
            models,
        })
    }
}

/// A failed sidecar call.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApiError {
    pub status: u16,
    /// The server's `_tag`, e.g. `SessionBusyError`.
    pub tag: Option<String>,
    pub message: String,
}

impl ApiError {
    pub fn parse(status: u16, body: &Value) -> Self {
        let tag = string(body, "_tag");
        let message = string(body, "message").unwrap_or_else(|| match body {
            Value::String(text) => format!("HTTP {status}: {text}"),
            Value::Null => format!("HTTP {status}"),
            other => format!("HTTP {status}: {other}"),
        });
        Self {
            status,
            tag,
            message,
        }
    }

    /// Worth retrying: the location is still booting or the session is busy.
    pub fn retryable(&self) -> bool {
        self.status == 503
            || matches!(
                self.tag.as_deref(),
                Some("ServiceUnavailableError" | "SessionBusyError")
            )
    }
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(&self.message)
    }
}

// ---- contract mapping

use crate::conversation as contract;

/// The one rewind option OpenCode offers, as `SessionInfo::rewind_options`
/// states it (SES-F): what `revert/stage {files: true}` does.
pub const UNDO_OPTION: &str = "undo";

pub fn undo_option() -> contract::RewindOption {
    contract::RewindOption {
        id: UNDO_OPTION.into(),
        label: "Undo from here".into(),
        description: "Removes this message and everything after it from the OpenCode session, \
                      and puts back the files OpenCode's own edits changed since then. \
                      Changes made outside OpenCode are not touched. You can redo until \
                      you send the next message."
            .into(),
        restores_files: true,
        rewinds_conversation: true,
    }
}

/// OpenCode's user messages with their text, oldest first.
pub fn user_message_texts(body: &Value) -> Vec<(String, String)> {
    let mut users: Vec<(String, String)> = data(body)
        .as_array()
        .into_iter()
        .flatten()
        .filter(|m| m.get("type").and_then(Value::as_str) == Some("user"))
        .filter_map(|m| Some((string(m, "id")?, string(m, "text").unwrap_or_default())))
        .collect();
    users.sort();
    users
}

/// The OpenCode message behind a transcript prompt. When the driver gives
/// no native ID, prompts are matched by text, in order: each transcript
/// prompt takes the next OpenCode user message that is it (or contains it:
/// OpenCode's copy may carry text PurePoint added, such as the workspace
/// note on the first prompt). Walking both lists together keeps a short
/// prompt ("yes") from matching an earlier, longer one that contains it.
pub fn match_user_message(
    items: &[(String, String)],
    item_id: &str,
    native: &[(String, String)],
) -> Option<String> {
    let index = items.iter().position(|(id, _)| id == item_id)?;
    let mut next = 0;
    for (at, (_, text)) in items[..=index].iter().enumerate() {
        let text = text.trim();
        let found = native[next..]
            .iter()
            .position(|(_, t)| t.trim() == text || (!text.is_empty() && t.contains(text)));
        match found {
            Some(offset) if at == index => return Some(native[next + offset].0.clone()),
            Some(offset) => next += offset + 1,
            // A prompt OpenCode no longer has: it takes nothing.
            None if at == index => return None,
            None => {}
        }
    }
    None
}

/// The OpenCode user message behind a driver's native message ID (ACP
/// `messageId`): the ID itself when it is a user message, else the newest
/// user message before it. OpenCode IDs sort by creation time, and 2.1.3's
/// message list carries no `parentID`. A copied message in a forked session
/// can carry a `_N` suffix on ACP; it is dropped when the ID is not known
/// as sent.
pub fn user_message_for(users: &[(String, String)], native_id: &str) -> Option<String> {
    let known = |id: &str| users.iter().any(|(u, _)| u == id);
    let id = match native_id.rsplit_once('_') {
        Some((base, n))
            if !known(native_id)
                && base.starts_with("msg_")
                && !n.is_empty()
                && n.bytes().all(|b| b.is_ascii_digit()) =>
        {
            base
        }
        _ => native_id,
    };
    users
        .iter()
        .map(|(u, _)| u.as_str())
        .filter(|u| *u <= id)
        .max()
        .map(str::to_owned)
}

fn token_counts(tokens: &TokenUsage) -> contract::TokenCounts {
    contract::TokenCounts {
        input_tokens: tokens.input,
        output_tokens: tokens.output,
        cache_read_tokens: tokens.cache_read,
        cache_write_tokens: tokens.cache_write,
        reasoning_tokens: tokens.reasoning,
    }
}

fn usd(amount: f64) -> contract::Cost {
    contract::Cost {
        amount,
        currency: "USD".into(),
    }
}

fn day(ms: u64) -> String {
    chrono::DateTime::from_timestamp_millis(ms as i64)
        .map(|t| t.format("%Y-%m-%d").to_string())
        .unwrap_or_default()
}

/// `stats` for the contract.
pub fn to_session_stats(stats: &Stats) -> contract::SessionStats {
    let tools = if stats.tool_usage.is_empty() {
        stats
            .tools
            .iter()
            .map(|t| contract::ToolUsage {
                name: "all tools".into(),
                calls: t.calls,
                failures: Some(t.failed),
            })
            .collect()
    } else {
        stats
            .tool_usage
            .iter()
            .map(|t| contract::ToolUsage {
                name: t.name.clone(),
                calls: t.calls,
                failures: Some(t.failed),
            })
            .collect()
    };
    contract::SessionStats {
        period: Some(format!("{} to {}", day(stats.from_ms), day(stats.to_ms))),
        sessions: Some(stats.sessions),
        messages: Some(stats.prompts),
        days: Some(stats.active_days),
        tokens: Some(token_counts(&stats.tokens)),
        cost: Some(usd(stats.cost)),
        models: stats
            .models
            .iter()
            .map(|m| contract::ModelUsage {
                model: m.model.clone(),
                messages: Some(m.steps),
                tokens: Some(token_counts(&m.tokens)),
                cost: Some(usd(m.cost)),
            })
            .collect(),
        tools,
    }
}

/// Saved rules for the contract. OpenCode saves only "always allow".
pub fn to_saved_permissions(saved: &[SavedPermission]) -> Vec<contract::SavedPermission> {
    saved
        .iter()
        .map(|p| contract::SavedPermission {
            id: p.id.clone(),
            permission: p.action.clone(),
            pattern: p.resource.clone(),
            action: contract::PermissionAction::Allow,
        })
        .collect()
}

/// MCP servers for `SessionInfo::mcp_servers`.
pub fn to_mcp_servers(servers: &[McpServer]) -> Vec<contract::McpServer> {
    servers
        .iter()
        .map(|s| contract::McpServer {
            name: s.name.clone(),
            status: match s.status {
                McpStatus::Connected => contract::McpServerStatus::Connected,
                McpStatus::Pending => contract::McpServerStatus::Pending,
                McpStatus::Disabled => contract::McpServerStatus::Disabled,
                McpStatus::Failed(_) => contract::McpServerStatus::Failed,
                McpStatus::NeedsAuth(_) => contract::McpServerStatus::NeedsAuth,
                McpStatus::Unknown(_) => contract::McpServerStatus::Other,
            },
        })
        .collect()
}

/// The transcript notice after an undo (`undone`) or a redo.
pub fn revert_notice(revert: &RevertState, undone: bool) -> String {
    let files = if revert.files.is_empty() {
        "No file changes to restore.".to_owned()
    } else {
        let list: Vec<String> = revert
            .files
            .iter()
            .map(|f| {
                let what = match f.status {
                    FileRevertStatus::Added => "added",
                    FileRevertStatus::Deleted => "deleted",
                    FileRevertStatus::Modified => "modified",
                };
                format!("{} ({what})", f.file)
            })
            .collect();
        format!("Files restored: {}.", list.join(", "))
    };
    if undone {
        format!("Undone in OpenCode. {files} Redo brings them back until the next message.")
    } else {
        format!("Redone in OpenCode, up to the next undone message. {files}")
    }
}

// ---- events

/// An event from the sidecar's `/api/event` stream. Only the sidecar's own
/// actions and location-level changes arrive here; ACP-side changes do not
/// cross processes, so the engine re-reads state after each ACP turn.
#[derive(Debug, Clone, PartialEq)]
pub enum ServerEvent {
    Connected,
    Renamed {
        session_id: String,
        title: String,
    },
    RevertStaged {
        session_id: String,
        message_id: String,
    },
    RevertCleared {
        session_id: String,
    },
    RevertCommitted {
        session_id: String,
        to: String,
    },
    ExecutionStarted {
        session_id: String,
    },
    ExecutionEnded {
        session_id: String,
    },
    McpStatusChanged {
        server: String,
    },
    IntegrationUpdated,
    /// Any other type, kept so callers can refresh on it.
    Other(String),
}

impl ServerEvent {
    /// Classify one decoded `data` object.
    pub fn classify(event: &Value) -> Self {
        let kind = event
            .get("type")
            .and_then(Value::as_str)
            .unwrap_or_default();
        let payload = event.get("data").cloned().unwrap_or(Value::Null);
        let session = || string(&payload, "sessionID").unwrap_or_default();
        match kind {
            "server.connected" => Self::Connected,
            "session.renamed" => Self::Renamed {
                session_id: session(),
                title: string(&payload, "title").unwrap_or_default(),
            },
            "session.revert.staged" => Self::RevertStaged {
                session_id: session(),
                message_id: payload
                    .get("revert")
                    .and_then(|r| string(r, "messageID"))
                    .unwrap_or_default(),
            },
            "session.revert.cleared" => Self::RevertCleared {
                session_id: session(),
            },
            "session.revert.committed" => Self::RevertCommitted {
                session_id: session(),
                to: string(&payload, "to").unwrap_or_default(),
            },
            "session.execution.started" => Self::ExecutionStarted {
                session_id: session(),
            },
            "session.execution.succeeded"
            | "session.execution.failed"
            | "session.execution.interrupted" => Self::ExecutionEnded {
                session_id: session(),
            },
            "mcp.status.changed" => Self::McpStatusChanged {
                server: string(&payload, "server").unwrap_or_default(),
            },
            "integration.updated" => Self::IntegrationUpdated,
            other => Self::Other(other.to_owned()),
        }
    }

    /// Whether a chat on OpenCode session `session_id` should re-read on
    /// this event: an event about its own session, or one about the whole
    /// location (connection, MCP, integrations). Other sessions' events in
    /// the same worktree, execution starts and unknown types are not.
    pub fn concerns(&self, session_id: &str) -> bool {
        match self {
            Self::Connected | Self::McpStatusChanged { .. } | Self::IntegrationUpdated => true,
            Self::Renamed { session_id: s, .. }
            | Self::RevertStaged { session_id: s, .. }
            | Self::RevertCleared { session_id: s }
            | Self::RevertCommitted { session_id: s, .. }
            | Self::ExecutionEnded { session_id: s } => s == session_id,
            Self::ExecutionStarted { .. } | Self::Other(_) => false,
        }
    }
}

/// Incremental `text/event-stream` decoder: feed bytes as they arrive, get
/// whole events back. Heartbeats, comments and non-JSON data are skipped.
#[derive(Debug, Default)]
pub struct SseDecoder {
    buffer: Vec<u8>,
    data: Vec<String>,
}

impl SseDecoder {
    pub fn push(&mut self, bytes: &[u8]) -> Vec<ServerEvent> {
        self.buffer.extend_from_slice(bytes);
        let mut out = Vec::new();
        while let Some(end) = self.buffer.iter().position(|&b| b == b'\n') {
            let mut line: Vec<u8> = self.buffer.drain(..=end).collect();
            line.pop();
            if line.last() == Some(&b'\r') {
                line.pop();
            }
            let line = String::from_utf8_lossy(&line).into_owned();
            if line.is_empty() {
                if let Some(event) = self.dispatch() {
                    out.push(event);
                }
                continue;
            }
            if line.starts_with(':') {
                continue;
            }
            let (field, value) = line.split_once(':').unwrap_or((line.as_str(), ""));
            if field == "data" {
                self.data
                    .push(value.strip_prefix(' ').unwrap_or(value).to_owned());
            }
        }
        out
    }

    fn dispatch(&mut self) -> Option<ServerEvent> {
        let data = std::mem::take(&mut self.data).join("\n");
        let value: Value = serde_json::from_str(&data).ok()?;
        value.is_object().then(|| ServerEvent::classify(&value))
    }
}

#[cfg(test)]
#[path = "opencode_server_tests.rs"]
mod tests;
