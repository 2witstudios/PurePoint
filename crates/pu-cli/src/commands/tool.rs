//! `pu tool`: the tools of the person's own that every agent gets.

use std::collections::BTreeSet;
use std::io::{IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};

use clap::{Args, Subcommand};
use owo_colors::OwoColorize as _;
use pu_core::protocol::own_tools::{RUN, SEPARATOR};
use pu_core::protocol::{
    FetchedFrom, FoundTool, OwnToolInfo, OwnToolState, Request, Response, Runs, Secret, Secrets,
};
use pu_tools::machines::Machine;
use pu_tools::ops::own::{self, Is, Setup};
use pu_tools::ops::role::plain as written_out;
use pu_tools::own::OwnTools;
use pu_tools::tools::{Call, CallToolResponse, Caller, ContentBlock, Progress, Source as _};
use serde_json::json;

use crate::address;
use crate::client;
use crate::commands::machines::print_unanswered;
use crate::daemon_ctrl;
use crate::error::CliError;

#[derive(Debug, Subcommand)]
pub enum Action {
    /// List them, on every machine
    List {
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Show one, with its guide and what it offers
    Show {
        name: String,
        /// Output as JSON
        #[arg(long)]
        json: bool,
    },
    /// Add an MCP server or a program for every agent
    ///
    /// A server that is started here:  pu tool add files -- npx -y @acme/files
    /// One on the web:                 pu tool add linear --url https://mcp.linear.app/mcp
    /// Any program:                    pu tool add ffmpeg --program -- ffmpeg
    #[command(verbatim_doc_comment)]
    Add {
        /// What agents see before each of its tools
        name: String,
        #[command(flatten)]
        setup: Options,
    },
    /// Change one: what you don't give stays as it is
    ///
    /// A saved secret was given for what the tool runs. In PurePoint's own
    /// terminals, and in any terminal on a Mac, changing that takes every value
    /// again: name each with `--env` or `--header`. The app keeps them.
    Change {
        name: String,
        /// A new name
        #[arg(long)]
        rename: Option<String>,
        #[command(flatten)]
        setup: Options,
    },
    /// Have a secret fetched by a command each time the tool starts, so that
    /// PurePoint keeps no value of it
    ///
    /// From a password manager:           pu tool fetch mail API_KEY -- pass show mail/key
    /// From a file only you can read:     pu tool fetch mail API_KEY -- cat ~/.mail-key
    ///
    /// It has to print the value as one line, within 30 seconds, and not ask
    /// anything in the terminal. No shell reads it, but `~/` at the start of an
    /// argument is your home folder. Only on the machine that runs the tool, and on
    /// a Mac only in the app. It keeps the value out of PurePoint's files. An
    /// agent that may run commands there can run this one too, and agents can read
    /// the command: don't write a key in it. Shows what the tool runs and asks
    /// first.
    #[command(verbatim_doc_comment)]
    Fetch {
        name: String,
        /// The variable or header it is for, such as API_KEY
        secret: String,
        /// No longer: it needs a value again
        #[arg(long, conflicts_with = "command", required_unless_present = "command")]
        stop: bool,
        /// Don't ask first
        #[arg(long)]
        yes: bool,
        /// The command, after `--`. No shell reads it
        #[arg(last = true)]
        command: Vec<String>,
    },
    /// Turn one on again
    On { name: String },
    /// Turn one off, and keep it
    Off { name: String },
    /// Forget one, with its secrets and sign-in
    #[command(alias = "rm")]
    Remove { name: String },
    /// Start one again and see whether it works
    Try { name: String },
    /// Bring in servers that Claude Code, Codex or OpenCode have on this
    /// machine, with their secrets. Without names, lists them
    Import {
        names: Vec<String>,
        /// Output the list as JSON
        #[arg(long)]
        json: bool,
    },
    /// Sign in to a server on the web, in your browser
    SignIn {
        name: String,
        /// Only print the address to open
        #[arg(long)]
        no_browser: bool,
    },
    /// Forget the sign-in to a server
    SignOut { name: String },
    /// Call one of its tools yourself
    ///
    /// pu tool call linear__search '{"query": "bug"}'
    /// pu tool call ffmpeg -- -version
    #[command(verbatim_doc_comment)]
    Call {
        /// <name>__<tool>, or the name of a program
        tool: String,
        /// Its arguments, as a JSON object
        #[arg(conflicts_with = "args")]
        arguments: Option<String>,
        /// Output the whole result as JSON
        #[arg(long)]
        json: bool,
        /// For a program: its arguments
        #[arg(last = true)]
        args: Vec<String>,
    },
}

/// What a tool is.
#[derive(Debug, Args)]
pub struct Options {
    /// Address of an MCP server on the web
    #[arg(long, conflicts_with_all = ["program", "command"])]
    url: Option<String>,
    /// The command is a program, not an MCP server: agents get one tool that
    /// runs it
    #[arg(long, requires = "command")]
    program: bool,
    /// Environment variable it needs, such as API_KEY. Its value is taken
    /// from yours, or asked for
    #[arg(long, value_name = "NAME")]
    env: Vec<String>,
    /// Header a server on the web needs, such as Authorization. Its value is
    /// asked for
    #[arg(long, value_name = "NAME", conflicts_with = "env")]
    header: Vec<String>,
    /// File that tells agents how to use it well (Markdown)
    #[arg(long, value_name = "FILE")]
    guide: Option<PathBuf>,
    /// Seconds one call may take (300 unless you say)
    #[arg(long, value_name = "SECONDS")]
    time_limit: Option<u32>,
    /// Start one for each chat, for a server that remembers what a chat did
    #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
    per_chat: Option<bool>,
    /// It works with its machine's own apps or devices, so the same one on
    /// another machine is another tool
    #[arg(long, value_name = "BOOL", num_args = 0..=1, default_missing_value = "true")]
    bound: Option<bool>,
    /// The command that starts it, after `--`. ${NAME} in it stands for a
    /// secret, which is asked for
    #[arg(last = true)]
    command: Vec<String>,
}

impl Options {
    fn setup(self, rename: Option<String>) -> Result<Setup, CliError> {
        let guide = match self.guide {
            Some(file) => Some(std::fs::read_to_string(&file).map_err(|error| {
                CliError::Other(format!("{} can't be read: {error}", file.display()))
            })?),
            None => None,
        };
        let mut words = self.command.into_iter();
        let command = words.next();
        let secrets: BTreeSet<_> = self.env.into_iter().chain(self.header).collect();
        let is = match (&self.url, &command) {
            (Some(_), _) => Some(Is::Web),
            (_, Some(_)) if self.program => Some(Is::Program),
            (_, Some(_)) => Some(Is::Server),
            _ => None,
        };
        Ok(Setup {
            is,
            args: command.is_some().then(|| words.collect()),
            command,
            url: self.url,
            secrets: (!secrets.is_empty()).then_some(secrets),
            guide,
            time_limit: self.time_limit,
            per_chat: self.per_chat,
            bound: self.bound,
            new_name: rename,
        })
    }
}

pub async fn run(socket: &Path, action: Action) -> Result<(), CliError> {
    daemon_ctrl::ensure_daemon(socket).await?;
    let reach = address::reach(socket);
    let find = async |name: &str| own::find(socket, &reach, name).await;
    match action {
        Action::List { json } => list(socket, json).await,
        Action::Show { name, json } => {
            let (machine, info) = find(&name).await?;
            if json {
                return print_json(&entry(&machine, &info));
            }
            show(&machine, &info);
            Ok(())
        }
        Action::Add { name, setup } => {
            let tool = setup.setup(None)?.create(name)?;
            // Before any secret is asked for.
            tool.check().map_err(CliError::Other)?;
            let secrets = secrets(&tool.uses())?;
            let note = |note: &str| eprintln!("{note}");
            let (machine, info) = own::add(socket, &reach, tool, secrets, &note).await?;
            println!("Added {}.", at(&machine, &info));
            settled(&machine, info).await
        }
        Action::Change {
            name,
            rename,
            setup,
        } => {
            let setup = setup.setup(rename)?;
            if setup.is_empty() {
                return Err(CliError::Other("say what to change".into()));
            }
            let (machine, info) = find(&name).await?;
            // Those it names again get another value.
            let again = setup.secrets.clone().unwrap_or_default();
            let had = info.tool.uses();
            let tool = setup.change(info.tool.clone())?;
            tool.check().map_err(CliError::Other)?;
            let new = tool.uses().into_iter();
            let wanted = new.filter(|name| again.contains(name) || !had.contains(name));
            let request = Request::OwnToolSave {
                secrets: secrets(&wanted.collect())?,
                tool,
                change: Some(info.tool.name),
            };
            let info = own::info(machine.daemon.ask(&request).await?)?;
            println!("Changed {}.", at(&machine, &info));
            settled(&machine, info).await
        }
        Action::Fetch {
            name,
            secret,
            stop,
            yes,
            command,
        } => {
            let (machine, info) = find(&name).await?;
            if !machine.local {
                return Err(CliError::Other(format!(
                    "`{}` runs on {}: say it there",
                    info.tool.name, machine.name
                )));
            }
            // An agent may have changed it since the person looked.
            let what = format!(
                "{} runs: {}",
                written_out(&info.tool.name),
                runs(&info.tool.runs)
            );
            if !stop && !yes {
                eprintln!("{what}");
                let question = format!(
                    "Give it what the command prints as {}?",
                    written_out(&secret)
                );
                match crate::tty::confirm(&question)? {
                    Some(true) => {}
                    Some(false) => return Err(CliError::Other("nothing was changed".into())),
                    None => {
                        return Err(CliError::Other(
                            "nothing was changed: say yes in a terminal, or add --yes if that is what it should run"
                                .into(),
                        ));
                    }
                }
            }
            let request = Request::OwnToolFetch {
                name: info.tool.name,
                runs: info.tool.runs,
                secret,
                from: (!stop).then_some(FetchedFrom::Command { run: command }),
            };
            let info = own::info(machine.daemon.ask(&request).await?)?;
            println!(
                "Changed {}, which runs: {}",
                at(&machine, &info),
                runs(&info.tool.runs)
            );
            settled(&machine, info).await
        }
        Action::On { name } => {
            let (machine, info) = find(&name).await?;
            switch(&machine, info.tool.name, true).await
        }
        Action::Off { name } => {
            let (machine, info) = find(&name).await?;
            switch(&machine, info.tool.name, false).await
        }
        Action::Remove { name } => {
            let (machine, info) = find(&name).await?;
            let request = Request::OwnToolRemove {
                name: info.tool.name.clone(),
            };
            machine.daemon.ask(&request).await?;
            println!("Removed {}.", at(&machine, &info));
            Ok(())
        }
        Action::Try { name } => {
            let (machine, info) = find(&name).await?;
            settled(&machine, info).await
        }
        Action::Import { names, json } => import(socket, names, json).await,
        Action::SignIn { name, no_browser } => {
            let (machine, info) = find(&name).await?;
            sign_in(&machine, &info, no_browser).await
        }
        Action::SignOut { name } => {
            let (machine, info) = find(&name).await?;
            let request = Request::OwnToolSignOut {
                name: info.tool.name.clone(),
            };
            machine.daemon.ask(&request).await?;
            println!("Signed out of {}.", at(&machine, &info));
            Ok(())
        }
        Action::Call {
            tool,
            arguments,
            json,
            args,
        } => call(socket, tool, arguments, args, json).await,
    }
}

/// `name`, and where that is when it is another machine.
fn at(machine: &Machine, info: &OwnToolInfo) -> String {
    match machine.local {
        true => info.tool.name.clone(),
        false => format!("{} on {}", info.tool.name, machine.name),
    }
}

fn print_json(value: &impl serde::Serialize) -> Result<(), CliError> {
    println!("{}", serde_json::to_string_pretty(value)?);
    Ok(())
}

fn entry(machine: &Machine, info: &OwnToolInfo) -> serde_json::Value {
    let mut value = json!(info);
    value["machine"] = machine.json();
    value
}

async fn list(socket: &Path, json: bool) -> Result<(), CliError> {
    let (tools, unanswered) = own::list(socket, &address::reach(socket)).await?;
    if json {
        let tools: Vec<_> = tools.iter().map(|(on, info)| entry(on, info)).collect();
        let unanswered = crate::commands::machines::unanswered_json(&unanswered);
        return print_json(&json!({"tools": tools, "unanswered": unanswered}));
    }
    if tools.is_empty() {
        println!(
            "No tools yet. Add one with `pu tool add`, or bring in what your agents have with `pu tool import`."
        );
    }
    for (machine, info) in &tools {
        println!("{}", line(machine, info));
    }
    print_unanswered(&unanswered);
    Ok(())
}

/// How one is, in a word or two and what helps.
fn state(info: &OwnToolInfo) -> String {
    if let Some(needs) = own::needs(info) {
        return format!("needs {needs}");
    }
    match (&info.state, &info.problem) {
        (OwnToolState::Off, _) => "off".into(),
        (OwnToolState::Failed, Some(problem)) => format!("doesn't work: {}", plain(problem)),
        (OwnToolState::Failed, None) => "doesn't work".into(),
        (OwnToolState::Starting, _) => "starting".into(),
        (OwnToolState::Running, _) => "running".into(),
        (OwnToolState::Ready | OwnToolState::NeedsSignIn, _) => "ready".into(),
    }
}

fn line(machine: &Machine, info: &OwnToolInfo) -> String {
    let offers = match &info.offers {
        Some(offers) if offers.len() == 1 => "1 tool".to_owned(),
        Some(offers) => format!("{} tools", offers.len()),
        None => String::new(),
    };
    let is = Is::of(&info.tool.runs).name();
    let line = format!(
        "{:<28} {is:<8} {offers:<10} {}",
        at(machine, info),
        state(info)
    );
    line.trim_end().to_owned()
}

/// What is run or called, in one line, for who says yes to it: nothing in it
/// may be unseen, or look like something else.
fn runs(runs: &Runs) -> String {
    match runs {
        Runs::Server { command, args, .. } | Runs::Program { command, args, .. } => {
            let line = written_out(&shell_words::join(std::iter::once(command).chain(args)));
            match runs {
                Runs::Server {
                    folder: Some(folder),
                    ..
                } => format!("{line}, in {}", written_out(folder)),
                _ => line,
            }
        }
        Runs::Web { url, .. } => written_out(url),
    }
}

/// What the person should know before they keep a key with it.
fn changeable(info: &OwnToolInfo) -> Option<&'static str> {
    (info.changeable && !info.tool.uses().is_empty())
        .then_some("Agents can change what this runs, so they can get at this key.")
}

/// Whether anything of it is kept in a store: a value, or a sign-in.
fn is_kept(info: &OwnToolInfo) -> bool {
    !info.tool.uses().is_empty() || info.sign_in.is_some()
}

fn show(machine: &Machine, info: &OwnToolInfo) {
    let tool = &info.tool;
    println!("{} ({})", at(machine, info).bold(), state(info));
    let secrets = match &tool.runs {
        Runs::Server { .. } | Runs::Program { .. } => "variables",
        Runs::Web { .. } => "headers",
    };
    println!("  {}: {}", Is::of(&tool.runs).name(), runs(&tool.runs));
    let uses = tool.uses();
    if !uses.is_empty() {
        let uses: Vec<_> = uses.iter().map(|name| plain(name)).collect();
        println!("  {secrets}: {}", uses.join(", "));
    }
    if let Some(said) = changeable(info) {
        println!("  {said}");
    }
    if let Some(about) = info.about_keys.as_ref().filter(|_| is_kept(info)) {
        println!("  {}", plain(about));
    }
    for (name, FetchedFrom::Command { run }) in &info.fetched {
        let run = written_out(&shell_words::join(run));
        println!("  {} is fetched each time it starts: {run}", plain(name));
    }
    if let Some(limit) = tool.time_limit {
        println!("  time limit: {limit} s");
    }
    if tool.per_chat {
        println!("  one for each chat");
    }
    if tool.bound {
        println!("  bound to its machine");
    }
    if let Some(trust) = info.computer {
        println!("  uses the apps there: agents at most `{trust}` (`pu computer`)");
    }
    if let Some(by) = &info.added_by {
        println!("  added by {} ({})", plain(&by.name), by.agent_id);
    }
    for offered in info.offers.iter().flatten() {
        let name = format!("{}{SEPARATOR}{}", tool.name, plain(&offered.name));
        println!("  {name}  {}", plain(&offered.about).dimmed());
    }
    if let Some(guide) = &tool.guide {
        println!("---");
        for line in guide.lines() {
            println!("{}", plain(line));
        }
    }
}

/// What a server or an agent wrote, without what a terminal would act on.
fn plain(text: &str) -> String {
    pu_core::read::clean_text(text).replace(['\n', '\r'], " ")
}

/// A value for each of `names`: from the environment of this command, or
/// from the person. One that nobody gives is told of later.
fn secrets(names: &BTreeSet<String>) -> Result<Secrets, CliError> {
    let mut secrets = Secrets::new();
    for name in names {
        let value = match std::env::var(name) {
            Ok(value) if !value.is_empty() => {
                eprintln!("{name}: taken from your environment");
                value
            }
            _ if std::io::stdin().is_terminal() => crate::tty::read_secret(&format!("{name}: "))?,
            _ => continue,
        };
        if !value.is_empty() {
            secrets.insert(name.clone(), Secret::new(value));
        }
    }
    Ok(secrets)
}

async fn switch(machine: &Machine, name: String, on: bool) -> Result<(), CliError> {
    let request = Request::OwnToolSwitch { name, on };
    let info = own::info(machine.daemon.ask(&request).await?)?;
    println!("{}", line(machine, &info));
    Ok(())
}

/// Start it and say how that went. An error if it doesn't work.
async fn settled(machine: &Machine, info: OwnToolInfo) -> Result<(), CliError> {
    let request = Request::OwnToolTry {
        name: info.tool.name.clone(),
    };
    let info = own::info(machine.daemon.ask(&request).await?)?;
    println!("{}", line(machine, &info));
    if let Some(said) = changeable(&info) {
        println!("{said}");
    }
    let name = &info.tool.name;
    match info.state {
        _ if !info.missing.is_empty() => {
            println!("Give them with `pu tool change {name}`, naming each with --env or --header.");
        }
        OwnToolState::NeedsSignIn => println!("Sign in with `pu tool sign-in {name}`."),
        OwnToolState::Failed => return Err(CliError::Reported),
        _ => {}
    }
    Ok(())
}

async fn import(socket: &Path, names: Vec<String>, json: bool) -> Result<(), CliError> {
    let daemon = client::selected(socket);
    let found = own::harnesses_have(&daemon).await?;
    if names.is_empty() {
        if json {
            return print_json(&found);
        }
        print_found(&found);
        return Ok(());
    }
    daemon
        .ask(&Request::OwnToolsBringIn {
            names: names.clone(),
        })
        .await?;
    println!("Brought in {}.", names.join(", "));
    for name in &names {
        let from = found.iter().find(|it| it.tool.name == *name);
        if let Some(from) = from {
            println!(
                "  {name} is also still in {}, for its own chats outside PurePoint.",
                from.from.join(" and ")
            );
        }
    }
    Ok(())
}

pub fn print_found(found: &[FoundTool]) {
    if found.is_empty() {
        println!("Claude Code, Codex and OpenCode have no MCP servers here.");
        return;
    }
    let mut can = false;
    for one in found {
        let state = match (&one.already, &one.problem) {
            (Some(name), _) => format!("you have it as {name}"),
            (_, Some(problem)) => format!("can't be brought in: {}", plain(problem)),
            _ => {
                can = true;
                String::new()
            }
        };
        let line = format!(
            "{:<28} {:<24} {state}",
            plain(&one.tool.name),
            one.from.join(", ")
        );
        println!("{}", line.trim_end());
    }
    if can {
        println!("\nBring them in with `pu tool import <name>…`.");
    }
}

async fn sign_in(machine: &Machine, info: &OwnToolInfo, no_browser: bool) -> Result<(), CliError> {
    let name = info.tool.name.as_str();
    if let Some(about) = &info.about_keys {
        println!("{}", plain(about));
    }
    let sign_in = own::SignIn::begin(machine.daemon.clone(), name.into()).await?;
    let url = &sign_in.url;
    let opened = !no_browser && sign_in.show();
    match opened {
        true => println!("Sign in to {name} in your browser. If it didn't open:\n{url}"),
        false => println!("Open this to sign in to {name}:\n{url}"),
    }
    let _ = std::io::stdout().flush();
    sign_in.done().await?;
    println!("Signed in to {name}. Every agent can use it now.");
    Ok(())
}

async fn call(
    socket: &Path,
    tool: String,
    arguments: Option<String>,
    args: Vec<String>,
    json: bool,
) -> Result<(), CliError> {
    let arguments = match arguments {
        Some(text) => serde_json::from_str(&text).map_err(|error| {
            CliError::Other(format!("the arguments are no JSON object: {error}"))
        })?,
        None if args.is_empty() => Default::default(),
        None => serde_json::Map::from_iter([("args".to_owned(), json!(args))]),
    };
    let name = match tool.contains(SEPARATOR) {
        true => tool,
        false => format!("{tool}{SEPARATOR}{RUN}"),
    };
    let folder = std::env::current_dir()?;
    let own = OwnTools::new(socket.to_owned(), &folder);
    let to_person = std::io::stderr().is_terminal();
    let progress = Progress::to(move |update| {
        if let (true, Some(message)) = (to_person, update.message) {
            eprintln!("{}", plain(&message).dimmed());
        }
    });
    let call = Call {
        name: name.clone(),
        arguments,
        caller: Caller::default(),
        progress,
        ..Call::default()
    };
    let answer = own.call(call).await.map_err(|_| {
        CliError::Other(format!(
            "there is no tool {name}: `pu tool show <name>` shows what one has"
        ))
    })?;
    let CallToolResponse::Complete(result) = answer else {
        return Err(CliError::Other(
            "it asks something, which only a chat can answer".into(),
        ));
    };
    if json {
        print_json(&result)?;
    } else {
        for block in &result.content {
            match block {
                ContentBlock::Text(text) => {
                    println!("{}", pu_core::read::clean_text(&text.text).trim_end());
                }
                other => println!("[{}]", kind(other)),
            }
        }
    }
    match result.is_error {
        Some(true) => Err(CliError::Reported),
        _ => Ok(()),
    }
}

/// What a block is that a terminal can't show.
fn kind(block: &ContentBlock) -> String {
    let value = json!(block);
    let kind = value["type"].as_str().unwrap_or("something").to_owned();
    match value["mimeType"].as_str() {
        Some(mime) => format!("{kind}: {}, with --json", plain(mime)),
        None => kind,
    }
}

/// Every answer about them that isn't shown by its command.
pub fn print(response: &Response) {
    match response {
        Response::OwnTools { tools, .. } => {
            for info in tools {
                println!("{}: {}", info.tool.name, state(info));
            }
        }
        Response::OwnTool { tool } => println!("{}: {}", tool.tool.name, state(tool)),
        Response::OwnToolsFound { found } => print_found(found),
        Response::OwnToolSignInAt { url } => println!("{url}"),
        _ => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_text_that_is_reordered_should_write_that_out_for_who_says_yes() {
        let mail = Runs::Server {
            command: "mail".into(),
            args: vec!["a\u{202e}b".into(), "--to\n\u{1b}[2J".into()],
            env: Default::default(),
            folder: Some("/x\u{200b}".into()),
        };
        let shown = runs(&mail);
        assert!(shown.starts_with("mail "), "{shown}");
        for written in [r"a\u{202e}b", r"\u{a}\u{1b}[2J", r", in /x\u{200b}"] {
            assert!(shown.contains(written), "{shown}");
        }
        assert!(!shown.chars().any(pu_core::roles::hidden), "{shown}");
    }
}
