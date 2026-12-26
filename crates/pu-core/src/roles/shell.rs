//! Which commands a shell line runs, for a role that names the ones it allows
//! (ROLE-12).
//!
//! It is no shell. It reads the plain part of the language that means the same
//! in sh, bash and zsh, and refuses the rest: what it can't read could run
//! anything. Every refusal says what to write instead, because an agent reads
//! it.

use std::iter::Peekable;
use std::str::Chars;

/// One command: its words, with the quotes taken off.
pub type Words = Vec<String>;

/// The commands `line` runs, in order, or why that can't be told.
pub fn commands(line: &str) -> Result<Vec<Words>, String> {
    let mut reader = Reader {
        rest: line.chars().peekable(),
        commands: Vec::new(),
        words: Vec::new(),
        word: None,
    };
    reader.read()?;
    Ok(reader.commands)
}

struct Reader<'a> {
    rest: Peekable<Chars<'a>>,
    commands: Vec<Words>,
    words: Words,
    /// The word being read. An empty one counts once something quoted it.
    word: Option<String>,
}

fn refuse<T>(what: &str, instead: &str) -> Result<T, String> {
    Err(format!(
        "{what} can't be checked against this role: {instead}"
    ))
}

impl Reader<'_> {
    fn read(&mut self) -> Result<(), String> {
        while let Some(c) = self.rest.next() {
            match c {
                ' ' | '\t' => self.end_word(),
                '\n' | ';' => self.end_command()?,
                '|' | '&' => self.operator(c)?,
                '\'' => self.single_quoted()?,
                '"' => self.double_quoted()?,
                '\\' => match self.rest.next() {
                    Some('\n') => {}
                    Some(next) => self.push(next),
                    None => return refuse("a line that ends in a backslash", "leave it out"),
                },
                '$' | '`' => return substitution(),
                '>' | '<' => self.redirection(c)?,
                '*' | '?' | '[' | ']' | '{' | '}' => {
                    return refuse(
                        "an unquoted wildcard or brace",
                        "name the files, or put the text in single quotes",
                    );
                }
                '(' | ')' => return refuse("a subshell", "run the commands one by one"),
                '#' if self.word.is_none() => {
                    return refuse("a comment", "leave it out");
                }
                '~' if self.word.is_none() => {
                    return refuse("`~`", "write the whole path");
                }
                // `=cmd` is a path in zsh.
                '=' if self.word.is_none() => {
                    return refuse("a word that begins with `=`", "put it in single quotes");
                }
                // zsh reads `^` as a wildcard when that is turned on, and `!`
                // begins a history expansion or a negation.
                '!' | '^' if self.word.is_none() => {
                    return refuse(
                        "a word that begins with `!` or `^`",
                        "put it in single quotes",
                    );
                }
                c if c.is_control() => {
                    return refuse("a control character", "leave it out");
                }
                c => self.push(c),
            }
        }
        self.end_command()
    }

    fn push(&mut self, c: char) {
        self.word.get_or_insert_default().push(c);
    }

    fn end_word(&mut self) {
        self.words.extend(self.word.take());
    }

    fn end_command(&mut self) -> Result<(), String> {
        self.end_word();
        let words = std::mem::take(&mut self.words);
        let Some(first) = words.first() else {
            return Ok(());
        };
        if first.contains('=') {
            return refuse("a variable set before a command", "leave it out");
        }
        // They run what follows them, or read it as part of a longer
        // construct.
        const KEYWORDS: &[&str] = &[
            "if",
            "then",
            "else",
            "elif",
            "fi",
            "for",
            "while",
            "until",
            "do",
            "done",
            "case",
            "esac",
            "in",
            "select",
            "function",
            "time",
            "coproc",
            "repeat",
            "foreach",
            "end",
            "nocorrect",
            "noglob",
            "command",
            "builtin",
            "exec",
            "eval",
            "-",
        ];
        if KEYWORDS.contains(&first.as_str()) {
            return refuse(&format!("`{first}`"), "run the commands one by one");
        }
        self.commands.push(words);
        Ok(())
    }

    /// `|`, `||`, `&` and `&&`: another command follows.
    fn operator(&mut self, c: char) -> Result<(), String> {
        if self.rest.next_if_eq(&c).is_none() {
            // `|&`, `&>` and zsh's `&|` and `&!` say more than that.
            let next = self.rest.peek();
            if next.is_some_and(|next| matches!(next, '|' | '&' | '>' | '!')) {
                return refuse("this operator", "run the commands one by one");
            }
        }
        self.end_command()
    }

    fn single_quoted(&mut self) -> Result<(), String> {
        let word = self.word.get_or_insert_default();
        for c in self.rest.by_ref() {
            match c {
                '\'' => return Ok(()),
                c => word.push(c),
            }
        }
        refuse("a quote that is not closed", "close it")
    }

    fn double_quoted(&mut self) -> Result<(), String> {
        self.word.get_or_insert_default();
        while let Some(c) = self.rest.next() {
            match c {
                '"' => return Ok(()),
                '$' | '`' => return substitution(),
                '\\' => match self.rest.next() {
                    Some('\n') => {}
                    Some(c @ ('$' | '`' | '"' | '\\')) => self.push(c),
                    Some(c) => {
                        self.push('\\');
                        self.push(c);
                    }
                    None => break,
                },
                c => self.push(c),
            }
        }
        refuse("a quote that is not closed", "close it")
    }

    /// Only the ones that write no file: `2>&1`, `>/dev/null` and
    /// `2>/dev/null`.
    fn redirection(&mut self, c: char) -> Result<(), String> {
        const INSTEAD: &str = "only `2>&1`, `>/dev/null` and `2>/dev/null` are allowed. Pass text as a quoted argument";
        if c == '<' {
            return refuse("input from a file or a here-document", INSTEAD);
        }
        match self.word.as_deref() {
            // The number of an output, not a word.
            Some("1" | "2") => self.word = None,
            None => {}
            Some(_) => return refuse("this redirection", INSTEAD),
        }
        let ends =
            |c: Option<&char>| c.is_none_or(|c| matches!(c, ' ' | '\t' | '\n' | ';' | '|' | '&'));
        if self.rest.next_if_eq(&'&').is_some() {
            let to = self.rest.next();
            if matches!(to, Some('1' | '2')) && ends(self.rest.peek()) {
                return Ok(());
            }
            return refuse("this redirection", INSTEAD);
        }
        while self.rest.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
        let to_nowhere = "/dev/null"
            .chars()
            .all(|c| self.rest.next_if_eq(&c).is_some());
        match to_nowhere && ends(self.rest.peek()) {
            true => Ok(()),
            false => refuse("writing to a file", INSTEAD),
        }
    }
}

fn substitution<T>() -> Result<T, String> {
    refuse(
        "`$` or a backtick",
        "write the value itself, or put the text in single quotes",
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(line: &str) -> Vec<String> {
        let commands = commands(line).unwrap_or_else(|why| panic!("{line}: {why}"));
        commands.iter().map(|words| words.join("|")).collect()
    }

    #[test]
    fn given_a_plain_line_should_give_each_command_it_runs() {
        for (line, expected) in [
            ("git status", vec!["git|status"]),
            ("  git   status  ", vec!["git|status"]),
            (
                "git diff && git log -3; ls | wc -l",
                vec!["git|diff", "git|log|-3", "ls", "wc|-l"],
            ),
            ("a || b & c\nd\n\ne;", vec!["a", "b", "c", "d", "e"]),
            ("git log 2>&1 | head", vec!["git|log", "head"]),
            ("git log 2>/dev/null >/dev/null; ls", vec!["git|log", "ls"]),
            ("ls > /dev/null", vec!["ls"]),
            ("", vec![]),
        ] {
            assert_eq!(read(line), expected, "{line}");
        }
    }

    #[test]
    fn given_quotes_should_take_them_off_as_a_shell_does() {
        for (line, expected) in [
            (
                r#"gh pr comment 1 --body "It's fine; ship > it""#,
                "gh|pr|comment|1|--body|It's fine; ship > it",
            ),
            (r"echo 'costs $5 `now` *'", "echo|costs $5 `now` *"),
            (r#"echo "a \"b\" \\ \$c \d""#, r#"echo|a "b" \ $c \d"#),
            ("echo a\"b\"'c'd", "echo|abcd"),
            ("echo '' \"\"", "echo||"),
            ("echo two\\ words \\;", "echo|two words|;"),
            ("g'i't st\\atus", "git|status"),
            ("git \\\n status", "git|status"),
            ("echo 'two\nlines'", "echo|two\nlines"),
            ("git diff HEAD~2 a^ b#c x=y", "git|diff|HEAD~2|a^|b#c|x=y"),
        ] {
            assert_eq!(read(line), [expected], "{line}");
        }
    }

    #[test]
    fn given_what_could_run_anything_should_refuse_it() {
        for line in [
            "git diff $(git push)",
            "git diff `git push`",
            "git diff \"$(git push)\"",
            "git diff \"`git push`\"",
            "git diff $X",
            "git diff <(git push)",
            "git diff > .git/hooks/x",
            "git diff >> x",
            "git diff >| x",
            "git diff 2> x",
            "git diff 3>x",
            "git diff >/dev/nullx",
            "git diff >/dev/null/../x",
            "git diff &> x",
            "git diff >& x",
            "git diff |& sh",
            "git diff &| git push",
            "git diff 2>&1x",
            "cat <<EOF\nx\nEOF",
            "cat < x",
            "(git push)",
            "{ git push; }",
            "git diff *",
            "ls a?",
            "ls [ab]",
            "ls {a,b}",
            "A=b git diff",
            "GIT_EXTERNAL_DIFF=x git diff",
            "x=1",
            "if true; then git push; fi",
            "time git push",
            "command git push",
            "exec git push",
            "eval 'git push'",
            "! git push",
            "f() { git push; }",
            "git diff 'x",
            "git diff \"x",
            "git diff \\",
            "git diff # x",
            "=git push",
            "ls ~/x",
            "ls \u{7}",
            "git diff\r",
        ] {
            assert!(commands(line).is_err(), "{line}: {:?}", commands(line));
        }
    }

    /// A shell that disagrees with this about where a word ends would run
    /// something else than what was checked.
    #[cfg(unix)]
    #[test]
    fn given_what_it_reads_should_agree_with_the_shells() {
        let lines = [
            r#"printf '[%s]' a"b"'c'd "x \"y\" \\ \d" 'q $z' two\ words \; '' HEAD~2 a^ b#c x=y"#,
            "printf '[%s]' one \\\n two",
            "printf '[%s]' 'two\nlines' \"three\nfour\" 2>/dev/null",
        ];
        for line in lines {
            let words = commands(line).unwrap().remove(0);
            let expected: String = words[2..].iter().map(|word| format!("[{word}]")).collect();
            for shell in ["sh", "bash", "zsh"] {
                let Ok(output) = std::process::Command::new(shell)
                    .arg("-c")
                    .arg(line)
                    .output()
                else {
                    continue;
                };
                assert_eq!(
                    String::from_utf8_lossy(&output.stdout),
                    expected,
                    "{shell}: {line}"
                );
            }
        }
    }
}
