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
/// So do these, unless the entry says what.
const RUNNERS: [&str; 11] = [
    "python",
    "python3",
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
            let mut words = std::iter::once(command).chain(args);
            is_theirs(&folder) || words.any(|word| is_theirs(&folder.join(named(word))))
        }
        // It runs in the agent's folder, with the agent's arguments.
        Runs::Program { command, args, .. } => {
            let file = command.rsplit(['/', '\\']).next().unwrap_or_default();
            let file = file.to_ascii_lowercase();
            let file = file.strip_suffix(".exe").unwrap_or(&file);
            let of_folder = |word: &str| {
                let word = word.replace('\\', "/");
                word.starts_with("./") || word.starts_with("../")
            };
            let is_path = command.contains('/') || cfg!(windows) && command.contains('\\');
            SHELLS.contains(&file)
                || args.is_empty() && RUNNERS.contains(&file)
                || is_path && !named(command).has_root()
                || args.iter().any(|word| of_folder(word))
                || std::iter::once(command)
                    .chain(args)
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
