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
/// So do these, unless the entry says what. Without the version in the name,
/// with those of their options that the next word belongs to, and those that
/// are followed by what to run.
const RUNNERS: [(&str, &[&str], &[&str]); 12] = [
    ("python", &["-W", "-X", "--check-hash-based-pycs"], &["-c"]),
    ("uvx", &["--from", "--with", "-p", "--python"], &[]),
    ("bunx", &["-p", "--package"], &[]),
    (
        "node",
        &[
            "-r",
            "--require",
            "--import",
            "--loader",
            "-C",
            "--conditions",
            "--env-file",
        ],
        &["-e", "--eval", "-p", "--print"],
    ),
    ("deno", &["-c", "--config", "--import-map"], &[]),
    (
        "bun",
        &["-r", "--preload", "-c", "--config", "--cwd"],
        &["-e", "--eval", "-p", "--print"],
    ),
    ("ruby", &["-r", "-I", "-C", "-E"], &["-e"]),
    ("perl", &["-I"], &["-e", "-E"]),
    ("php", &["-d", "-c"], &["-r"]),
    ("osascript", &["-l", "-s"], &["-e"]),
    ("env", &["-u", "--unset", "-C", "--chdir"], &[]),
    ("npx", &["-p", "--package"], &["-c", "--call"]),
];

/// Whether a caller chooses what the runner `file` runs with `args`, or can
/// change it: it begins in the folder they work in.
fn runs_theirs(file: &str, args: &[String]) -> bool {
    let runner = file.trim_end_matches(|c: char| c.is_ascii_digit() || c == '.');
    let Some((_, with_value, code)) = RUNNERS.iter().find(|(name, ..)| *name == runner) else {
        return false;
    };
    // With `-i` they read on from what they are given.
    if args.iter().any(|word| word == "-i") {
        return true;
    }
    let mut words = args.iter().enumerate();
    while let Some((at, word)) = words.next() {
        if with_value.contains(&word.as_str()) {
            words.next();
        } else if runner == "python" && word == "-m" {
            // It looks for a module there first.
            return true;
        } else if code.contains(&word.as_str()) {
            return at + 1 == args.len();
        } else if word.starts_with('-')
            || runner == "env" && word.contains('=')
            || matches!(runner, "deno" | "bun") && word == "run"
        {
            continue;
        } else if runner == "env" {
            let file = name_of(word);
            return SHELLS.contains(&&*file) || runs_theirs(&file, &args[at + 1..]);
        } else {
            let is_address = word.split_once(':').is_some_and(|(kind, _)| kind.len() > 1);
            let is_whole = word.starts_with('~') || Path::new(word).has_root() || is_address;
            // `npx` and `bunx` look in that folder's packages first.
            return runner != "uvx" && !is_whole;
        }
    }
    true
}

/// What the program `command` is called, wherever it is.
fn name_of(command: &str) -> String {
    let file = command.rsplit(['/', '\\']).next().unwrap_or_default();
    let file = file.to_ascii_lowercase();
    file.strip_suffix(".exe").unwrap_or(&file).to_owned()
}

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
            let file = name_of(command);
            // `--config=./x` names one too.
            let values = args.iter().filter_map(|word| Some(word.split_once('=')?.1));
            let words = || args.iter().map(String::as_str).chain(values.clone());
            let of_folder = |word: &str| {
                let word = word.replace('\\', "/");
                word.starts_with("./") || word.starts_with("../")
            };
            let is_path = command.contains('/') || cfg!(windows) && command.contains('\\');
            SHELLS.contains(&&*file)
                || runs_theirs(&file, args)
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
        let of_root = |part: &Component| matches!(part, Component::Prefix(_) | Component::RootDir);
        let root = path.components().take_while(of_root).count();
        for part in path.components() {
            match part {
                Component::CurDir => {}
                // Above the root is the root.
                Component::ParentDir if parts.len() > root => {
                    parts.pop();
                }
                Component::ParentDir => {}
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
            ("python3 send.py", true),
            ("python3 -u /opt/send.py --to x", false),
            ("python3 -W ignore", true),
            ("python3 -W ignore /opt/send.py", false),
            ("python3 -m mailer", true),
            ("python3 -c print(1)", false),
            ("python3 -c", true),
            ("node -r /opt/x.js", true),
            ("node --no-warnings /opt/x.js", false),
            ("deno run", true),
            ("deno run https://example.com/x.ts", false),
            ("env A=1", true),
            ("env A=1 python3 /opt/send.py", false),
            ("env -u A sh", true),
            ("env mail", false),
            ("npx -y send-mail", true),
            ("python3 -E send.py", true),
            ("perl -p send.pl", true),
            ("perl -e 1", false),
            ("ruby -c send.rb", true),
            ("php -r 1;", false),
            ("npx -p send-mail", true),
            ("uvx", true),
            ("uvx send-mail", false),
            ("mail --config=./mail.toml", true),
            ("mail --config=/home/me/work/site/mail.toml", true),
            ("mail --config=/etc/mail.toml", false),
            ("./send", true),
            ("scripts/send", true),
            ("~/work/site/send", true),
            ("/home/me/work/site/../site/send", true),
            ("/../home/me/work/site/send", true),
            ("/home/../../home/me/work/site/send", true),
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
