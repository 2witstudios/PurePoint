//! A project's git identity (MESH-PROJ.1; plan D-H15, D-H16, D-H17, D-H21).
//!
//! A project is its git remote: every daemon derives the same project ID from
//! the normalized identifying remote, with no hub and no coordination. This
//! module is pure: it parses git config text and remote URLs, chooses the
//! identifying remote and derives IDs. Reading `.git` is the engine's job.
//!
//! Credentials never leave this module: [`strip_credentials`] removes
//! userinfo passwords, HTTP userinfo, queries and fragments, and
//! [`remote_key`] keeps only host, port and path. Errors never quote config
//! text or URLs (D-H21).

use sha2::{Digest, Sha256};

/// Characters of base32 kept in a project ID.
pub const PROJECT_ID_HASH_LEN: usize = 16;

/// Hosts whose repository paths are case-insensitive, so their keys lowercase
/// the path as well as the host.
const CASE_INSENSITIVE_PATH_HOSTS: [&str; 3] = ["github.com", "gitlab.com", "bitbucket.org"];

/// A remote URL, split into what identifies the repository.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Remote<'a> {
    /// A repository reached over the network.
    Network {
        scheme: Scheme,
        /// Lowercased; IPv6 literals keep their brackets.
        host: String,
        /// Only when it is not the scheme's default.
        port: Option<u16>,
        path: &'a str,
    },
    /// A repository on this computer (a path or a `file://` URL).
    Local(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Scheme {
    Ssh,
    Git,
    Http,
    Https,
    Ftp,
    Ftps,
    Other,
}

impl Scheme {
    fn parse(scheme: &str) -> Self {
        match scheme.to_ascii_lowercase().as_str() {
            "ssh" | "git+ssh" | "ssh+git" => Self::Ssh,
            "git" => Self::Git,
            "http" => Self::Http,
            "https" => Self::Https,
            "ftp" => Self::Ftp,
            "ftps" => Self::Ftps,
            _ => Self::Other,
        }
    }

    fn default_port(self) -> Option<u16> {
        match self {
            Self::Ssh => Some(22),
            Self::Git => Some(9418),
            Self::Http => Some(80),
            Self::Https => Some(443),
            Self::Ftp => Some(21),
            Self::Ftps => Some(990),
            Self::Other => None,
        }
    }

    /// Schemes whose userinfo is a credential (a token or user:password),
    /// never part of the address.
    fn userinfo_is_secret(self) -> bool {
        matches!(self, Self::Http | Self::Https | Self::Ftp | Self::Ftps)
    }
}

/// `scheme://rest` when `scheme` is a URL scheme.
fn split_scheme(url: &str) -> Option<(&str, &str)> {
    let (scheme, rest) = url.split_once("://")?;
    let valid = scheme
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && scheme
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some((scheme, rest))
}

/// `C:\…`, `C:/…` or a bare `C:`.
fn is_windows_drive_path(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.len() >= 2
        && bytes[0].is_ascii_alphabetic()
        && bytes[1] == b':'
        && (bytes.len() == 2 || matches!(bytes[2], b'\\' | b'/'))
}

/// The first `:` outside `[…]`, as git finds the host of an scp-like URL.
fn scp_separator(url: &str) -> Option<usize> {
    let mut depth = 0usize;
    for (index, c) in url.char_indices() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ':' if depth == 0 => return Some(index),
            '/' | '\\' if depth == 0 => return None,
            _ => {}
        }
    }
    None
}

/// Splits an scp-like `[userinfo@]host:path` into its parts: the userinfo
/// ends at the last `@` before any `/`, the host at the next `:` outside
/// `[…]`. `None` when a `/` comes first (a local path).
fn split_scp(url: &str) -> Option<(Option<&str>, &str, &str)> {
    let slash = url.find(['/', '\\']).unwrap_or(url.len());
    let (userinfo, rest) = match url[..slash].rfind('@') {
        Some(at) => (Some(&url[..at]), &url[at + 1..]),
        None => (None, url),
    };
    let separator = scp_separator(rest)?;
    Some((userinfo, &rest[..separator], &rest[separator + 1..]))
}

/// Splits `[user[:password]@]host[:port]` into userinfo and host/port.
fn split_userinfo(authority: &str) -> (Option<&str>, &str) {
    match authority.rsplit_once('@') {
        Some((userinfo, host)) => (Some(userinfo), host),
        None => (None, authority),
    }
}

/// A host as it goes into a key: lowercased, letters, digits, `.`, `-`, `_`,
/// or a bracketed IPv6 literal. Anything else is no host (a mangled URL
/// whose "host" may be part of a credential).
fn normalize_host(host: &str) -> Option<String> {
    let valid = if let Some(inner) = host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        !inner.is_empty()
            && inner
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.' | '%'))
    } else {
        !host.is_empty()
            && host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
    };
    valid.then(|| host.to_ascii_lowercase())
}

/// Splits `host[:port]` (IPv6 hosts in brackets). A port must be digits.
fn split_port(host_port: &str) -> Option<(&str, Option<u16>)> {
    let (host, port) = if host_port.starts_with('[') {
        let end = host_port.find(']')?;
        let (host, rest) = host_port.split_at(end + 1);
        match rest {
            "" => (host, None),
            _ => (host, Some(rest.strip_prefix(':')?)),
        }
    } else {
        match host_port.rsplit_once(':') {
            Some((host, port)) => (host, Some(port)),
            None => (host_port, None),
        }
    };
    let port = match port {
        None | Some("") => None,
        Some(port) if port.chars().all(|c| c.is_ascii_digit()) => Some(port.parse().ok()?),
        Some(_) => return None,
    };
    Some((host, port))
}

/// Cuts a query or fragment, which may carry a token.
fn without_query(text: &str) -> &str {
    text.find(['?', '#']).map_or(text, |end| &text[..end])
}

fn parse_remote(url: &str) -> Option<Remote<'_>> {
    let url = url.trim();
    if url.is_empty() {
        return None;
    }
    if let Some((scheme, rest)) = split_scheme(url) {
        if scheme.eq_ignore_ascii_case("file") {
            return Some(Remote::Local(file_url_path(rest)));
        }
        let scheme = Scheme::parse(scheme);
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        let (_, host_port) = split_userinfo(authority);
        let (host, port) = split_port(host_port)?;
        let host = normalize_host(host)?;
        let port = port.filter(|port| Some(*port) != scheme.default_port());
        return Some(Remote::Network {
            scheme,
            host,
            port,
            path: without_query(path),
        });
    }
    if is_windows_drive_path(url) || url.starts_with(['/', '\\', '.', '~']) {
        return Some(Remote::Local(url.to_owned()));
    }
    let Some((_, host, path)) = split_scp(url) else {
        // No host: a path relative to the repository.
        return Some(Remote::Local(url.to_owned()));
    };
    let host = normalize_host(host)?;
    Some(Remote::Network {
        scheme: Scheme::Ssh,
        host,
        port: None,
        path,
    })
}

/// The path of a `file://` URL: `file:///srv/r`, `file://localhost/srv/r`
/// and `file:///C:/r` give `/srv/r`, `/srv/r` and `C:/r`.
fn file_url_path(rest: &str) -> String {
    let rest = without_query(rest);
    let rest = if rest.len() >= "localhost/".len()
        && rest[.."localhost".len()].eq_ignore_ascii_case("localhost")
        && rest.as_bytes()["localhost".len()] == b'/'
    {
        &rest["localhost".len()..]
    } else {
        rest
    };
    match rest.strip_prefix('/') {
        Some(after) if is_windows_drive_path(after) => after.to_owned(),
        _ => rest.to_owned(),
    }
}

/// The path of a local-path or `file://` remote, as written (possibly
/// relative to the repository), so the engine can canonicalize it before
/// keying it with [`local_remote_key`]. `None` for network remotes.
pub fn local_remote_path(url: &str) -> Option<String> {
    match parse_remote(url)? {
        Remote::Local(path) => Some(path),
        Remote::Network { .. } => None,
    }
}

/// The key of a repository on this computer: `file:` + its path with `/`
/// separators and no trailing separator (the caller canonicalizes it).
pub fn local_remote_key(path: &str) -> String {
    let mut path = path.replace('\\', "/");
    while path.len() > 1 && path.ends_with('/') && !path.ends_with(":/") {
        path.pop();
    }
    format!("file:{path}")
}

/// The remote key of `url` (D-H15): `host[:port]/path` with the scheme,
/// userinfo, default port, query, trailing `/` and `.git` removed, the host
/// lowercased, and the path lowercased on hosts whose paths ignore case.
/// SSH, scp-like and HTTPS spellings of one repository give one key. Local
/// paths and `file://` URLs key as `file:<path>` (see [`local_remote_key`]).
/// `None` when `url` names no repository.
pub fn remote_key(url: &str) -> Option<String> {
    match parse_remote(url)? {
        Remote::Local(path) => Some(local_remote_key(&path)),
        Remote::Network {
            host, port, path, ..
        } => {
            let mut segments: Vec<&str> = path.split('/').filter(|s| !s.is_empty()).collect();
            let last = segments.pop()?;
            let last = strip_suffix_ignore_case(last, ".git");
            if !last.is_empty() {
                segments.push(last);
            }
            if segments.is_empty() {
                return None;
            }
            let mut path = segments.join("/");
            if CASE_INSENSITIVE_PATH_HOSTS.contains(&host.as_str()) {
                path.make_ascii_lowercase();
            }
            Some(match port {
                Some(port) => format!("{host}:{port}/{path}"),
                None => format!("{host}/{path}"),
            })
        }
    }
}

fn strip_suffix_ignore_case<'a>(text: &'a str, suffix: &str) -> &'a str {
    let cut = text.len().wrapping_sub(suffix.len());
    if text.len() >= suffix.len()
        && text.is_char_boundary(cut)
        && text[cut..].eq_ignore_ascii_case(suffix)
    {
        &text[..cut]
    } else {
        text
    }
}

/// `url` safe to store, log and send (D-H21): passwords removed from
/// userinfo, all userinfo removed on HTTP(S)/FTP(S) (where a "user" is
/// usually a token), queries and fragments removed. Local paths are
/// returned as written. `None` when `url` cannot be parsed, so a mangled URL
/// is never shown at all.
pub fn strip_credentials(url: &str) -> Option<String> {
    let url = url.trim();
    let remote = parse_remote(url)?;
    if let Remote::Local(path) = remote {
        return Some(if split_scheme(url).is_some() {
            format!(
                "file://{}",
                if path.starts_with('/') {
                    path
                } else {
                    format!("/{path}")
                }
            )
        } else {
            path
        });
    }
    if let Some((scheme, rest)) = split_scheme(url) {
        let kind = Scheme::parse(scheme);
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        let (userinfo, host_port) = split_userinfo(authority);
        let user = userinfo
            .filter(|_| !kind.userinfo_is_secret())
            .map(|info| info.split_once(':').map_or(info, |(user, _)| user))
            .filter(|user| !user.is_empty());
        let user = user.map(|user| format!("{user}@")).unwrap_or_default();
        return Some(format!(
            "{scheme}://{user}{host_port}{}",
            without_query(path)
        ));
    }
    // scp-like: `[user@]host:path`. A user here is an SSH login, not a secret,
    // but a `user:password` form is cut to the user.
    let (userinfo, host, path) = split_scp(url)?;
    let user = userinfo
        .map(|info| info.split_once(':').map_or(info, |(user, _)| user))
        .filter(|user| !user.is_empty())
        .map(|user| format!("{user}@"))
        .unwrap_or_default();
    Some(format!("{user}{host}:{}", without_query(path)))
}

/// Lowercase RFC 4648 base32 without padding.
fn base32_lower(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 32] = b"abcdefghijklmnopqrstuvwxyz234567";
    let mut out = String::with_capacity(bytes.len().div_ceil(5) * 8);
    let (mut buffer, mut bits) = (0u32, 0u32);
    for &byte in bytes {
        buffer = (buffer << 8) | u32::from(byte);
        bits += 8;
        while bits >= 5 {
            bits -= 5;
            out.push(ALPHABET[((buffer >> bits) & 31) as usize] as char);
        }
        buffer &= (1 << bits) - 1;
    }
    if bits > 0 {
        out.push(ALPHABET[((buffer << (5 - bits)) & 31) as usize] as char);
    }
    out
}

fn hash_id(prefix: &str, text: &str) -> String {
    let digest = Sha256::digest(text.as_bytes());
    let mut encoded = base32_lower(&digest);
    encoded.truncate(PROJECT_ID_HASH_LEN);
    format!("{prefix}{encoded}")
}

/// The project ID of a remote key (D-H15): `p-` + the first 16 lowercase
/// base32 characters of SHA-256 of the key.
pub fn project_id(remote_key: &str) -> String {
    hash_id("p-", remote_key)
}

/// The ID of a repository with no identifying remote (D-H16): `l-` + the same
/// hash over `"<daemon install id>\n<canonical root>"`, so it is never merged
/// with another computer's folder of the same name.
pub fn local_project_id(install_id: &str, canonical_root: &str) -> String {
    hash_id("l-", &format!("{install_id}\n{canonical_root}"))
}

// --- git config -----------------------------------------------------------

/// One `key = value` of a git config file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigEntry {
    /// Lowercased.
    pub section: String,
    /// Case-sensitive, as git keeps it (`[branch "Main"]`).
    pub subsection: Option<String>,
    /// Lowercased.
    pub key: String,
    /// `None` for a bare key (boolean true).
    pub value: Option<String>,
}

/// A parsed git config file. `include` directives are not followed.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct GitConfig {
    pub entries: Vec<ConfigEntry>,
}

/// Why a config file could not be read. Names the line, never its text,
/// which may hold a credential-bearing URL (D-H21).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub line: usize,
    pub reason: &'static str,
}

impl std::fmt::Display for ConfigError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "git config line {}: {}", self.line, self.reason)
    }
}

impl std::error::Error for ConfigError {}

impl GitConfig {
    /// Parses git config text the way git does for the keys PurePoint reads:
    /// `[section]`, `[section "subsection"]`, legacy `[section.subsection]`,
    /// `#`/`;` comments, quotes, escapes and `\` line continuations.
    pub fn parse(text: &str) -> Result<Self, ConfigError> {
        let mut config = Self::default();
        let mut section: Option<(String, Option<String>)> = None;
        let mut lines = text.lines().enumerate();
        while let Some((index, raw)) = lines.next() {
            let line_no = index + 1;
            let err = |reason| ConfigError {
                line: line_no,
                reason,
            };
            let trimmed = raw.trim_start_matches('\u{feff}').trim();
            if trimmed.is_empty() || trimmed.starts_with(['#', ';']) {
                continue;
            }
            let mut rest = trimmed;
            if rest.starts_with('[') {
                let (header, after) =
                    parse_section_header(rest).ok_or(err("bad section header"))?;
                section = Some(header);
                rest = after.trim_start();
                if rest.is_empty() || rest.starts_with(['#', ';']) {
                    continue;
                }
            }
            let Some((name, sub)) = section.clone() else {
                return Err(err("key outside any section"));
            };
            let key_end = rest
                .find(|c: char| !(c.is_ascii_alphanumeric() || c == '-'))
                .unwrap_or(rest.len());
            let key = &rest[..key_end];
            if !key.chars().next().is_some_and(|c| c.is_ascii_alphabetic()) {
                return Err(err("bad key name"));
            }
            let after_key = rest[key_end..].trim_start();
            let value = if after_key.is_empty() || after_key.starts_with(['#', ';']) {
                None
            } else if let Some(raw_value) = after_key.strip_prefix('=') {
                let mut buffer = raw_value.to_owned();
                // A value ending in an odd run of `\` continues on the next line.
                while ends_with_continuation(&buffer) {
                    buffer.pop();
                    match lines.next() {
                        Some((_, next)) => buffer.push_str(next),
                        None => break,
                    }
                }
                Some(parse_value(&buffer).ok_or(err("bad value"))?)
            } else {
                return Err(err("expected `=` after key"));
            };
            config.entries.push(ConfigEntry {
                section: name,
                subsection: sub,
                key: key.to_ascii_lowercase(),
                value,
            });
        }
        Ok(config)
    }

    fn values<'a>(&'a self, section: &str, subsection: Option<&str>, key: &str) -> Vec<&'a str> {
        self.entries
            .iter()
            .filter(|e| {
                e.section == section && e.subsection.as_deref() == subsection && e.key == key
            })
            .filter_map(|e| e.value.as_deref())
            .collect()
    }

    /// The last value of `section[.subsection].key`, as `git config --get`.
    pub fn get(&self, section: &str, subsection: Option<&str>, key: &str) -> Option<&str> {
        self.values(section, subsection, key).pop()
    }

    /// Remotes with a URL, in the order they first appear.
    pub fn remotes(&self) -> Vec<&str> {
        let mut remotes: Vec<&str> = Vec::new();
        for entry in &self.entries {
            if entry.section == "remote" && entry.key == "url" && entry.value.is_some() {
                if let Some(name) = entry.subsection.as_deref() {
                    if !remotes.contains(&name) {
                        remotes.push(name);
                    }
                }
            }
        }
        remotes
    }

    /// The fetch URL of `remote` (its first `url`), after `url.<base>.insteadOf`
    /// rewriting (longest matching prefix wins). Raw: may hold credentials.
    pub fn remote_url(&self, remote: &str) -> Option<String> {
        let url = *self.values("remote", Some(remote), "url").first()?;
        let rewrite = self
            .entries
            .iter()
            .filter(|e| e.section == "url" && e.key == "insteadof")
            .filter_map(|e| Some((e.subsection.as_deref()?, e.value.as_deref()?)))
            .filter(|(_, prefix)| !prefix.is_empty() && url.starts_with(prefix))
            .max_by_key(|(_, prefix)| prefix.len());
        Some(match rewrite {
            Some((base, prefix)) => format!("{base}{}", &url[prefix.len()..]),
            None => url.to_owned(),
        })
    }

    /// The remote `branch` tracks (`branch.<name>.remote`).
    pub fn branch_remote(&self, branch: &str) -> Option<&str> {
        self.get("branch", Some(branch), "remote")
    }
}

fn ends_with_continuation(text: &str) -> bool {
    text.chars().rev().take_while(|c| *c == '\\').count() % 2 == 1
}

/// `[name]`, `[name "sub"]` or `[name.sub]`, and what follows `]`.
fn parse_section_header(text: &str) -> Option<((String, Option<String>), &str)> {
    let body = text.strip_prefix('[')?;
    let name_end = body.find(|c: char| c == ']' || c.is_whitespace() || c == '"')?;
    let name = &body[..name_end];
    let valid_name = |name: &str| {
        !name.is_empty()
            && name
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
    };
    if !valid_name(name) {
        return None;
    }
    let after_name = body[name_end..].trim_start();
    if let Some(after) = after_name.strip_prefix(']') {
        // Legacy `[section.subsection]`: the subsection is lowercased.
        return Some(match name.split_once('.') {
            Some((section, sub)) => (
                (section.to_ascii_lowercase(), Some(sub.to_ascii_lowercase())),
                after,
            ),
            None => ((name.to_ascii_lowercase(), None), after),
        });
    }
    let mut chars = after_name.strip_prefix('"')?.char_indices();
    let mut sub = String::new();
    while let Some((index, c)) = chars.next() {
        match c {
            '\\' => sub.push(chars.next()?.1),
            '"' => {
                let after = after_name[1 + index + 1..].strip_prefix(']')?;
                return Some(((name.to_ascii_lowercase(), Some(sub)), after));
            }
            _ => sub.push(c),
        }
    }
    None
}

/// A config value: quotes removed, escapes applied, a trailing comment and
/// surrounding whitespace dropped (whitespace inside quotes kept).
fn parse_value(raw: &str) -> Option<String> {
    let mut value = String::new();
    let mut quoted = false;
    // Length of `value` up to the last character that must be kept, so
    // trailing whitespace outside quotes is dropped.
    let mut kept = 0;
    let mut chars = raw.trim_start().chars();
    while let Some(c) = chars.next() {
        match c {
            '"' => quoted = !quoted,
            '\\' => {
                value.push(match chars.next()? {
                    'n' => '\n',
                    't' => '\t',
                    'b' => '\u{8}',
                    c @ ('"' | '\\') => c,
                    _ => return None,
                });
                kept = value.len();
                continue;
            }
            '#' | ';' if !quoted => break,
            c => value.push(c),
        }
        if quoted || !value.ends_with(char::is_whitespace) {
            kept = value.len();
        }
    }
    if quoted {
        return None;
    }
    value.truncate(kept);
    Some(value)
}

/// The identifying remote (D-H17): `origin`; else the only remote; else the
/// remote `default_branch` tracks; else none. A fork whose `origin` is the
/// fork is its own project.
pub fn identifying_remote<'a>(
    config: &'a GitConfig,
    default_branch: Option<&str>,
) -> Option<&'a str> {
    let remotes = config.remotes();
    if remotes.contains(&"origin") {
        return Some("origin");
    }
    if let [only] = remotes.as_slice() {
        return Some(only);
    }
    let tracked = config.branch_remote(default_branch?)?;
    remotes.into_iter().find(|remote| *remote == tracked)
}

#[cfg(test)]
#[path = "git_identity_tests.rs"]
mod tests;
