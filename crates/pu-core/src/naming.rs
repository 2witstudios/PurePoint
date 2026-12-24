//! What an agent is called when nobody chose a name: a placeholder, then its
//! first message's opening words, then its session's title.

use crate::conversation::AGENTS;
use crate::types::{AgentEntry, Manifest, Naming};

/// The longest automatic name, in characters.
const LONGEST: usize = 60;

/// Words that open a message without saying what it is about.
const GREETINGS: &[&str] = &[
    "hey",
    "hi",
    "hello",
    "hiya",
    "yo",
    "howdy",
    "morning",
    "afternoon",
    "evening",
    "good",
    "there",
    "thanks",
    "claude",
    "codex",
];

/// The name of an agent of this type before there is anything to go on.
pub fn placeholder(agent_type: &str) -> String {
    let name = AGENTS
        .iter()
        .find(|agent| agent.id == agent_type)
        .map_or(agent_type, |agent| agent.name);
    let name = name
        .strip_suffix(" Code")
        .or_else(|| name.strip_suffix(" CLI"))
        .unwrap_or(name);
    let mut letters = name.chars();
    let first = letters.next().into_iter().flat_map(char::to_uppercase);
    format!("New {}{}", first.collect::<String>(), letters.as_str())
}

/// "Terminal", "Terminal 2" and so on: the first one no agent here has.
pub fn terminal(manifest: &Manifest) -> String {
    let agents = manifest.all_agents();
    (1..)
        .map(|n| match n {
            1 => "Terminal".to_owned(),
            n => format!("Terminal {n}"),
        })
        .find(|name| agents.iter().all(|agent| agent.name != *name))
        .expect("an endless list")
}

/// The program a terminal's command starts, without its folder or the
/// variables set for it.
pub fn command(command: &str) -> Option<String> {
    let program = command
        .split_whitespace()
        .find(|word| !word.contains('='))?
        .trim_matches(['"', '\'']);
    let name = program.rsplit(['/', '\\']).next().unwrap_or(program);
    (!name.is_empty()).then(|| name.to_owned())
}

pub fn fork(parent: &str) -> String {
    format!("{parent} (fork)")
}

/// A message's opening words, or `None` when they name nothing ("hey").
pub fn opening_words(message: &str) -> Option<String> {
    let message = message.trim();
    // A command's name says how to work, its argument on what. A path is not
    // a command.
    let message = match message.strip_prefix('/') {
        Some(rest) => match rest.split_once(char::is_whitespace) {
            Some((name, argument)) if !name.contains('/') => argument,
            None if !rest.contains('/') => return None,
            _ => message,
        },
        None => message,
    };
    message.lines().find_map(|line| {
        let words: Vec<&str> = line
            .trim_start_matches(|c: char| c.is_whitespace() || "#>*-".contains(c))
            .split_whitespace()
            .skip_while(|word| {
                let word: String = word.chars().filter(|c| c.is_alphanumeric()).collect();
                word.is_empty() || GREETINGS.contains(&word.to_lowercase().as_str())
            })
            .collect();
        shorten(&words.join(" "))
    })
}

/// A session's title as a name: its first line, without quotes or a full stop.
pub fn title(title: &str) -> Option<String> {
    let line = title.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line.trim_matches(|c: char| c.is_whitespace() || "\"'`*“”‘’".contains(c));
    let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
    shorten(line.strip_suffix('.').unwrap_or(&line))
}

/// Whether `title` only repeats how `message` opens: what some agents call a
/// session until it has a title, if they ever give it one.
pub fn repeats(title: &str, message: &str) -> bool {
    /// Nobody cuts a message shorter than this inside a word without a mark.
    const SHORTEST_CUT: usize = 20;
    let plain = |text: &str| {
        let text = text.trim().trim_end_matches(['…', '.']).to_lowercase();
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    };
    let marked = title.trim().ends_with(['…', '.']);
    let title = plain(title);
    plain(message).strip_prefix(&title).is_some_and(|rest| {
        marked || !rest.starts_with(char::is_alphanumeric) || title.chars().count() >= SHORTEST_CUT
    })
}

/// What an agent asked for a title replied, as a name. `None` when it
/// answered or failed instead.
pub fn reply_title(reply: &str) -> Option<String> {
    const LONGEST_REPLY: usize = 100;
    const ANSWERS: &[&str] = &[
        "i ",
        "i'm ",
        "i'll ",
        "i've ",
        "sorry",
        "sure ",
        "sure,",
        "sure!",
        "sure.",
        "certainly",
        "of course",
        "okay",
        "ok,",
        "here is",
        "here's",
        "here are",
        "let me",
        "error:",
        "api error",
        "failed to",
        "you've ",
        "your ",
        "please ",
        "unable to",
        "not logged in",
        "usage limit",
        "rate limit",
        "invalid api key",
        "unauthorized",
    ];
    const REMARKS: &[&str] = &["ok", "okay", "done", "yes", "no", "understood", "untitled"];
    let line = reply.lines().map(str::trim).find(|line| !line.is_empty())?;
    let line = line
        .trim_start_matches(|c: char| c.is_whitespace() || "#*\"'`“”‘’".contains(c))
        .replace('’', "'");
    let line = match line.get(..6) {
        Some(label) if label.eq_ignore_ascii_case("title:") => &line[6..],
        _ => &line,
    };
    let lower = line.trim_start().to_lowercase();
    let bare = lower.trim_end_matches(|c: char| c.is_whitespace() || "*\"'`".contains(c));
    if line.chars().count() > LONGEST_REPLY
        || bare.ends_with([':', '?', '!'])
        || REMARKS.contains(&bare.trim_end_matches('.'))
        || ANSWERS.iter().any(|answer| lower.starts_with(answer))
    {
        return None;
    }
    title(line)
}

/// At most [`LONGEST`] characters, cut between words where there are any.
fn shorten(text: &str) -> Option<String> {
    let cut = match text.char_indices().nth(LONGEST) {
        None => text,
        Some((end, next)) => {
            let head = &text[..end];
            let head = match head.rfind(' ') {
                Some(space) if next != ' ' => &head[..space],
                _ => head,
            };
            head.trim_end_matches(|c: char| c.is_whitespace() || ",;:.-–—(".contains(c))
        }
    };
    cut.chars()
        .any(char::is_alphanumeric)
        .then(|| cut.to_owned())
}

impl AgentEntry {
    /// Name a new agent from a message's opening words. Whether it changed.
    pub fn name_from_message(&mut self, message: &str) -> bool {
        if self.naming != Some(Naming::Pending) {
            return false;
        }
        let Some(name) = opening_words(message) else {
            return false;
        };
        self.name = name;
        self.naming = Some(Naming::Draft);
        true
    }

    /// Give an agent nobody named its session's title, for good. Whether it
    /// changed.
    pub fn name_from_title(&mut self, text: &str) -> bool {
        if self.naming.is_none() {
            return false;
        }
        let Some(name) = title(text) else {
            return false;
        };
        self.name = name;
        self.naming = None;
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_title_that_repeats_the_message_should_say_so() {
        for (title, message, expected) in [
            ("Fix the login", "Fix the login", true),
            (
                "Fix the login page and…",
                "Fix the login\npage and the logout",
                true,
            ),
            ("fix the login...", "Fix the login page", true),
            ("hey", "hey", true),
            ("Login redirect loop", "Fix the login", false),
            ("Fix the login redirect loop", "Fix the login", false),
            // Cut short with nothing to say so, as Kimi does.
            (
                "Fix the login page and the log",
                "Fix the login page and the logout",
                true,
            ),
            ("Go", "Google OAuth login is broken", false),
            ("Go", "Go: the build is broken", true),
        ] {
            assert_eq!(repeats(title, message), expected, "{title:?} {message:?}");
        }
    }

    #[test]
    fn given_an_agent_type_should_say_what_people_call_it() {
        for (agent_type, name) in [
            ("claude", "New Claude"),
            ("codex", "New Codex"),
            ("pi", "New Pi"),
            ("opencode", "New OpenCode"),
            ("gemini", "New Gemini"),
            ("my-agent", "New My-agent"),
        ] {
            assert_eq!(placeholder(agent_type), name);
        }
    }

    #[test]
    fn given_messages_should_take_their_opening_words() {
        for (message, name) in [
            ("Fix the login page", Some("Fix the login page")),
            (
                "hey, fix the login page\nIt loops.",
                Some("fix the login page"),
            ),
            ("Hi!\n\n## The login loops", Some("The login loops")),
            ("/review the login page", Some("the login page")),
            ("/Users/me/app is broken", Some("/Users/me/app is broken")),
            (
                "After I log in with Google OAuth the login page keeps redirecting back to itself",
                Some("After I log in with Google OAuth the login page keeps"),
            ),
            ("hey", None),
            ("Good morning!", None),
            ("/compact", None),
            ("???", None),
            ("  ", None),
        ] {
            assert_eq!(opening_words(message).as_deref(), name, "{message:?}");
        }
    }

    #[test]
    fn given_text_without_spaces_should_cut_it_between_characters() {
        let name = opening_words(&"é".repeat(100)).unwrap();
        assert_eq!(name.chars().count(), 60);
    }

    #[test]
    fn given_titles_should_clean_them() {
        for (text, name) in [
            (
                "\"Login redirect loop.\"\nMore",
                Some("Login redirect loop"),
            ),
            ("\n**Login redirect loop**", Some("Login redirect loop")),
            ("Node.js upgrade", Some("Node.js upgrade")),
            ("", None),
            ("\"...\"", None),
        ] {
            assert_eq!(title(text).as_deref(), name, "{text:?}");
        }
    }

    #[test]
    fn given_an_agents_reply_should_take_a_title_and_drop_an_answer() {
        for (reply, name) in [
            ("Login redirect loop.", Some("Login redirect loop")),
            (
                "\n**Title: Login redirect loop**\nIt loops.",
                Some("Login redirect loop"),
            ),
            (
                "Cannot log in after update",
                Some("Cannot log in after update"),
            ),
            (
                "Error handling in the parser",
                Some("Error handling in the parser"),
            ),
            (
                "Iterator bug in the parser",
                Some("Iterator bug in the parser"),
            ),
            ("登录重定向循环", Some("登录重定向循环")),
            ("", None),
            ("I'll look at the login page first.", None),
            ("I’m sorry, I can't do that", None),
            ("OK.", None),
            ("Sure! Here is a title:", None),
            ("Which login page do you mean?", None),
            ("Error: 401 unauthorized", None),
            ("You've hit your usage limit", None),
            ("Your access token could not be refreshed", None),
            (
                "The login page loops because the session cookie is dropped when the browser follows the redirect back",
                None,
            ),
        ] {
            assert_eq!(reply_title(reply).as_deref(), name, "{reply:?}");
        }
    }

    #[test]
    fn given_a_terminals_command_should_take_its_programs_name() {
        for (line, name) in [
            ("npm run dev", Some("npm")),
            ("/usr/bin/htop", Some("htop")),
            ("PORT=1 ./serve.sh --now", Some("serve.sh")),
            ("  ", None),
        ] {
            assert_eq!(command(line).as_deref(), name, "{line:?}");
        }
    }
}
