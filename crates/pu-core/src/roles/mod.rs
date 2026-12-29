//! Roles: what an agent may do (C6).
//!
//! A [`Role`] is a file. An [`Access`] is what one agent got from its role and
//! from every agent above it, fixed when it was created.

mod builtin;
mod computer;
mod level;
pub mod shell;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::paths;
use crate::protocol::Permission;
pub use computer::{
    About, Answer, App, Computer, ComputerTool, EVERY, Every, Ids, KeptRule, Link, Lowered,
    RoleRule, Rule, SaidOf, ShownRoleRule, ShownRule, Step, System, Trust, Who, forbids, hidden,
    left_out, shows, visible,
};
pub use level::with_level;

/// Everything, and what an agent has when nothing else is said.
pub const FULL: &str = "full";
/// Reads and comments.
pub const REVIEWER: &str = "reviewer";

/// The longest role file.
const LONGEST: u64 = 64 * 1024;

/// What a role file says.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Role {
    #[serde(default)]
    pub description: String,
    pub permissions: BTreeSet<Permission>,
    /// The only shell commands it runs. That confines it: its harness is
    /// held to this list, to `tools` and to `files`. `None`: any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub commands: Option<Vec<CommandRule>>,
    /// Which of the person's own tools a confined role has: `server`, or
    /// `server/tool`.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub tools: Vec<String>,
    /// What it may do with the apps on a computer. `None`: what the computer
    /// allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub computer: Option<Computer>,
    /// The roles it may start agents in. `None`: its own alone.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub may_start: Option<BTreeSet<String>>,
}

/// A command a role allows: the words it begins with.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(untagged)]
pub enum CommandRule {
    /// `git diff`
    Run(String),
    /// The same, but not with every argument.
    Limited(Limited),
}

/// A command with arguments it can't have.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Limited {
    run: String,
    /// What no argument begins with. A letter (`-w`) is also found among
    /// others (`-cw`). What is no option counts in any case (`HTTP:`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    without: Vec<String>,
    /// No argument is a path out of the folder it runs in.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    here: bool,
}

impl Limited {
    fn allows(&self, arg: &str) -> bool {
        let without = self.without.iter().all(|not| {
            let letter = not.strip_prefix('-').filter(|rest| rest.len() == 1);
            let letters = arg.strip_prefix('-').filter(|rest| !rest.starts_with('-'));
            let among = letter
                .zip(letters)
                .is_some_and(|(one, all)| all.contains(one));
            let begins = match not.starts_with('-') {
                true => arg.starts_with(not.as_str()),
                false => arg.to_lowercase().starts_with(&not.to_lowercase()),
            };
            !among && !begins
        });
        // Also in `--option=path`.
        let mut paths = arg.split(['=', ':']);
        without && (!self.here || paths.all(stays_here))
    }
}

/// Whether `path` names nothing outside the folder it is read in. `a..b` is
/// a range of Git's.
fn stays_here(path: &str) -> bool {
    let absolute = path.starts_with(['/', '\\', '~']) || Path::new(path).is_absolute();
    !absolute && path.split(['/', '\\']).all(|part| part != "..")
}

impl CommandRule {
    fn run(&self) -> &str {
        match self {
            Self::Run(run) | Self::Limited(Limited { run, .. }) => run,
        }
    }

    fn allows(&self, words: &[String]) -> bool {
        let mut rest = words.iter();
        let begins = self
            .run()
            .split_whitespace()
            .all(|word| rest.next().is_some_and(|given| given == word));
        begins
            && match self {
                Self::Run(_) => true,
                Self::Limited(limited) => rest.all(|arg| limited.allows(arg)),
            }
    }
}

/// As a refusal says it.
impl std::fmt::Display for CommandRule {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "`{}`", self.run())?;
        let Self::Limited(limited) = self else {
            return Ok(());
        };
        if !limited.without.is_empty() {
            write!(f, " without `{}`", limited.without.join("`, `"))?;
        }
        if limited.here {
            f.write_str(" on paths in this folder")?;
        }
        Ok(())
    }
}

impl Role {
    /// The role in `content`, or what is wrong with it. [`left_out`] says which
    /// rules it doesn't have.
    pub fn parse(content: &str) -> Result<Self, String> {
        let mut role = Self::written(content)?;
        if let Some(computer) = &mut role.computer {
            computer.leave_out();
        }
        Ok(role)
    }

    /// The same as it stands there, with the rules that are left out. Only for
    /// what changes the file: they don't count.
    fn written(content: &str) -> Result<Self, String> {
        let role: Self = serde_yaml_ng::from_str(content).map_err(|error| error.to_string())?;
        role.check()?;
        Ok(role)
    }

    /// Whether PurePoint can keep what it says.
    fn check(&self) -> Result<(), String> {
        let has = |permission| self.permissions.contains(&permission);
        match &self.commands {
            None if !self.tools.is_empty() => {
                return Err("`tools` needs `commands`: without that list the agent's shell can do what the tools do".into());
            }
            None => {}
            Some(rules) => {
                let any = [
                    Permission::TerminalInput,
                    Permission::Configure,
                    Permission::Simulator,
                    Permission::Admin,
                ];
                if let Some(permission) = any.into_iter().find(|p| has(*p)) {
                    return Err(format!(
                        "`{permission}` can't go with `commands`: it can run any command"
                    ));
                }
                for rule in rules {
                    let run = rule.run();
                    let words = shell::commands(run)?;
                    let plain = [run
                        .split_whitespace()
                        .map(str::to_owned)
                        .collect::<Vec<_>>()];
                    if words != plain {
                        return Err(format!(
                            "`{run}` is not a command's first words, such as `git diff`"
                        ));
                    }
                    if let CommandRule::Limited(limited) = rule
                        && limited.without.iter().any(String::is_empty)
                    {
                        return Err(format!("`without` of `{run}` holds nothing in one place"));
                    }
                }
            }
        }
        for tool in &self.tools {
            let (server, name) = tool.split_once('/').unwrap_or((tool, "x"));
            if server.is_empty() || name.is_empty() || name.contains('/') {
                return Err(format!("`{tool}` is not a server, or `server/tool`"));
            }
        }
        if let Some(computer) = &self.computer {
            computer.check()?;
        }
        if self.may_start.is_some() && !has(Permission::Start) {
            return Err("`may_start` needs the permission `start`".into());
        }
        for role in self.may_start.iter().flatten() {
            check_name(role)?;
        }
        Ok(())
    }

    /// The access of an agent in this role, which is `who`'s, that `parent`
    /// starts.
    pub fn within(&self, who: Who, parent: &Access) -> Access {
        let name = match who.role() {
            None | Some(FULL) => return parent.starts(),
            Some(name) => name.to_owned(),
        };
        let own = match &self.may_start {
            Some(roles) => roles.clone(),
            None => BTreeSet::from([name.clone()]),
        };
        let may_start = match &parent.may_start {
            None => Some(own),
            Some(above) => Some(own.intersection(above).cloned().collect()),
        };
        let mut confines = parent.confines.clone();
        if let Some(commands) = &self.commands {
            let confine = Confine {
                commands: commands.clone(),
                tools: self.tools.clone(),
            };
            if !confines.contains(&confine) {
                confines.push(confine);
            }
        }
        Access {
            role: name,
            permissions: self
                .permissions
                .intersection(&parent.permissions)
                .copied()
                .collect(),
            may_start,
            confines,
            chain: computer::chain(Link::new(who, self.computer.as_ref()), &parent.chain),
        }
    }
}

/// Another computer says it, and it goes into files and texts here.
fn role_name<'de, D: serde::Deserializer<'de>>(from: D) -> Result<String, D::Error> {
    let name = String::deserialize(from)?;
    check_name(&name).map_err(serde::de::Error::custom)?;
    Ok(name)
}

/// Whether `name` can be a role's: it is a file's name too.
pub fn check_name(name: &str) -> Result<(), String> {
    let plain = |c: char| c.is_ascii_lowercase() || c.is_ascii_digit() || matches!(c, '-' | '_');
    if name.is_empty() || name.len() > 40 || !name.chars().all(plain) {
        return Err(format!(
            "`{name}` can't be a role's name: use lower-case letters, digits, `-` and `_`"
        ));
    }
    Ok(())
}

/// What one agent may do, whatever becomes of its role's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Access {
    /// The name of its role, for people and refusals.
    #[serde(deserialize_with = "role_name")]
    pub role: String,
    pub permissions: BTreeSet<Permission>,
    /// `None`: any.
    pub may_start: Option<BTreeSet<String>>,
    /// The lists of its role and of those above it. Each has to allow what it
    /// does. With none it is not confined.
    pub confines: Vec<Confine>,
    /// Its own role as the apps on a computer go, and those of each agent
    /// above it, nearest first. Empty for the person alone.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Link>>", optional))]
    pub chain: Vec<Link>,
}

/// One role's lists.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(deny_unknown_fields)]
pub struct Confine {
    pub commands: Vec<CommandRule>,
    pub tools: Vec<String>,
}

impl Default for Access {
    fn default() -> Self {
        Self::full()
    }
}

impl Access {
    /// The person's, and what they start without a role.
    pub fn full() -> Self {
        Self {
            role: FULL.into(),
            permissions: Permission::ALL.into_iter().collect(),
            may_start: None,
            confines: Vec::new(),
            chain: Vec::new(),
        }
    }

    /// What an agent that this one starts without naming a role may do: the
    /// same.
    pub fn starts(&self) -> Self {
        let own = self
            .chain
            .first()
            .cloned()
            .unwrap_or_else(|| Link::free(Who::NoRole));
        Self {
            chain: computer::chain(own, &self.chain),
            ..self.clone()
        }
    }

    /// The access of an agent that has no role and is kept from nothing. The
    /// person started it, or else `above`, which has none either.
    pub fn without_a_role(above: Option<Who>) -> Self {
        match above {
            None => Self::full().starts(),
            Some(who) => Self::full().asked_by(who).starts(),
        }
    }

    /// The same, of one that is `who`.
    pub fn asked_by(self, who: Who) -> Self {
        Self {
            chain: vec![Link::free(who)],
            ..self
        }
    }

    /// Note whose role it has, where nobody has yet: a daemon from before kept
    /// or sent it. Whether that changed anything.
    pub fn note_who(&mut self) -> bool {
        let missing = self.chain.is_empty() && !self.is_full();
        if missing {
            let name = self.role.clone();
            self.chain = vec![Link::new(Who::Unknown { name }, None)];
        }
        missing
    }

    /// As the computer `there` tells it to another.
    pub fn told_by(&mut self, there: &str) {
        for link in &mut self.chain {
            link.who = link.who.clone().told_by(there);
        }
    }

    /// As the computer `here` reads what the computer `from` told it. `from`
    /// is always among those it names, also where it left itself out.
    pub fn read_by(&mut self, here: Option<&str>, from: &str) {
        self.note_who();
        for link in &mut self.chain {
            link.who = link.who.clone().read_by(here, from);
        }
        let named = |link: &Link| link.who.machine() == Some(from);
        if !self.chain.is_empty() && !self.chain.iter().any(named) {
            let machine = from.to_owned();
            self.chain.push(Link::free(Who::NoRoleOn { machine }));
        }
    }

    /// Whether nothing is kept from it, whoever started it.
    pub fn is_full(&self) -> bool {
        !self.chain.iter().any(Link::limits)
            && Self {
                chain: Vec::new(),
                ..self.clone()
            } == Self::full()
    }

    /// The most it may do with the apps on a computer, by its role and those
    /// above it. The computer's own setting counts too, where it is used.
    pub fn computer(&self) -> Trust {
        let levels = self.chain.iter().map(|link| link.level);
        levels.min().unwrap_or(Trust::Full)
    }

    /// The same, kept to what the person allows its role, and those above it,
    /// by now.
    pub fn held(&self, lowered: &[Lowered]) -> Self {
        let mut access = self.clone();
        for link in &mut access.chain {
            link.hold(lowered);
        }
        access
    }

    /// The name of its role, unless that keeps nothing from it.
    pub fn name(&self) -> Option<&str> {
        (!self.is_full()).then_some(&self.role)
    }

    /// Whether its harness is held to lists.
    pub fn is_confined(&self) -> bool {
        !self.confines.is_empty()
    }

    pub fn allows(&self, permission: Permission) -> bool {
        self.permissions.contains(&permission)
    }

    pub fn may_start(&self, role: &str) -> bool {
        let named = self
            .may_start
            .as_ref()
            .is_none_or(|roles| roles.contains(role));
        named && self.allows(Permission::Start)
    }

    /// What both allow: for a copy of an agent that another one makes. It
    /// keeps this one's role, or has the other's if this one has everything.
    /// Those above either are above it, and so is the other. Where nothing was
    /// kept from this one, only the other counts.
    pub fn within(&self, other: &Self) -> Self {
        let mut access = match self.is_full() {
            true => other.clone(),
            false => self.clone(),
        };
        access.permissions.retain(|p| other.allows(*p));
        access.may_start = match (&access.may_start, &other.may_start) {
            (mine, None) => mine.clone(),
            (None, theirs) => theirs.clone(),
            (Some(mine), Some(theirs)) => Some(mine.intersection(theirs).cloned().collect()),
        };
        for confine in &other.confines {
            if !access.confines.contains(confine) {
                access.confines.push(confine.clone());
            }
        }
        let own = access.chain.first().cloned();
        let own = own.unwrap_or_else(|| Link::free(Who::NoRole));
        let above = match self.is_full() {
            true => &[],
            false => self.chain.get(1..).unwrap_or_default(),
        };
        let above = above.iter().chain(&other.chain);
        access.chain = computer::chain(own, above);
        access
    }

    /// Whether `other` may do all that this one may.
    pub fn is_within(&self, other: &Self) -> bool {
        // Whose role a limit is of is no limit, and one that starts nobody has
        // nobody it may start, whatever its role says.
        let held = |access: &Self| Self {
            chain: Vec::new(),
            may_start: match access.allows(Permission::Start) {
                true => access.may_start.clone(),
                false => Some(BTreeSet::new()),
            },
            ..access.clone()
        };
        let has = |rules: &[RoleRule]| self.chain.iter().any(|link| link.rules == rules);
        held(&held(self).within(&held(other))) == held(self)
            && self.computer() <= other.computer()
            && other
                .chain
                .iter()
                .all(|link| link.rules.is_empty() || has(&link.rules))
    }

    /// Whether it may run the shell line `line` in `cwd`, which is `home` or
    /// in it, or why not.
    pub fn runs(&self, line: &str, cwd: &Path, home: &Path) -> Result<(), String> {
        if !self.is_confined() {
            return Ok(());
        }
        // The harness may have been left somewhere else.
        inside(cwd, home)?;
        let mut moved = false;
        for words in shell::commands(line)? {
            if words[0] == "cd" {
                // It may not run, or in a shell of its own (`cd a &`). With
                // one, what follows is in this folder or in that.
                if std::mem::replace(&mut moved, true) {
                    return Err("only one `cd` in a command with this role".into());
                }
                go(cwd, home, &words[1..])?;
                continue;
            }
            for confine in &self.confines {
                if !confine.commands.iter().any(|rule| rule.allows(&words)) {
                    return Err(self.not_listed(confine, &words));
                }
            }
        }
        Ok(())
    }

    fn not_listed(&self, confine: &Confine, words: &[String]) -> String {
        let close = |rule: &&CommandRule| rule.run().split_whitespace().next() == Some(&words[0]);
        // In full what it may have meant, else only what there is.
        let mut listed: Vec<_> = confine
            .commands
            .iter()
            .filter(close)
            .map(ToString::to_string)
            .collect();
        if listed.is_empty() {
            listed.extend(
                confine
                    .commands
                    .iter()
                    .map(|rule| format!("`{}`", rule.run())),
            );
        }
        let command: String = words.join(" ").chars().take(200).collect();
        format!(
            "the role `{}` doesn't allow `{command}`. It allows: {}",
            self.role,
            listed.join(", ")
        )
    }

    /// Whether it is confined, and still has tools of the person's own.
    pub fn names_tools(&self) -> bool {
        self.is_confined()
            && self
                .confines
                .iter()
                .all(|confine| !confine.tools.is_empty())
    }

    /// Whether it has `tool` of the person's own server `server`, as a
    /// harness writes the name: with `_` for what a tool's name can't have.
    pub fn has_tool(&self, server: &str, tool: &str) -> bool {
        let is = |listed: &str, name: &str| {
            let plain = |c: char| match c {
                c if c.is_ascii_alphanumeric() || c == '-' => c,
                _ => '_',
            };
            listed.chars().map(plain).eq(name.chars().map(plain))
        };
        self.confines.iter().all(|confine| {
            confine
                .tools
                .iter()
                .any(|listed| match listed.split_once('/') {
                    None => is(listed, server),
                    Some((on, name)) => is(on, server) && is(name, tool),
                })
        })
    }
}

/// Whether `cd` with `args` from `cwd` stays in `home`.
fn go(cwd: &Path, home: &Path, args: &[String]) -> Result<(), String> {
    let [to] = args else {
        return Err("`cd` takes one folder with this role".into());
    };
    // From a folder that a link led to, a shell's `..` is not Git's.
    if to.split(['/', '\\']).any(|part| part == "..") {
        return Err(format!(
            "`cd {to}` can't be checked against this role: write the whole path, such as `{}`",
            home.display()
        ));
    }
    // `cd -` and options go elsewhere than a folder of that name.
    if to.starts_with(['-', '+']) {
        return Err(format!("this role stays in {}", home.display()));
    }
    inside(&cwd.join(to), home)
}

/// Whether `folder` is in `home`, links followed, as Git follows them.
fn inside(folder: &Path, home: &Path) -> Result<(), String> {
    let real = |path: &Path| {
        let real = crate::canon::canonicalize(path);
        real.map_err(|error| format!("{}: {error}", path.display()))
    };
    if real(folder)?.starts_with(real(home)?) {
        Ok(())
    } else {
        Err(format!("this role stays in {}", home.display()))
    }
}

/// Where a role comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[serde(rename_all = "snake_case")]
pub enum RolePlace {
    BuiltIn,
    Machine,
    Project,
}

/// A role as it was found. Its contents may be no role at all.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Found {
    pub name: String,
    pub place: RolePlace,
    pub content: String,
}

impl Found {
    /// Its file; `None` for a built-in one.
    pub fn path(&self, project_root: Option<&Path>) -> Option<PathBuf> {
        let dir = dir(self.place, project_root)?;
        Some(dir.join(format!("{}.yaml", self.name)))
    }
}

fn dir(place: RolePlace, project_root: Option<&Path>) -> Option<PathBuf> {
    match place {
        RolePlace::BuiltIn => None,
        RolePlace::Machine => paths::global_pu_dir().ok().map(|dir| dir.join("roles")),
        RolePlace::Project => project_root.map(|root| paths::pu_dir(root).join("roles")),
    }
}

/// The role `name` that counts in `project_root`: built in, else the
/// project's, else the machine's.
pub fn find(project_root: Option<&Path>, name: &str) -> Result<Option<Found>, String> {
    check_name(name)?;
    if let Some(content) = builtin::content(name) {
        return Ok(Some(Found {
            name: name.into(),
            place: RolePlace::BuiltIn,
            content: content.into(),
        }));
    }
    for place in [RolePlace::Project, RolePlace::Machine] {
        let Some(dir) = dir(place, project_root) else {
            continue;
        };
        let path = dir.join(format!("{name}.yaml"));
        match read(&path) {
            Ok(content) => {
                return Ok(Some(Found {
                    name: name.into(),
                    place,
                    content,
                }));
            }
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
            // The machine's must not stand in for one that can't be read.
            Err(error) => return Err(format!("can't read {}: {error}", path.display())),
        }
    }
    Ok(None)
}

/// What the role's file `path` says. A pipe is refused: nobody may ever write
/// to it.
pub fn read(path: &Path) -> std::io::Result<String> {
    use std::io::Read;
    let mut content = String::new();
    let file = crate::private_fs::open_regular(path)?;
    if file.metadata()?.len() > LONGEST {
        return Err(std::io::Error::other("it is larger than 64 KB"));
    }
    file.take(LONGEST).read_to_string(&mut content)?;
    Ok(content)
}

/// Every role that counts in `project_root`, by name, the built-in ones first.
pub fn list(project_root: Option<&Path>) -> Vec<Found> {
    let mut names = BTreeSet::new();
    for place in [RolePlace::Project, RolePlace::Machine] {
        let files = dir(place, project_root).and_then(|dir| std::fs::read_dir(dir).ok());
        names.extend(files.into_iter().flatten().flatten().filter_map(|entry| {
            let name = entry.file_name();
            name.to_str()?.strip_suffix(".yaml").map(str::to_owned)
        }));
    }
    let builtin = builtin::NAMES.iter().map(|name| (*name).to_owned());
    let own = names
        .into_iter()
        .filter(|name| builtin::content(name).is_none());
    builtin
        .chain(own)
        .filter_map(|name| find(project_root, &name).ok().flatten())
        .collect()
}

#[cfg(test)]
mod tests;
