//! Whether agents can change what an entry runs, and so get at its keys: the
//! person reads that beside them. Nothing is refused for it.

use std::path::{Path, PathBuf};

use pu_core::protocol::Runs;

use super::expand;

/// These run whatever they are given.
const SHELLS: [&str; 10] = [
    "sh",
    "bash",
    "zsh",
    "fish",
    "dash",
    "ksh",
    "nu",
    "cmd",
    "powershell",
    "pwsh",
];
/// So do these, unless the entry says what. Without the version in the name.
const RUNNERS: [&str; 13] = [
    "python",
    "uvx",
    "bunx",
    "node",
    "deno",
    "bun",
    "ruby",
    "perl",
    "php",
    "osascript",
    "env",
    "npx",
];

/// Whether `runs` is a shell that takes an agent's arguments, or something
/// in one of `theirs`, the folders that agents work in.
pub(super) fn is_changeable(runs: &Runs, home: &Path, theirs: &[PathBuf]) -> bool {
    let is_theirs = |path: &Path| theirs.iter().any(|folder| is_in(path, folder));
    let named = |word: &str| match word.starts_with('~') {
        true => expand(word, home),
        false => PathBuf::from(word),
    };
    match runs {
        Runs::Web { .. } => false,
        Runs::Server {
            command,
            args,
            folder,
            ..
        } => {
            // What it loads may be there too.
            let folder = folder.as_deref().map_or_else(|| home.to_owned(), named);
            let values = args.iter().filter_map(|word| Some(word.split_once('=')?.1));
            let words = std::iter::once(command).chain(args).map(String::as_str);
            is_theirs(&folder)
                || (words.chain(values)).any(|word| is_theirs(&folder.join(named(word))))
        }
        // It runs in the agent's folder, with the agent's arguments.
        Runs::Program { command, args, .. } => {
            let file = command.rsplit(['/', '\\']).next().unwrap_or_default();
            let file = file.to_ascii_lowercase();
            let file = file.strip_suffix(".exe").unwrap_or(&file);
            let runner = file.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
            // With `-i` they read on from what they are given.
            let nothing_named = args.iter().all(|word| word.starts_with('-'))
                || args.iter().any(|word| word == "-i");
            // `--config=./x` names one too.
            let values = args.iter().filter_map(|word| Some(word.split_once('=')?.1));
            let words = || args.iter().map(String::as_str).chain(values.clone());
            let of_folder = |word: &str| {
                let word = word.replace('\\', "/");
                word.starts_with("./") || word.starts_with("../")
            };
            let is_path = command.contains('/') || cfg!(windows) && command.contains('\\');
            SHELLS.contains(&file)
                || nothing_named && RUNNERS.contains(&runner)
                || is_path && !named(command).has_root()
                || words().any(of_folder)
                || std::iter::once(command.as_str())
                    .chain(words())
                    .any(|word| is_theirs(&named(word)))
        }
    }
}

/// Whether `path` is `folder` or in it, as the two are written.
fn is_in(path: &Path, folder: &Path) -> bool {
    use std::path::Component;
    let parts = |path: &Path| {
        let mut parts = Vec::new();
        for part in path.components() {
            match part {
                Component::CurDir => {}
                Component::ParentDir => {
                    parts.pop();
                }
                part => {
                    let part = part.as_os_str().to_string_lossy();
                    parts.push(match cfg!(any(windows, target_os = "macos")) {
                        true => part.to_lowercase(),
                        false => part.into_owned(),
                    });
                }
            }
        }
        parts
    };
    parts(path).starts_with(&parts(folder))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn is(runs: &Runs) -> bool {
        let home = Path::new("/home/me");
        is_changeable(runs, home, &["/home/me/work/site".into()])
    }

    #[test]
    fn given_a_program_should_tell_what_agents_can_change() {
        for (line, changeable) in [
            ("sh -c true", true),
            ("/bin/ZSH", true),
            ("python3", true),
            ("python3 /opt/send.py", false),
            ("python3 ./send.py", true),
            ("python3.12", true),
            ("python3 -i /opt/send.py", true),
            ("uvx", true),
            ("uvx send-mail", false),
            ("mail --config=./mail.toml", true),
            ("mail --config=/home/me/work/site/mail.toml", true),
            ("mail --config=/etc/mail.toml", false),
            ("./send", true),
            ("scripts/send", true),
            ("~/work/site/send", true),
            ("/home/me/work/site/../site/send", true),
            ("/home/me/work/site-2/send", false),
            ("mail --to owner/name", false),
            ("~/bin/mail", false),
        ] {
            let mut words = line.split(' ').map(String::from);
            let runs = Runs::Program {
                command: words.next().unwrap(),
                args: words.collect(),
                env: Default::default(),
            };
            assert_eq!(is(&runs), changeable, "{line}");
        }
    }

    #[test]
    fn given_a_server_should_tell_what_agents_can_change() {
        for (line, folder, changeable) in [
            ("npx -y @acme/files", None, false),
            // Nobody gives it arguments.
            ("sh -c true", None, false),
            ("node work/site/server.js", None, true),
            ("node server.js", Some("~/work/site/tools"), true),
            ("node server.js", Some("/opt/files"), false),
            ("node /opt/x.js --config=/home/me/work/site/x", None, true),
        ] {
            let mut words = line.split(' ').map(String::from);
            let runs = Runs::Server {
                command: words.next().unwrap(),
                args: words.collect(),
                env: Default::default(),
                folder: folder.map(String::from),
            };
            assert_eq!(is(&runs), changeable, "{line}");
        }
    }
}
