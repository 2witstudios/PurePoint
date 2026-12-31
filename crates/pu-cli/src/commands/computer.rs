//! `pu computer`: how much agents may do with the apps on this computer, and
//! what the person said of single steps, apps and websites.

use std::path::Path;

use chrono::{DateTime, Utc};
use clap::{Args, Subcommand, ValueEnum};
use pu_core::protocol::{NeverAskSince, RULE_GONE, Request, Response};
use pu_core::roles::{About, Answer, ComputerTool, EVERY, Rule, ShownRule, Step, Trust};

use crate::error::CliError;
use crate::{client, daemon_ctrl, output};

#[derive(Debug, Clone, Subcommand)]
pub enum Computer {
    /// They don't have the tools
    Off,
    /// They ask you before they use an app or website for the first time, and
    /// before they send, delete, pay, publish or install anything
    Ask,
    /// Nothing asks you, except where your rules say otherwise
    Full,
    /// Whether anything here may ask you. `on`: agents send, pay, publish and
    /// submit without asking you, with every tool. A “never” still holds
    NeverAsk { on: Switch },
    /// Make a rule for every agent: for a step, an app, a website, or a step
    /// there
    Rule(NewRule),
    /// Take a rule back, also an “Always” or a “Never” that you answered
    Remove {
        /// Its ID, as `pu computer` shows it
        id: String,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, ValueEnum)]
pub enum Switch {
    On,
    Off,
}

#[derive(Debug, Clone, Copy, ValueEnum)]
pub enum Says {
    Allow,
    Ask,
    Never,
}

#[derive(Debug, Clone, Args)]
pub struct NewRule {
    /// What it says
    answer: Says,
    /// What a step does: see, change, send, delete, pay, publish, install,
    /// share, upload, sign_in, front, keep (save or create something on a web
    /// page), or unclear. Without it, the rule is about using the app or the
    /// website at all
    #[arg(value_parser = step)]
    what: Option<Step>,
    /// An app, by its name or its ID. `*`: every app without a rule
    #[arg(long, conflicts_with = "site")]
    app: Option<String>,
    /// A website, such as `github.com` or `*.github.com`. `*`: every website
    /// without a rule
    #[arg(long)]
    site: Option<String>,
    /// One button there, by the name the app shows, whatever it does. Not with
    /// `allow`
    #[arg(long)]
    button: Option<String>,
    /// When it ends, such as 2026-12-31T18:00:00Z
    #[arg(long)]
    until: Option<DateTime<Utc>>,
    /// How often it counts
    #[arg(long)]
    times: Option<u32>,
}

fn step(name: &str) -> Result<Step, String> {
    let mut all = Step::ALL.into_iter();
    all.find(|step| step.name() == name).ok_or_else(|| {
        let names = Step::ALL.map(Step::name).join(", ");
        format!("a step is one of {names}")
    })
}

impl NewRule {
    fn rule(self) -> Result<Rule, CliError> {
        let (app, app_name) = match self.app {
            Some(app) if app != EVERY => {
                let (id, name) = apps::find(&app).map_err(CliError::Other)?;
                (Some(id), name)
            }
            app => (app, None),
        };
        let rule = Rule {
            answer: match self.answer {
                Says::Allow => Answer::Allow,
                Says::Ask => Answer::Ask,
                Says::Never => Answer::Never,
            },
            about: About {
                what: self.what,
                app,
                app_name,
                site: self.site,
                control: self.button,
                exactly: None,
            },
            until: self.until,
            times: self.times,
        };
        rule.check_written().map_err(CliError::Other)?;
        Ok(rule)
    }
}

pub async fn run(socket: &Path, asked: Option<Computer>, json: bool) -> Result<(), CliError> {
    let set = |trust| Request::ComputerTrustSet { trust };
    let request = match asked {
        None => Request::ComputerTrust,
        Some(Computer::Off) => set(Trust::Off),
        Some(Computer::Ask) => set(Trust::Ask),
        Some(Computer::Full) => set(Trust::Full),
        Some(Computer::NeverAsk { on }) => Request::NeverAskSet {
            on: on == Switch::On,
        },
        Some(Computer::Rule(rule)) => Request::ComputerRuleAdd { rule: rule.rule()? },
        Some(Computer::Remove { id }) => Request::ComputerRuleRemove { id },
    };
    daemon_ctrl::ensure_daemon(socket).await?;
    let mut answer = client::send_request(socket, &request).await?;
    // What they wanted is so already.
    if let Response::Error { code, message, .. } = &answer
        && code == RULE_GONE
    {
        eprintln!("{message}");
        answer = client::send_request(socket, &Request::ComputerTrust).await?;
    }
    let answer = output::check_response(answer, json)?;
    output::print_response(&answer, json)
}

pub fn print(response: &Response) {
    let Response::ComputerTrust {
        trust,
        rules,
        tools,
        never_ask,
        never_ask_since,
        ..
    } = response
    else {
        return;
    };
    let means = match trust {
        Trust::Off => {
            "agents don't have the tools that use the apps on this computer.\n`pu computer ask` switches them on"
        }
        Trust::Ask => {
            "agents ask you before they use an app or website for the first time, and before they send, delete, pay, publish or install anything"
        }
        Trust::Full => {
            "agents use your apps for anything, without asking you, except where your rules say otherwise"
        }
    };
    println!("{trust}: {means}.\nA role can say less (`computer:`), never more.");
    if *never_ask {
        let since = never_ask_since.as_ref().map(since).unwrap_or_default();
        println!(
            "\nNever ask me is on{since}: agents send, pay, publish and submit without asking you, with every tool. They also let in machines, phones and admins, and approve roles; `pu mesh status` shows whom they let in, and that stays when you turn this off. Where that or a rule says “ask”, the answer is yes. What a role may not do stays so. A rule that says “never” counts only where the tool says what its question is about, and today's thirdhand doesn't. `pu audit` has the questions.\n`pu computer never-ask off` has them ask you again."
        );
    }
    if *trust != Trust::Off {
        for tool in tools.iter().filter(|tool| tool.held != Some(true)) {
            println!("{}", unheld(tool));
        }
    }
    if rules.is_empty() {
        return;
    }
    println!("\nRules:");
    for rule in rules {
        println!("{}", line(rule));
    }
    println!("`pu computer remove <ID>` takes one back.");
}

/// ` since 2026-12-27 18:04, turned on from “Phone” (d-1a2b3c)`.
fn since(
    NeverAskSince {
        at,
        device,
        device_id,
    }: &NeverAskSince,
) -> String {
    let at = DateTime::from_timestamp(*at, 0).unwrap_or_default();
    let at = at.with_timezone(&chrono::Local).format("%Y-%m-%d %H:%M");
    let from = match device {
        Some(device) => {
            let id = device_id.as_deref().map(|id| format!(" ({id})"));
            let name = pu_core::mesh::store::printable(device);
            format!("“{name}”{}", id.unwrap_or_default())
        }
        None => "this machine".into(),
    };
    format!(" since {at}, turned on from {from}")
}

fn unheld(ComputerTool { name, held }: &ComputerTool) -> String {
    match held {
        None => format!(
            "\nPurePoint doesn't know yet whether `{name}` can be held to that: `pu tool try {name}` asks it."
        ),
        _ => format!(
            "\nBut `{name}` can't be held to a level or a rule yet. Agents use your apps with it, and what it asks you is up to `{name}`."
        ),
    }
}

/// `cr-7k2m9x1a  never (every agent): use bank.example`. The words of an app or
/// a page are the last in it, so none of them can pass for ours.
fn line(ShownRule { kept, about, whose }: &ShownRule) -> String {
    let rule = &kept.rule;
    let says = match rule.answer {
        Answer::Allow => "allow",
        Answer::Ask => "ask",
        Answer::Never => "never",
    };
    let until = rule.until.map(|until| {
        let until = until.with_timezone(&chrono::Local);
        format!(", until {}", until.format("%Y-%m-%d %H:%M"))
    });
    let times = rule.times.map(|times| match times {
        1 => ", once more".to_owned(),
        times => format!(", {times} times more"),
    });
    format!(
        "{}  {says} ({whose}{}{}): {about}",
        kept.id,
        until.unwrap_or_default(),
        times.unwrap_or_default(),
    )
}

/// The apps on this computer, by what people call them.
#[cfg(target_os = "macos")]
mod apps {
    use std::path::{Path, PathBuf};
    use std::process::Command;

    /// The ID of the app that `named` is or has, and what it is called.
    pub fn find(named: &str) -> Result<(String, Option<String>), String> {
        let mut found: Vec<(String, PathBuf)> = Vec::new();
        for app in installed() {
            if called(&app).is_some_and(|name| name.to_lowercase() == named.to_lowercase())
                && let Some(id) = id(&app)
                && !found.iter().any(|(other, _)| *other == id)
            {
                found.push((id, app));
            }
        }
        match found.as_slice() {
            [(id, app)] => return Ok((id.clone(), called(app))),
            [] => {}
            several => {
                let several = several
                    .iter()
                    .map(|(id, app)| format!("{id} ({})", app.display()));
                let several: Vec<_> = several.collect();
                return Err(format!(
                    "several apps are called {named}: name one by its ID. {}",
                    several.join(", ")
                ));
            }
        }
        // A bundle ID has a dot, and nothing that Spotlight would read.
        let plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_');
        if !named.contains('.') || !named.chars().all(plain) {
            return Err(format!("there is no app called {named} here"));
        }
        let app = with_id(named);
        if app.is_none() {
            eprintln!("No app here has the ID {named}: the rule waits for one.");
        }
        Ok((named.to_owned(), app.as_deref().and_then(called)))
    }

    fn installed() -> Vec<PathBuf> {
        let home = std::env::var_os("HOME").map(|home| Path::new(&home).join("Applications"));
        let shared = [
            "/Applications",
            "/System/Applications",
            "/System/Library/CoreServices",
        ];
        let mut apps = Vec::new();
        for folder in shared.into_iter().map(PathBuf::from).chain(home) {
            for path in inside(&folder) {
                // Such as Utilities, or a suite's.
                match is_app(&path) {
                    true => apps.push(path),
                    false => apps.extend(inside(&path).into_iter().filter(|it| is_app(it))),
                }
            }
        }
        apps
    }

    fn inside(folder: &Path) -> Vec<PathBuf> {
        let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
        entries.map(|entry| entry.path()).collect()
    }

    fn is_app(path: &Path) -> bool {
        path.extension().is_some_and(|it| it == "app")
    }

    fn called(app: &Path) -> Option<String> {
        Some(app.file_stem()?.to_str()?.to_owned())
    }

    fn id(app: &Path) -> Option<String> {
        let mut plutil = Command::new("/usr/bin/plutil");
        plutil.args(["-extract", "CFBundleIdentifier", "raw", "-o", "-"]);
        said(plutil.arg(app.join("Contents/Info.plist")))
    }

    fn with_id(wanted: &str) -> Option<PathBuf> {
        let query = format!("kMDItemCFBundleIdentifier == '{wanted}'");
        let apps = said(Command::new("/usr/bin/mdfind").arg(query))?;
        let mut apps = apps.lines().map(PathBuf::from);
        apps.find(|app| is_app(app) && id(app).as_deref() == Some(wanted))
    }

    fn said(command: &mut Command) -> Option<String> {
        let output = command.output().ok().filter(|it| it.status.success())?;
        let said = String::from_utf8(output.stdout).ok()?;
        let said = said.trim();
        (!said.is_empty()).then(|| said.to_owned())
    }

    #[cfg(test)]
    mod tests {
        use super::*;

        #[test]
        fn given_an_app_of_the_system_should_find_its_id_by_name_and_its_name_by_id() {
            let notes = ("com.apple.Notes".to_owned(), Some("Notes".to_owned()));
            assert_eq!(find("notes"), Ok(notes));
            let (id, _) = find("com.example.not-there").unwrap();
            assert_eq!(id, "com.example.not-there");
            assert!(find("Not An App Of Anyone").is_err());
        }
    }
}

#[cfg(not(target_os = "macos"))]
mod apps {
    /// `named` is the app's ID already: here a name says nothing of it.
    pub fn find(named: &str) -> Result<(String, Option<String>), String> {
        Ok((named.to_owned(), None))
    }
}

#[cfg(test)]
mod tests {
    use clap::Parser;
    use pu_core::roles::{KeptRule, SaidOf, Who};

    use super::*;

    #[derive(Debug, Parser)]
    struct Typed {
        #[command(subcommand)]
        computer: Option<Computer>,
    }

    fn rule(words: &str) -> Result<Rule, String> {
        let words = ["pu", "rule"].into_iter().chain(words.split_whitespace());
        let typed = Typed::try_parse_from(words).map_err(|error| error.to_string())?;
        let Some(Computer::Rule(rule)) = typed.computer else {
            panic!("no rule")
        };
        rule.rule().map_err(|error| error.to_string())
    }

    #[test]
    fn given_a_rule_that_is_typed_should_read_it_and_show_it_back() {
        for (words, shown) in [
            (
                "never --site bank.example",
                "never (every agent): use bank.example",
            ),
            (
                "ask publish --site *.github.com",
                "ask (every agent): publish on every website under github.com",
            ),
            (
                "allow pay --times 1",
                "allow (every agent, once more): pay anywhere",
            ),
            (
                "allow send --site x.com --times 3",
                "allow (every agent, 3 times more): send on x.com",
            ),
            (
                "ask --site x.com --button Send",
                "ask (every agent): use the button “Send” on x.com",
            ),
            (
                "never send --site x.com --button Send",
                "never (every agent): send on x.com with the button “Send”",
            ),
            (
                "never --app *",
                "never (every agent): use any app without a rule of its own",
            ),
        ] {
            let kept = KeptRule {
                id: "cr-1".into(),
                rule: rule(words).unwrap(),
                said_of: None,
            };
            assert_eq!(line(&kept.into()), format!("cr-1  {shown}"));
        }
        for wrong in [
            "never",
            "never fly",
            "off --site x.com",
            "never --site https://x.com",
            "never --site x.com --app *",
            "never pay --times 2",
            "allow --site x.com --button Send",
            "allow send --site x.com --button Send",
        ] {
            assert!(rule(wrong).is_err(), "{wrong}");
        }
        let until = rule("allow pay --until 2026-12-31T18:00:00Z")
            .unwrap()
            .until;
        assert_eq!(until.unwrap().to_rfc3339(), "2026-12-31T18:00:00+00:00");
    }

    #[test]
    fn given_what_was_answered_on_a_card_should_say_for_whom() {
        let about = About {
            what: Some(Step::Publish),
            site: Some("github.com".into()),
            ..About::default()
        };
        let kept = |answer| KeptRule {
            id: "cr-1".into(),
            rule: Rule::new(answer, about.clone()),
            said_of: Some(SaidOf {
                who: Who::role_here("reviewer"),
                above: Vec::new(),
            }),
        };
        assert_eq!(
            line(&kept(Answer::Allow).into()),
            "cr-1  allow (an agent in the role “reviewer” that you started yourself): publish on github.com"
        );
        assert_eq!(
            line(&kept(Answer::Never).into()),
            "cr-1  never (an agent in the role “reviewer”, and each it starts): publish on github.com"
        );
    }
}
