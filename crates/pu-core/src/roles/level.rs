//! Choosing a role's level for the apps in its file (HAND-5.7). Nothing else
//! of what the person wrote changes, comments included: each way to write it
//! is tried on the text, and only one that reads back as the same role with
//! another level is taken.

use super::{Computer, Role, Trust};

const KEY: &str = "computer:";
const LEVEL: &str = "level:";

/// `content` with `level` for the apps; `None`: what the computer allows.
pub fn with_level(content: &str, level: Option<Trust>) -> Result<String, String> {
    let before = told(Role::written(content)?);
    let rules = before.computer.clone().map(|it| it.rules);
    let rules = rules.unwrap_or_default();
    let wanted = told(Role {
        computer: Some(Computer { level, rules }),
        ..before.clone()
    });
    if before == wanted {
        return Ok(content.to_owned());
    }
    let fits = |text: &String| Role::written(text).is_ok_and(|role| told(role) == wanted);
    candidates(content, level).into_iter().find(fits).ok_or_else(|| {
        "PurePoint can't change the level in a file written like this: open it and set `level` under `computer`".into()
    })
}

/// A `computer` that says nothing is none.
fn told(mut role: Role) -> Role {
    role.computer = role
        .computer
        .filter(|it| it.level.is_some() || !it.rules.is_empty());
    role
}

fn candidates(content: &str, level: Option<Trust>) -> Vec<String> {
    let end = match content.contains("\r\n") {
        true => "\r\n",
        false => "\n",
    };
    let Some(start) = starts(content, KEY) else {
        let Some(level) = level else {
            return Vec::new();
        };
        let gap = match content.is_empty() || content.ends_with('\n') {
            true => "",
            false => end,
        };
        return vec![format!("{content}{gap}{KEY}{end}  {LEVEL} {level}{end}")];
    };
    let after = start + KEY.len();
    // Up to the next key. A comment between them is looked through too.
    let next = |at: usize| {
        let line = &content[at..];
        !line.starts_with([' ', '\t', '\r', '\n', '#'])
    };
    let mut lines = content[after..].match_indices('\n');
    let stop = lines
        .find(|(at, _)| after + at + 1 == content.len() || next(after + at + 1))
        .map_or(content.len(), |(at, _)| after + at + 1);
    let part = &content[after..stop];
    let put = |from: usize, to: usize, text: &str| {
        format!(
            "{}{text}{}",
            &content[..after + from],
            &content[after + to..]
        )
    };
    let found = part.match_indices(LEVEL).map(|(at, _)| at);
    let found = found.filter(|at| part[..*at].ends_with([' ', '\t', '{', ',']));
    let mut all = Vec::new();
    if let Some(level) = level {
        let level = level.to_string();
        for at in found {
            let from = at + LEVEL.len();
            let from = from + part[from..].len() - part[from..].trim_start_matches(' ').len();
            let to = part[from..].find([' ', '\t', ',', '}', '\r', '\n']);
            let to = to.map_or(part.len(), |to| from + to);
            all.push(put(from, to, &level));
        }
        // It has none.
        if let Some(brace) = part.find('{') {
            for more in ["", ", "] {
                all.push(put(brace + 1, brace + 1, &format!("{LEVEL} {level}{more}")));
            }
        }
        let line = part.find('\n').map(|at| at + 1);
        let (line, gap) = line.map_or((part.len(), end), |line| (line, ""));
        let indent = part[line..].lines().find_map(|line| {
            let text = line.trim_start_matches(' ');
            let says = !text.trim().is_empty() && !text.starts_with('#');
            says.then(|| line.len() - text.len())
        });
        let indent = " ".repeat(indent.filter(|it| *it > 0).unwrap_or(2));
        all.push(put(
            line,
            line,
            &format!("{gap}{indent}{LEVEL} {level}{end}"),
        ));
        return all;
    }
    // With nothing left under it, `computer` goes too.
    if !part.contains('#') {
        all.push(format!("{}{}", &content[..start], &content[stop..]));
    }
    for at in found {
        let line = part[..at].rfind('\n').map_or(0, |it| it + 1);
        let ends = part[at..].find('\n').map_or(part.len(), |it| at + it + 1);
        if part[line..at].trim().is_empty() && line > 0 {
            all.push(put(line, ends, ""));
        }
        let to = part[at..].find([',', '}']).map(|it| at + it);
        let Some(to) = to else { continue };
        let more = &part[to..];
        let next = more.strip_prefix(',').map(str::trim_start);
        // The last of several goes with the comma before it.
        if let (None, Some(comma)) = (next, part[..at].rfind(',')) {
            all.push(put(comma, to, ""));
        }
        all.push(put(at, part.len() - next.unwrap_or(more).len(), ""));
    }
    all
}

/// Where the line begins that starts with `key`.
fn starts(content: &str, key: &str) -> Option<usize> {
    let lines = content.match_indices('\n').map(|(at, _)| at + 1);
    std::iter::once(0)
        .chain(lines)
        .find(|at| content[*at..].starts_with(key))
}

#[cfg(test)]
mod tests {
    use super::*;

    const ROLE: &str = "# Mine\npermissions: [read] # only that\n";

    #[test]
    fn given_a_role_should_change_its_level_and_nothing_else() {
        let (ask, off) = (Some(Trust::Ask), Some(Trust::Off));
        for (before, level, after) in [
            ("", None, ""),
            ("", off, "computer:\n  level: off\n"),
            (
                "computer:\n  level: ask\n",
                ask,
                "computer:\n  level: ask\n",
            ),
            ("computer:\n  level: ask\n", None, ""),
            (
                "computer:\n    level: full  # why\n    rules: [{what: pay, answer: never}]\ntools: []\n",
                ask,
                "computer:\n    level: ask  # why\n    rules: [{what: pay, answer: never}]\ntools: []\n",
            ),
            // The rules stay at off, and without a level.
            (
                "computer:\n  # mine\n  rules:\n  - {what: pay, answer: never}\n  level: full\ntools: []",
                off,
                "computer:\n  # mine\n  rules:\n  - {what: pay, answer: never}\n  level: off\ntools: []",
            ),
            (
                "computer:\n  level: full\n  rules:\n    - {what: pay, answer: never}\n\ntools: []\n",
                None,
                "computer:\n  rules:\n    - {what: pay, answer: never}\n\ntools: []\n",
            ),
            (
                "computer:\n   rules:\n    - {what: pay, answer: never}\n",
                ask,
                "computer:\n   level: ask\n   rules:\n    - {what: pay, answer: never}\n",
            ),
            (
                "computer: {level: full, rules: [{what: pay, answer: never}]}\n",
                None,
                "computer: {rules: [{what: pay, answer: never}]}\n",
            ),
            (
                "computer: {rules: [{what: pay, answer: never}], level: full}",
                None,
                "computer: {rules: [{what: pay, answer: never}]}",
            ),
            (
                "computer: {rules: [{what: pay, answer: never}]} # x\n",
                off,
                "computer: {level: off, rules: [{what: pay, answer: never}]} # x\n",
            ),
            ("computer: {}\n", ask, "computer: {level: ask}\n"),
            (
                "computer: {level: \"ask\"}\n# end\n",
                off,
                "computer: {level: off}\n# end\n",
            ),
            // A rule that doesn't count stays in the file, also as the only one.
            (
                "computer:\n  level: full\n  rules:\n    - {what: upload, answer: allow}\n",
                None,
                "computer:\n  rules:\n    - {what: upload, answer: allow}\n",
            ),
            (
                "computer: {level: full, rules: [{what: upload, answer: allow}]}\n",
                None,
                "computer: {rules: [{what: upload, answer: allow}]}\n",
            ),
            // A button that is called that is not the level.
            (
                "computer:\n  rules: [{what: see, control: 'x level: full', site: a.com, answer: never}]\n  level: full\n",
                ask,
                "computer:\n  rules: [{what: see, control: 'x level: full', site: a.com, answer: never}]\n  level: ask\n",
            ),
        ] {
            let (before, after) = (format!("{ROLE}{before}"), format!("{ROLE}{after}"));
            assert_eq!(with_level(&before, level), Ok(after), "{before}");
        }
        let windows = with_level("permissions: []\r\ncomputer:\r\n  level: full\r\n", off);
        let off_there = "permissions: []\r\ncomputer:\r\n  level: off\r\n";
        assert_eq!(windows.as_deref(), Ok(off_there));
    }

    #[test]
    fn given_a_file_it_cant_change_should_say_so() {
        for content in ["{permissions: [], tools: []}\n", "permissions: []\n...\n"] {
            let error = with_level(content, Some(Trust::Off)).unwrap_err();
            assert!(error.contains("open it"), "{content}: {error}");
        }
        assert!(with_level("no role", None).is_err());
    }
}
