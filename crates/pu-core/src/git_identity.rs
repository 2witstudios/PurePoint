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

    /// Whether a user name in this scheme's userinfo is part of the address
    /// (an SSH login). Every other scheme, unknown ones included, treats all
    /// userinfo as a credential (fail closed, D-H21).
    fn keeps_user(self) -> bool {
        matches!(self, Self::Ssh | Self::Git)
    }
}

/// git's `<transport>::<address>` form (remote helpers such as `hg::`,
/// `gcrypt::`, `codecommit::`): the transport and the address it is given.
fn split_transport(url: &str) -> Option<(&str, &str)> {
    let (transport, address) = url.split_once("::")?;
    // As git's `is_urlschemechar`: a letter, then letters, digits, `+`, `-`, `.`.
    let valid = transport
        .chars()
        .next()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && transport
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '-' | '.'));
    valid.then_some((transport, address))
}

/// `::` outside `[…]` (IPv6 literals hold their own).
fn has_unbracketed_double_colon(url: &str) -> bool {
    let mut depth = 0usize;
    let mut previous = '\0';
    for c in url.chars() {
        match c {
            '[' => depth += 1,
            ']' => depth = depth.saturating_sub(1),
            ':' if depth == 0 && previous == ':' => return true,
            _ => {}
        }
        previous = c;
    }
    false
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
    // A remote helper names the repository by its address.
    if let Some((transport, address)) = split_transport(url) {
        // One helper only: `a::b::c` is no address git would accept.
        // `ext::` and `fd::` take a command line or descriptors, not an
        // address, and a command line may carry a token: refuse them, and
        // any address with whitespace.
        if has_unbracketed_double_colon(address)
            || transport.eq_ignore_ascii_case("ext")
            || transport.eq_ignore_ascii_case("fd")
            || address.chars().any(char::is_whitespace)
        {
            return None;
        }
        // A helper's address is a URL or an absolute path, never a bare
        // word that only looks like a relative path.
        return match parse_remote(address)? {
            Remote::Local(path)
                if !(path.starts_with(['/', '\\', '~']) || is_windows_drive_path(&path)) =>
            {
                None
            }
            remote => Some(remote),
        };
    }
    // Any other `::` is no form git knows: refuse it rather than guess
    // where a credential might be.
    if has_unbracketed_double_colon(url) {
        return None;
    }
    if let Some((scheme, rest)) = split_scheme(url) {
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (authority, path) = rest.split_at(end);
        // An `@` past the authority is userinfo cut by a `/` in a password,
        // or nothing git would read: refuse it rather than show it.
        if path.contains('@') {
            return None;
        }
        if scheme.eq_ignore_ascii_case("file") {
            // file:// takes no userinfo.
            return (!authority.contains('@')).then(|| Remote::Local(file_url_path(rest)));
        }
        let scheme = Scheme::parse(scheme);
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
    // A path with an `@` may be a mangled URL whose userinfo a `/` or a
    // missing `:` hid (`https//TOKEN@host/o/r`): refuse it rather than show
    // it. A real repository folder with `@` in its path is the price.
    let looks_like_url = |path: &str| path.contains('@');
    if is_windows_drive_path(url) || url.starts_with(['/', '\\', '.', '~']) {
        return (!looks_like_url(url)).then(|| Remote::Local(url.to_owned()));
    }
    let Some((_, host, path)) = split_scp(url) else {
        // No host: a path relative to the repository.
        return (!looks_like_url(url)).then(|| Remote::Local(url.to_owned()));
    };
    if path.contains('@') {
        return None;
    }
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
    // By bytes: the path may hold non-ASCII text, where a str slice at a
    // fixed index would split a character.
    let rest = if rest
        .as_bytes()
        .get(.."localhost/".len())
        .is_some_and(|head| head.eq_ignore_ascii_case(b"localhost/"))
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
    if split_transport(url.trim()).is_some() {
        // A helper's address is the helper's to interpret: key it as written.
        return None;
    }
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
/// A remote helper's URL (`hg::https://host/r`) keys as its lowercased
/// transport, `::` and its address's key (`hg::host/r`), so it never merges
/// with the plain address. `None` when `url` names no repository.
pub fn remote_key(url: &str) -> Option<String> {
    let url = url.trim();
    if let Some((transport, address)) = split_transport(url) {
        let remote = parse_remote(url)?;
        // A helper may name a repository by its "host" alone, under a
        // scheme of its own (`codecommit::us-east-1://Repo`): key it by both,
        // so one name in two regions stays two repositories.
        let key = address_key(address).or_else(|| host_named_key(address, remote))?;
        return Some(format!("{}::{key}", transport.to_ascii_lowercase()));
    }
    address_key(url).or_else(|| match parse_remote(url)? {
        // A scheme of a helper's own (`codecommit://Repo`, region from the
        // AWS profile) may name the repository by its "host" alone
        // (MESH-ISSUE.2). A well-known scheme still needs a path.
        remote @ Remote::Network {
            scheme: Scheme::Other,
            ..
        } => host_named_key(url, remote),
        _ => None,
    })
}

/// `scheme/host[:port]`, the key of a repository named by its "host" alone.
fn host_named_key(url: &str, remote: Remote<'_>) -> Option<String> {
    let Remote::Network { host, port, .. } = remote else {
        return None;
    };
    let (scheme, _) = split_scheme(url)?;
    let host = match port {
        Some(port) => format!("{host}:{port}"),
        None => host,
    };
    Some(format!("{}/{host}", scheme.to_ascii_lowercase()))
}

/// [`remote_key`] of a URL that is not a remote helper's.
fn address_key(url: &str) -> Option<String> {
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

/// Whether `url` carries a password or token in its userinfo (D-H29):
/// `user:secret@` on any scheme, and any userinfo on a scheme other than SSH
/// and git, where a bare "user" may be a token (`https://TOKEN@host`, as
/// D-H21 reads it). A bare SSH login (`git@host:o/r`, `ssh://user@host/r`)
/// is not one. A remote helper's address is judged the same way.
pub fn carries_credentials(url: &str) -> bool {
    let url = url.trim();
    if let Some((transport, address)) = split_transport(url) {
        // `codecommit::<region>://<profile>@<repo>`; an http(s) address is
        // a URL like any other.
        if transport.eq_ignore_ascii_case(CODECOMMIT)
            && split_scheme(address).is_some_and(|(scheme, _)| {
                !matches!(Scheme::parse(scheme), Scheme::Http | Scheme::Https)
            })
        {
            return userinfo_carries_credentials(address, true);
        }
        return carries_credentials(address);
    }
    if let Some((scheme, _)) = split_scheme(url) {
        let profile = scheme.eq_ignore_ascii_case(CODECOMMIT);
        return userinfo_carries_credentials(url, profile);
    }
    if is_windows_drive_path(url) || url.starts_with(['/', '\\', '.', '~']) {
        return false;
    }
    split_scp(url)
        .and_then(|(userinfo, _, _)| userinfo)
        .is_some_and(|info| info.contains(':'))
}

/// git-remote-codecommit, whose userinfo names an AWS profile (D-H29).
const CODECOMMIT: &str = "codecommit";

/// Whether the authority of scheme URL `url` carries a password or token.
/// A bare user is a credential unless the scheme keeps it (an SSH login) or
/// it names a `profile` (codecommit); `user:secret` always is.
fn userinfo_carries_credentials(url: &str, profile: bool) -> bool {
    let Some((scheme, rest)) = split_scheme(url) else {
        return false;
    };
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (userinfo, _) = split_userinfo(&rest[..end]);
    userinfo.is_some_and(|info| {
        !info.is_empty() && (info.contains(':') || !(profile || Scheme::parse(scheme).keeps_user()))
    })
}

/// `url` safe to store, log and send (D-H21): passwords removed from
/// userinfo, all userinfo removed on every scheme but SSH and git (where a
/// "user" may be a token), queries and fragments removed; a remote helper's
/// address (`hg::…`) is stripped the same way. Local paths are returned as
/// written. `None` when `url` cannot be parsed, so a mangled URL is never
/// shown at all.
pub fn strip_credentials(url: &str) -> Option<String> {
    let url = url.trim();
    if let Some((transport, address)) = split_transport(url) {
        parse_remote(url)?;
        return Some(format!("{transport}::{}", strip_credentials(address)?));
    }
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
            .filter(|_| kind.keeps_user())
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

/// Whether `id` is a project ID as [`project_id`] or [`local_project_id`]
/// spells one: `p-` or `l-` and [`PROJECT_ID_HASH_LEN`] lowercase base32
/// characters.
pub fn is_project_id(id: &str) -> bool {
    let Some(hash) = id.strip_prefix("p-").or_else(|| id.strip_prefix("l-")) else {
        return false;
    };
    hash.len() == PROJECT_ID_HASH_LEN
        && hash
            .bytes()
            .all(|b| b.is_ascii_lowercase() || (b'2'..=b'7').contains(&b))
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
            if entry.section == "remote"
                && entry.key == "url"
                && entry.value.is_some()
                && let Some(name) = entry.subsection.as_deref()
                && !remotes.contains(&name)
            {
                remotes.push(name);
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
            // The longest prefix wins; of equal ones, the first read, as
            // git keeps it (system before global before repository).
            .fold(None, |best: Option<(&str, &str)>, candidate| match best {
                Some(best) if best.1.len() >= candidate.1.len() => Some(best),
                _ => Some(candidate),
            });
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

/// The folder name `git clone` would give `url`: its last path segment
/// without a trailing `/` or `.git`. `None` when `url` cannot be parsed or
/// names no repository (`https://host/`, `..`).
pub fn repository_name(url: &str) -> Option<String> {
    let stripped = strip_credentials(url)?;
    let helper = split_transport(&stripped);
    let address = helper.map_or(stripped.as_str(), |(_, address)| address);
    let address = address.trim_end_matches(['/', '\\']);
    let after_scheme = split_scheme(address).map_or(address, |(_, rest)| {
        // Only a path after the authority names a repository, except in a
        // remote helper's address (`codecommit::region://repo`).
        rest.find('/')
            .map_or(if helper.is_some() { rest } else { "" }, |slash| {
                &rest[slash..]
            })
    });
    let last = after_scheme.rsplit(['/', '\\', ':']).next()?;
    let name = last.strip_suffix(".git").unwrap_or(last);
    (!name.is_empty() && name != "." && name != "..").then(|| name.to_owned())
}

/// `text` (a git error message) safe to show: every occurrence of `url` is
/// replaced by its [`strip_credentials`] form (or `<remote>` when it cannot
/// be parsed), and any other `scheme://userinfo@` loses its userinfo, so a
/// token in a remote URL never reaches a client, a log or the CLI.
pub fn redact_credentials(text: &str, url: &str) -> String {
    let url = url.trim();
    let mut text = if url.is_empty() {
        text.to_owned()
    } else {
        text.replace(
            url,
            &strip_credentials(url).unwrap_or_else(|| "<remote>".into()),
        )
    };
    let mut from = 0;
    while let Some(at) = text[from..].find("://") {
        let start = from + at + 3;
        let end = text[start..]
            .find(|c: char| c == '/' || c.is_whitespace() || matches!(c, '\'' | '"' | '`'))
            .map_or(text.len(), |n| start + n);
        if let Some(user_end) = text[start..end].rfind('@') {
            text.replace_range(start..start + user_end + 1, "");
        }
        from = start;
    }
    text
}

#[cfg(test)]
#[path = "git_identity_tests.rs"]
mod tests;
