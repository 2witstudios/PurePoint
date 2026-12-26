//! Append-only logs of who did what: machines and devices
//! (`mesh/audit.log`), and this machine's agents (`audit/agents.log`).
//!
//! They have one format, `<Unix seconds> <words> <field>=<value> …`, one
//! writer and one reader. They are two files so that a busy agent can't push
//! what another machine did out of the log.

use std::collections::VecDeque;
use std::io::{self, Seek as _, SeekFrom, Write as _};
use std::path::{Path, PathBuf};

use indexmap::IndexMap;

use crate::private_fs::{create_private_dir, open_private_file, open_private_no_follow};
use crate::protocol::AuditEntry;

/// A log rotates once it reaches this size (10 MiB, A3).
pub const AUDIT_ROTATE_BYTES: u64 = 10 * 1024 * 1024;
/// How many rotated files are kept (`.1`, the newest, to `.3`; A3).
pub const AUDIT_KEEP: usize = 3;

/// What an entry says without a name of its own: `rename member=…`.
const EVENT: &str = "event";
/// The fields that say who did something, or to whom.
const WHO: &[&str] = &[
    "by", "from", "agent", "on", "made", "peer", "device", "machine", "member", "admin",
];

/// One log.
#[derive(Debug, Clone)]
pub struct AuditLog {
    dir: PathBuf,
    name: &'static str,
}

/// Which entries to read.
#[derive(Debug, Clone, Default)]
pub struct Wanted<'a> {
    /// An agent's, a machine's or a device's ID.
    pub about: Option<&'a str>,
    /// Unix seconds.
    pub since: Option<i64>,
}

impl Wanted<'_> {
    fn takes(&self, entry: &AuditEntry) -> bool {
        self.about.is_none_or(|about| {
            WHO.iter()
                .filter_map(|field| entry.fields.get(*field))
                // `from` lists several.
                .any(|value| value.split(',').any(|id| id == about))
        })
    }
}

impl AuditLog {
    pub fn new(dir: PathBuf, name: &'static str) -> Self {
        Self { dir, name }
    }

    /// What this machine's agents did, under its `~/.pu`.
    pub fn agents(pu_dir: &Path) -> Self {
        Self::new(pu_dir.join("audit"), "agents.log")
    }

    fn file(&self, rotated: usize) -> PathBuf {
        self.dir.join(match rotated {
            0 => self.name.to_owned(),
            n => format!("{}.{n}", self.name),
        })
    }

    /// Several lines, `(time, line)` in order, with one open of the log: on
    /// Windows each open sets the directory's and the file's DACL, so a line
    /// at a time cannot keep up with a busy peer (MESH-ISSUE.46). A failed
    /// write is logged and dropped: the audit never fails a request (A3).
    pub fn append(&self, lines: &[(i64, String)]) {
        if lines.is_empty() {
            return;
        }
        if let Err(error) = self.try_append(lines) {
            tracing::warn!(log = self.name, %error, lines = lines.len(), "could not write the audit log");
        }
    }

    fn try_append(&self, lines: &[(i64, String)]) -> io::Result<()> {
        use std::fmt::Write as _;
        // One writer at a time in this process, so a rotation never races
        // an append.
        static WRITING: std::sync::Mutex<()> = std::sync::Mutex::new(());
        let _writing = WRITING.lock().unwrap_or_else(|e| e.into_inner());
        // The directory is made private once, when it is missing: never per
        // line. On Windows that sets a protected DACL, which Windows carries
        // down the whole tree on every call (MESH-ISSUE.46).
        if !self.dir.is_dir() {
            create_private_dir(&self.dir)?;
        }
        let path = self.file(0);
        if std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= AUDIT_ROTATE_BYTES) {
            for n in (0..AUDIT_KEEP).rev() {
                let from = self.file(n);
                if from.exists() {
                    std::fs::rename(&from, self.file(n + 1))?;
                }
            }
        }
        let mut file = open_private_file(&path)?;
        // A log an older version left readable is made private too (A3).
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt as _;
            if file.metadata()?.permissions().mode() & 0o777 != 0o600 {
                file.set_permissions(std::fs::Permissions::from_mode(0o600))?;
            }
        }
        let mut text = String::new();
        for (at, line) in lines {
            let _ = writeln!(text, "{at} {line}");
        }
        file.seek(SeekFrom::End(0))?;
        file.write_all(text.as_bytes())
    }

    /// The newest `limit` entries that are `wanted`, oldest first, and
    /// whether older ones were left out. A file that is missing has none.
    pub fn read(&self, wanted: &Wanted<'_>, limit: usize) -> io::Result<(Vec<AuditEntry>, bool)> {
        let mut found = VecDeque::new();
        for n in 0..=AUDIT_KEEP {
            let text = match open_private_no_follow(&self.file(n)).and_then(io::read_to_string) {
                Ok(text) => text,
                Err(error) if error.kind() == io::ErrorKind::NotFound => continue,
                Err(error) => return Err(error),
            };
            for entry in text.lines().rev().filter_map(parse) {
                // Written in order, give or take a second.
                if wanted.since.is_some_and(|since| entry.at < since) {
                    return Ok((found.into(), false));
                }
                if !wanted.takes(&entry) {
                    continue;
                }
                if found.len() == limit {
                    return Ok((found.into(), true));
                }
                found.push_front(entry);
            }
        }
        Ok((found.into(), false))
    }
}

/// One line, or `None` for what isn't one.
fn parse(line: &str) -> Option<AuditEntry> {
    let (at, rest) = line.split_once(' ')?;
    let at = at.parse().ok()?;
    let mut fields = IndexMap::<String, String>::new();
    // A word that names no field goes on with the one before it: a name with
    // a space in it, or what happened.
    let mut last = EVENT.to_owned();
    for word in rest.split(' ') {
        match word.split_once('=') {
            Some((name, value)) => {
                last = name.to_owned();
                fields.insert(last.clone(), unescape(value));
            }
            None => {
                let value = fields.entry(last.clone()).or_default();
                if !value.is_empty() {
                    value.push(' ');
                }
                value.push_str(&unescape(word));
            }
        }
    }
    Some(AuditEntry { at, fields })
}

/// One field's value, always one word: control characters, whitespace, `=`
/// and `\` as `\xNN` or `\u{…}`, and nothing as `-`. So nothing a caller
/// chose can end a line or forge another field.
pub fn field(text: &str) -> String {
    if text.is_empty() {
        return "-".into();
    }
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_control() || c.is_whitespace() || c == '=' || c == '\\' {
            if c.is_ascii() {
                out.push_str(&format!("\\x{:02x}", c as u32));
            } else {
                out.push_str(&format!("\\u{{{:x}}}", c as u32));
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// What [`field`] was given. Characters that could redraw a terminal stay
/// escaped: a reader prints this.
fn unescape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('\\') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let code = |digits: &str| {
            u32::from_str_radix(digits, 16)
                .ok()
                .and_then(char::from_u32)
        };
        let escaped = if let Some(digits) = rest.strip_prefix("\\x") {
            digits.get(..2).and_then(|digits| Some((code(digits)?, 4)))
        } else {
            rest.strip_prefix("\\u{").and_then(|digits| {
                let end = digits.find('}')?;
                Some((code(&digits[..end])?, end + 4))
            })
        };
        let (taken, length) = match escaped {
            Some((c, length)) if !c.is_control() => {
                out.push(c);
                rest = &rest[length..];
                continue;
            }
            Some((_, length)) => (&rest[..length], length),
            None => ("\\", 1),
        };
        out.push_str(taken);
        rest = &rest[length..];
    }
    out + rest
}

#[cfg(test)]
mod tests {
    use super::*;

    fn log(dir: &Path) -> AuditLog {
        AuditLog::agents(dir)
    }

    fn values(entry: &AuditEntry) -> Vec<(&str, &str)> {
        let fields = entry.fields.iter();
        fields.map(|(k, v)| (k.as_str(), v.as_str())).collect()
    }

    #[test]
    fn given_any_text_should_read_back_the_fields_that_were_written() {
        let home = tempfile::tempdir().unwrap();
        let text = "a b=c\\\u{2028}é";
        log(home.path()).append(&[(7, format!("by=ag-1 op={} call=-", field(text)))]);
        let (entries, more) = log(home.path()).read(&Wanted::default(), 10).unwrap();
        assert_eq!((entries.len(), more, entries[0].at), (1, false, 7));
        assert_eq!(
            values(&entries[0]),
            [("by", "ag-1"), ("op", text), ("call", "-")]
        );
    }

    #[test]
    fn given_a_line_break_or_an_escape_should_never_print_it() {
        assert_eq!(field("a\nby=x"), "a\\x0aby\\x3dx");
        assert_eq!(unescape(&field("a\n\u{1b}[2J")), "a\\x0a\\x1b[2J");
        for broken in ["\\", "\\x", "\\xg1", "\\u{", "\\u{110000}", "\\xé"] {
            assert_eq!(unescape(broken), broken);
        }
    }

    #[test]
    fn given_words_without_a_field_should_keep_them() {
        let event = parse("3 rename member=m-1 name=My Mac").unwrap();
        assert_eq!(
            values(&event),
            [("event", "rename"), ("member", "m-1"), ("name", "My Mac")]
        );
        let bare = parse("3 keep root key from another admin").unwrap();
        assert_eq!(
            values(&bare),
            [("event", "keep root key from another admin")]
        );
        assert_eq!(parse("no time"), None);
    }

    #[test]
    fn given_more_than_asked_for_should_keep_the_newest_across_rotated_files() {
        let home = tempfile::tempdir().unwrap();
        let log = log(home.path());
        log.append(&[(1, "by=ag-1 op=a".into()), (2, "by=ag-2 op=b".into())]);
        std::fs::rename(log.file(0), log.file(1)).unwrap();
        log.append(&[(3, "by=ag-2 from=ag-1,person op=c".into())]);

        let read = |about, since, limit| {
            let (entries, more) = log.read(&Wanted { about, since }, limit).unwrap();
            let times: Vec<_> = entries.iter().map(|entry| entry.at).collect();
            (times, more)
        };
        assert_eq!(read(None, None, 9), (vec![1, 2, 3], false));
        assert_eq!(read(None, None, 2), (vec![2, 3], true));
        assert_eq!(read(Some("ag-1"), None, 9), (vec![1, 3], false));
        assert_eq!(read(None, Some(2), 9), (vec![2, 3], false));
        assert_eq!(read(Some("ag"), None, 9), (vec![], false));
    }

    #[test]
    fn given_no_log_yet_should_have_no_entries() {
        let home = tempfile::tempdir().unwrap();
        let (entries, more) = log(home.path()).read(&Wanted::default(), 9).unwrap();
        assert!(entries.is_empty() && !more);
    }
}
