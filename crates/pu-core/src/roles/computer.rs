//! How much an agent may do with the apps on the person's computer (C5): a
//! level, and rules for single steps, apps and websites. The contract with the
//! server that uses the apps is `docs/reference/computer-trust.md`.

use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};

/// From least to most: the lower of two is what counts.
#[derive(
    Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Default, Serialize, Deserialize,
)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerTrust"))]
#[serde(rename_all = "snake_case")]
pub enum Trust {
    /// It doesn't have the tools.
    #[default]
    Off,
    /// The person is asked before the first use of an app or a website, and
    /// before a step that sends, deletes, pays, publishes or installs.
    Ask,
    /// Nothing asks but the person's own rules.
    Full,
}

impl Trust {
    pub const ALL: [Self; 3] = [Self::Off, Self::Ask, Self::Full];

    pub fn name(self) -> &'static str {
        match self {
            Self::Off => "off",
            Self::Ask => "ask",
            Self::Full => "full",
        }
    }
}

impl std::fmt::Display for Trust {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str(self.name())
    }
}

/// What a rule says. The stricter of two is what counts.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerAnswer"))]
#[serde(rename_all = "snake_case")]
pub enum Answer {
    Allow,
    Ask,
    Never,
}

/// What a step does.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerStep"))]
#[serde(rename_all = "snake_case")]
pub enum Step {
    See,
    Change,
    Send,
    Delete,
    Pay,
    Publish,
    Install,
    Share,
    Upload,
    SignIn,
    /// It needs the front of the screen.
    Front,
    /// It saves or creates something on a web page, where others may see it.
    Keep,
    /// Nobody can tell what it does.
    Unclear,
}

impl Step {
    pub const ALL: [Self; 13] = [
        Self::See,
        Self::Change,
        Self::Send,
        Self::Delete,
        Self::Pay,
        Self::Publish,
        Self::Install,
        Self::Share,
        Self::Upload,
        Self::SignIn,
        Self::Front,
        Self::Keep,
        Self::Unclear,
    ];

    /// As it is written in a rule.
    pub fn name(self) -> &'static str {
        match self {
            Self::See => "see",
            Self::Change => "change",
            Self::Send => "send",
            Self::Delete => "delete",
            Self::Pay => "pay",
            Self::Publish => "publish",
            Self::Install => "install",
            Self::Share => "share",
            Self::Upload => "upload",
            Self::SignIn => "sign_in",
            Self::Front => "front",
            Self::Keep => "keep",
            Self::Unclear => "unclear",
        }
    }

    /// As a sentence says it, before where.
    fn says(self) -> &'static str {
        match self {
            Self::See => "look at things",
            Self::Change => "change things",
            Self::SignIn => "sign in",
            Self::Front => "come to the front of the screen",
            Self::Keep => "save or create something",
            Self::Unclear => "do what nobody can tell the effect of",
            other => other.name(),
        }
    }
}

/// Every app or website that has no rule of its own.
pub const EVERY: &str = "*";

/// The longest name of an app or a button.
const LONGEST: usize = 200;
/// The longest ID of an app: on Windows it can be the path of a program.
const LONGEST_ID: usize = 2048;
/// The longest [`About::control`] and [`About::exactly`], in characters: as
/// much as a person reads on a card. Agreed with thirdhand.
const LONGEST_TEXT: usize = 1000;
/// The longest host there is.
const LONGEST_HOST: usize = 253;
/// The end of a website whose pages come without encryption.
const UNENCRYPTED: &str = ":80";
/// Why nobody writes a rule that allows `upload`. The server that uses the apps
/// asks about a file all the same, so such a rule would promise too much.
const EVERY_FILE: &str = "no rule allows every file: when an agent asks to give a website a file, answer “Always” for its folder and that website";
/// The most rules of one role.
const MOST_RULES: usize = 200;

/// What a rule is about: what a step does, where, or both.
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerAbout"))]
#[serde(deny_unknown_fields)]
pub struct About {
    /// `None`: the place itself.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub what: Option<Step>,
    /// The system's own name for an app, never the name it shows: any program
    /// can choose that. Or [`EVERY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub app: Option<String>,
    /// What people call that app. Only for them to read.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub app_name: Option<String>,
    /// A host, `*.` and a host for those under it, or [`EVERY`].
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub site: Option<String>,
    /// One button there, by the name that the app shows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub control: Option<String>,
    /// All that was filled in, chosen and selected around that button, as the
    /// tool words it. An app or a page chose the text in it: it is kept to the
    /// letter, and shown with [`visible`]. Only from a question.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub exactly: Option<String>,
}

/// What a reader wouldn't see: control characters, those that reorder text,
/// and those that Unicode has every program leave out or draw as nothing.
pub fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c,
            '\u{ad}' | '\u{34f}' | '\u{61c}' | '\u{115f}' | '\u{1160}' | '\u{17b4}' | '\u{17b5}'
            | '\u{180b}'..='\u{180f}' | '\u{200b}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}'
            | '\u{2060}'..='\u{206f}' | '\u{2800}' | '\u{3164}' | '\u{feff}' | '\u{ffa0}'
            | '\u{fff0}'..='\u{fffb}' | '\u{13430}'..='\u{1345f}' | '\u{1bca0}'..='\u{1bca3}' | '\u{1d173}'..='\u{1d17a}'
            | '\u{e0000}'..='\u{e0fff}')
}

/// What shapes the character before it, in emoji and in some scripts. Beside
/// any other it is unseen too.
fn shapes(c: char) -> bool {
    matches!(c, '\u{200c}' | '\u{200d}' | '\u{fe00}'..='\u{fe0f}')
}

/// Whether there is anything to see in `text`.
pub fn shows(text: &str) -> bool {
    text.contains(|c: char| !hidden(c) && !shapes(c) && !c.is_whitespace())
}

/// Whether a person would see all of `name` in one line, and nothing else.
fn is_clear(name: &str, longest: usize) -> bool {
    let mut before = 'a';
    let seen = name.chars().all(|c| {
        let follows = std::mem::replace(&mut before, c);
        !hidden(c) && (!shapes(c) || !follows.is_ascii())
    });
    seen && !name.is_empty() && name.trim() == name && name.chars().count() <= longest
}

fn is_name(name: &str) -> bool {
    is_clear(name, LONGEST)
}

/// What ends a name in quotes, or looks like it: a sign of the first alone,
/// two of the second together. The server refuses every call with a rule about
/// an app whose ID has them, so both sides have the same.
const DOUBLE: &str = "“”„‟❝❞〝〞〟＂ˮ״″‴⁗‶‷«»ʺ˝〃🙶🙷🙸❠˶";
const SINGLE: &str = "'’‘‚‛′‵`´ʹʻʼʽʾʿˈˊˋ＇׳❛❜❟΄᾽᾿‹›❮❯";

/// The same for the ID of an app, which has no need of any of them. It can be
/// a path: `C:\Program Files\Example\example.exe`.
fn is_id(id: &str) -> bool {
    let mut single = false;
    is_clear(id, LONGEST_ID)
        && !id.chars().any(|c| {
            let before = std::mem::replace(&mut single, SINGLE.contains(c));
            shapes(c) || (c.is_whitespace() && c != ' ') || DOUBLE.contains(c) || (before && single)
        })
}

/// `text` in one line, with a mark for whatever a reader wouldn't see or
/// couldn't tell apart. No two texts look the same for it.
pub fn visible(text: &str) -> String {
    let mut seen = String::with_capacity(text.len());
    let mut before = ' ';
    let mut all = text.chars().peekable();
    while let Some(c) = all.next() {
        let follows = std::mem::replace(&mut before, c);
        match c {
            '\n' => seen.push_str("⟨line break⟩"),
            // Many of them, or one at an end, are drawn as one or none.
            ' ' if follows == ' ' || all.peek().is_none() => seen.push_str("⟨space⟩"),
            ' ' => seen.push(c),
            _ if c == '⟨'
                || hidden(c)
                || c.is_whitespace()
                || (shapes(c) && follows.is_ascii()) =>
            {
                seen.push_str(&format!("⟨U+{:04X}⟩", u32::from(c)));
            }
            _ => seen.push(c),
        }
    }
    seen
}

/// `name` in quotes that it can't end.
fn quoted(name: &str) -> String {
    let name = name.replace(['“', '”', '„', '‟', '"', '«', '»'], "’");
    format!("“{name}”")
}

fn check_site(site: &str) -> Result<(), String> {
    if site == EVERY {
        return Ok(());
    }
    let host = site.strip_prefix("*.").unwrap_or(site);
    let (host, port) = match host.split_once(':') {
        Some((host, port)) if port.bytes().all(|b| b.is_ascii_digit()) => (host, Some(port)),
        _ => (host, None),
    };
    let label = |label: &str| {
        !label.is_empty()
            && label.len() <= 63
            && !label.starts_with('-')
            && !label.ends_with('-')
            && label
                .bytes()
                .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'_'))
    };
    if host.len() > LONGEST_HOST || !host.split('.').all(label) {
        return Err(format!(
            "`{site}` is not a website's name, such as `github.com`: only its host, in lower case, with other letters as `xn--…`"
        ));
    }
    // The server refuses every call with a rule that it can't keep.
    let last = host.rsplit('.').next().unwrap_or(host);
    let number = last.starts_with("0x") || last.bytes().all(|b| b.is_ascii_digit());
    if number && host.parse::<std::net::Ipv4Addr>().is_err() {
        // A browser reads `127.1` as 127.0.0.1, so it would never hold.
        return Err(format!(
            "`{site}`: write an address in full, such as `127.0.0.1`"
        ));
    }
    if site.starts_with("*.") {
        if number {
            return Err(format!("`{site}`: nothing is under an address"));
        }
        if psl::suffix_str(host) == Some(host) {
            return Err(format!(
                "`{site}`: strangers share `{host}`, so name each website under it"
            ));
        }
    }
    let Some(port) = port else { return Ok(()) };
    match port.parse::<u16>() {
        // One rule, one spelling. Port 80 is another place: without a port, only
        // https is allowed.
        Ok(443) => Err(format!("`{site}`: leave out the usual port")),
        Ok(number) if number > 0 && number.to_string() == port => Ok(()),
        _ => Err(format!("`{site}`: `{port}` is not a port")),
    }
}

impl About {
    /// Whether it says something, in the one way to say it.
    pub fn check(&self) -> Result<(), String> {
        if self.app.is_some() && self.site.is_some() {
            return Err("a rule is about an `app` or a `site`, not both".into());
        }
        let place = self.app.is_some() || self.site.is_some();
        if !place && self.what.is_none() {
            return Err("a rule needs `what`, `app` or `site`".into());
        }
        if self.control.is_some() && !place {
            return Err("`control` needs `app` or `site`".into());
        }
        if self.exactly.is_some() && self.control.is_none() {
            return Err("`exactly` needs `control`".into());
        }
        // Whole or not at all: cut, it would be about more.
        let fits = |text: &String| (1..=LONGEST_TEXT).contains(&text.chars().count());
        for (field, text) in [("control", &self.control), ("exactly", &self.exactly)] {
            if !text.as_ref().is_none_or(fits) {
                return Err(format!("`{field}` has 1 to {LONGEST_TEXT} characters"));
            }
        }
        // The server refuses every call with a rule about a button of no name.
        if self.control.as_ref().is_some_and(|it| !shows(it)) {
            return Err("`control` is the name of a button".into());
        }
        let name = self.app_name.as_ref().filter(|name| !is_name(name));
        if let Some(name) = name.or(self.app.as_ref().filter(|id| !is_id(id))) {
            return Err(format!("{name:?} can't be the name of an app"));
        }
        if self.app_name.is_some() && self.app.as_ref().is_none_or(|app| app == EVERY) {
            return Err("`app_name` goes with the ID of an app".into());
        }
        self.site.as_deref().map_or(Ok(()), check_site)
    }

    /// Whether `other` is about the same thing. As the server reads them,
    /// capitals don't tell two apps or two buttons apart.
    pub fn is_same(&self, other: &Self) -> bool {
        let lower = |text: &Option<String>| text.as_ref().map(|text| text.to_lowercase());
        (self.what, &self.site, &self.exactly) == (other.what, &other.site, &other.exactly)
            && lower(&self.app) == lower(&other.app)
            && lower(&self.control) == lower(&other.control)
    }

    /// Whether a “never” about this is one about `asked` too: that, or more.
    /// `*` counts as every app or website here; see [`forbids`].
    fn covers(&self, asked: &Self) -> bool {
        let is = |own: &Option<String>, asked: &Option<String>| {
            let same = |own: &String| asked.as_ref().is_some_and(|it| folded(it) == folded(own));
            own.as_ref().is_none_or(same)
        };
        let site = |own: &String| asked.site.as_ref().is_some_and(|it| is_under(it, own));
        let every_app = self.app.as_deref() == Some(EVERY) && asked.app.is_some();
        (self.what.is_none() || self.what == asked.what)
            && (every_app || is(&self.app, &asked.app))
            && self.site.as_ref().is_none_or(site)
            && is(&self.control, &asked.control)
    }

    fn is_every(&self) -> bool {
        [&self.app, &self.site]
            .iter()
            .any(|it| it.as_deref() == Some(EVERY))
    }

    fn near(&self) -> Near {
        match (&self.app, &self.site) {
            (None, None) => Near::Anywhere,
            _ if self.is_every() => Near::Every,
            _ => Near::Here,
        }
    }

    /// Whether it is about a place, whatever is done there.
    pub fn is_a_place(&self) -> bool {
        self.what.is_none() && self.control.is_none()
    }

    /// Whether it is about pages that come without encryption, where anyone on
    /// the way can be the website.
    pub fn is_unencrypted(&self) -> bool {
        let site = self.site.as_deref();
        site.is_some_and(|site| site.ends_with(UNENCRYPTED))
    }

    /// Whether it is about giving websites files, whichever they are.
    pub fn is_every_file(&self) -> bool {
        self.what == Some(Step::Upload) && self.control.is_none()
    }

    /// What a “Never” to a question about this is about: that button, whatever
    /// is filled in and whatever it does.
    pub fn never(&self) -> Self {
        let mut never = self.clone();
        if never.control.is_some() {
            never.what = None;
            never.exactly = None;
        }
        never
    }

    /// The folder whose files it allows for one website, as the server that uses
    /// the apps words it for the window that opens files, to the letter.
    fn folder(&self) -> Option<String> {
        #[derive(Deserialize)]
        struct Files {
            folder: String,
        }
        let one = |site: &String| site != EVERY && !site.starts_with("*.");
        self.site.as_ref().filter(|site| one(site))?;
        let exactly = self.exactly.as_ref()?;
        let Files { folder } = serde_json::from_str(exactly).ok()?;
        // With anything else in it, all of it is shown.
        let written = serde_json::json!({"folder": folder}).to_string();
        let is_one = self.what == Some(Step::Upload) && folder.ends_with(['/', '\\']);
        (is_one && written == *exactly).then_some(folder)
    }

    /// "publish on github.com", for people, in one line. No name in it can go
    /// on as more than a name. What an app or a page chose comes last, so what
    /// follows has to begin a new line.
    pub fn says(&self) -> String {
        let control = self.control.as_deref();
        let button = control.map(|name| format!("the button {}", quoted(&visible(name))));
        let exactly = |text: &String| format!(", exactly this: {}", visible(text));
        let exactly = self.exactly.as_ref().map_or(String::new(), exactly);
        let app = self.app.as_deref().map(|app| match &self.app_name {
            _ if app == EVERY => "any app without a rule of its own".to_owned(),
            Some(name) => format!("{} ({app})", quoted(name)),
            None => app.to_owned(),
        });
        let site = self.site.as_deref().map(|site| {
            let (site, how) = match site.strip_suffix(UNENCRYPTED) {
                Some(site) => (site, ", without encryption"),
                None => (site, ""),
            };
            match site.strip_prefix("*.") {
                _ if site == EVERY => "any website without a rule of its own".to_owned(),
                Some(host) => format!("every website under {host}{how}"),
                None => format!("{site}{how}"),
            }
        });
        if let (Some(folder), Some(site)) = (self.folder(), &site) {
            let folder = quoted(&visible(&folder));
            return format!("upload files in {folder} to {site}");
        }
        let there = app.map(|app| format!("in {app}"));
        let there = there.or(site.as_ref().map(|site| format!("on {site}")));
        let what = self.what.map(|what| match (what, &self.site) {
            // It is only on web pages, also where an app is named.
            (Step::Keep, None) => format!("{} on websites", what.says()),
            _ => what.says().to_owned(),
        });
        match (what, there, button) {
            (None, Some(there), None) => format!("use {}", &there[3..]),
            (None, Some(there), Some(button)) => format!("use {button} {there}"),
            (Some(what), Some(there), None) => format!("{what} {there}"),
            (Some(what), Some(there), Some(button)) => {
                format!("{what} {there} with {button}{exactly}")
            }
            // Also a rule about what nobody can tell is one, as `forbids` has it.
            (Some(what), None, _) if self.what == Some(Step::Keep) => {
                format!("{what}, unless a closer rule says otherwise")
            }
            (Some(what), None, _) => format!("{what} anywhere"),
            (None, None, _) => "do nothing".into(),
        }
    }
}

/// `name` as rules compare it.
fn folded(name: &str) -> String {
    name.trim().to_lowercase()
}

/// Whether `site` is one that a “never” about `rule` holds for: without a
/// port, on every port.
fn is_under(site: &str, rule: &str) -> bool {
    if rule == EVERY {
        return true;
    }
    let parts = |site: &str| match site.split_once(':') {
        Some((host, port)) => (host.to_owned(), Some(port.to_owned())),
        None => (site.to_owned(), None),
    };
    let ((host, port), (own, on)) = (parts(site), parts(rule));
    let same = match own.strip_prefix('*') {
        Some(end) => host.ends_with(end),
        None => host == own,
    };
    same && (on.is_none() || on == port)
}

/// How close a rule is to a place.
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
enum Near {
    /// It names none.
    Anywhere,
    /// Every app or every website.
    Every,
    /// This very one.
    Here,
}

/// Whether both are on the same port. A rule without one says never on every
/// port, but is a page's own only on the usual one.
fn on_one_port(own: &About, asked: &About) -> bool {
    let port = |about: &About| {
        let site = about.site.as_deref()?;
        site.split_once(':').map(|(_, port)| port.to_owned())
    };
    port(own) == port(asked)
}

/// How close a rule about `keep` is to the place of `asked`, if it holds there.
/// One for every website is about each on every port, as in thirdhand.
fn keeps(own: &About, asked: &About) -> Option<Near> {
    let is_one = own.what == Some(Step::Keep) && own.control.is_none() && own.covers(asked);
    let near = own.near();
    (is_one && (near != Near::Here || on_one_port(own, asked))).then_some(near)
}

/// Whether `rules`, all of one layer, say never to what `asked` is about, as
/// far as it says so. `*` is every place without a rule of its own about the
/// same step, except for a button: no rule about the place lifts that.
///
/// A never without a place holds everywhere, also where a closer rule allows
/// the same step. The server lets the closer one count there. This is for tools
/// that aren't told the rules, when PurePoint answers for a person who chose
/// never to be asked: in doubt, it says no.
///
/// `keep` was `unclear` once. So a never about that holds for it too, unless a
/// rule about `keep` is as close or closer. One for a button always holds.
pub fn forbids(rules: &[Rule], asked: &About) -> bool {
    if says_never(rules.iter(), asked) {
        return true;
    }
    if asked.what != Some(Step::Keep) {
        return false;
    }
    let lifted = rules.iter().filter_map(|it| keeps(&it.about, asked)).max();
    let before = About {
        what: Some(Step::Unclear),
        ..asked.clone()
    };
    let holds = |rule: &&Rule| rule.about.control.is_some() || Some(rule.about.near()) > lifted;
    says_never(rules.iter().filter(holds), &before)
}

fn says_never<'r>(rules: impl Iterator<Item = &'r Rule> + Clone, asked: &About) -> bool {
    let has_its_own = |every: &About| {
        rules.clone().map(|rule| &rule.about).any(|own| {
            let place = About {
                what: None,
                ..own.clone()
            };
            let a_place = own.app.is_some() || own.site.is_some();
            a_place && !own.is_every() && own.control.is_none() && own.what == every.what && {
                place.covers(asked) && on_one_port(own, asked)
            }
        })
    };
    rules.clone().any(|rule| {
        let about = &rule.about;
        rule.answer == Answer::Never
            && about.covers(asked)
            && !(about.is_every() && about.control.is_none() && has_its_own(about))
    })
}

/// One rule, as this computer keeps it and as it goes to the server that uses
/// the apps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerRule"))]
#[serde(deny_unknown_fields)]
pub struct Rule {
    pub answer: Answer,
    pub about: About,
    /// When it ends.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub until: Option<DateTime<Utc>>,
    /// How often it still counts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub times: Option<u32>,
}

impl Rule {
    pub fn new(answer: Answer, about: About) -> Self {
        Self {
            answer,
            about,
            until: None,
            times: None,
        }
    }

    pub fn check(&self) -> Result<(), String> {
        self.about.check()?;
        if self.times == Some(0) {
            return Err("`times` is how often it counts: at least once".into());
        }
        if self.times.is_some() && self.answer != Answer::Allow {
            return Err("`times` goes with what is allowed: what isn't doesn't wear off".into());
        }
        let About {
            what,
            control,
            exactly,
            ..
        } = &self.about;
        match (self.answer, control, exactly) {
            // Its name says too little of what it does.
            (Answer::Allow, Some(_), None) => Err(
                "one button can't be allowed by its name: answer “Always” when an agent asks about it"
                    .into(),
            ),
            (Answer::Allow, Some(_), Some(_)) if what.is_none() => {
                Err("to allow a button, a rule needs `what`".into())
            }
            (Answer::Ask | Answer::Never, _, Some(_)) => {
                Err("`exactly` goes with what is allowed".into())
            }
            _ => Ok(()),
        }
    }

    /// The same, of one that a person wrote themselves.
    pub fn check_written(&self) -> Result<(), String> {
        if self.about.exactly.is_some() {
            return Err("`exactly` only comes from a question that was answered".into());
        }
        self.check()?;
        if self.answer == Answer::Allow && self.about.is_every_file() {
            return Err(EVERY_FILE.into());
        }
        Ok(())
    }

    pub fn has_ended(&self, now: DateTime<Utc>) -> bool {
        self.until.is_some_and(|until| until <= now) || self.times == Some(0)
    }

    /// As the server gets it. What people call the app is not for it.
    pub fn sent(&self, id: &str) -> serde_json::Value {
        let About {
            what,
            app,
            app_name: _,
            site,
            control,
            exactly,
        } = &self.about;
        let mut rule = serde_json::json!({"id": id, "answer": self.answer});
        let mut say = |field: &str, value: Option<serde_json::Value>| {
            if let Some(value) = value {
                rule[field] = value;
            }
        };
        say("what", what.map(|what| what.name().into()));
        say("app", app.clone().map(Into::into));
        say("site", site.clone().map(Into::into));
        say("control", control.clone().map(Into::into));
        say("exactly", exactly.clone().map(Into::into));
        let until = |until: DateTime<Utc>| until.to_rfc3339_opts(chrono::SecondsFormat::Secs, true);
        say("until", self.until.map(|it| until(it).into()));
        say("times", self.times.map(Into::into));
        rule
    }
}

/// The systems whose apps have an ID of their own.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum System {
    Mac,
    Windows,
}

impl System {
    /// This computer's.
    pub fn here() -> Option<Self> {
        match std::env::consts::OS {
            "macos" => Some(Self::Mac),
            "windows" => Some(Self::Windows),
            _ => None,
        }
    }
}

/// The app of a role's rule, which is read on every system.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerApp"))]
#[serde(
    untagged,
    expecting = "`app` is \"*\", or `{mac: <bundle ID>, windows: <key>}`"
)]
pub enum App {
    Every(Every),
    Ids(Ids),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerEvery"))]
pub enum Every {
    #[serde(rename = "*")]
    Every,
}

#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerIds"))]
#[serde(deny_unknown_fields)]
pub struct Ids {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub mac: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub windows: Option<String>,
}

/// One rule in a role's file.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "RoleComputerRule"))]
#[serde(deny_unknown_fields)]
pub struct RoleRule {
    pub answer: Answer,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub what: Option<Step>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub app: Option<App>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub site: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub control: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub until: Option<DateTime<Utc>>,
}

impl RoleRule {
    fn with(&self, app: Option<String>) -> Rule {
        Rule {
            answer: self.answer,
            about: About {
                what: self.what,
                app,
                app_name: None,
                site: self.site.clone(),
                control: self.control.clone(),
                exactly: None,
            },
            until: self.until,
            times: None,
        }
    }

    /// It on `system`, unless it is only about an app of another one.
    pub fn on(&self, system: Option<System>) -> Option<Rule> {
        let app = match (&self.app, system) {
            (None, _) => None,
            (Some(App::Every(Every::Every)), _) => Some(EVERY.to_owned()),
            (Some(App::Ids(ids)), Some(System::Mac)) => Some(ids.mac.clone()?),
            (Some(App::Ids(ids)), Some(System::Windows)) => Some(ids.windows.clone()?),
            (Some(App::Ids(_)), None) => return None,
        };
        Some(self.with(app))
    }

    /// Whether it would allow every file. Such a rule is left out, and the rest
    /// of its role counts.
    fn is_left_out(&self) -> bool {
        self.answer == Answer::Allow && self.what == Some(Step::Upload) && self.control.is_none()
    }

    fn check(&self) -> Result<(), String> {
        let ids = match &self.app {
            Some(App::Ids(ids)) => [&ids.mac, &ids.windows].map(Clone::clone),
            Some(App::Every(_)) => [Some(EVERY.to_owned()), None],
            None => return self.with(None).check_written(),
        };
        let mut ids = ids.into_iter().flatten().peekable();
        if ids.peek().is_none() {
            return Err("`app` needs an ID: `{mac: <bundle ID>, windows: <key>}`".into());
        }
        ids.try_for_each(|id| self.with(Some(id)).check_written())
    }
}

/// What a role says about the apps on a computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "RoleComputer"))]
#[serde(deny_unknown_fields)]
pub struct Computer {
    /// The most it may do. `None`: what the computer allows.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub level: Option<Trust>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<RoleRule>>", optional))]
    pub rules: Vec<RoleRule>,
}

impl Computer {
    pub(super) fn leave_out(&mut self) {
        self.rules.retain(|rule| !rule.is_left_out());
    }

    pub(super) fn check(&self) -> Result<(), String> {
        if self.rules.len() > MOST_RULES {
            return Err(format!("`rules` are at most {MOST_RULES}"));
        }
        let numbered = self.rules.iter().enumerate();
        // Those are left out next, but count for the number: it is the one in the file.
        for (at, rule) in numbered.filter(|(_, rule)| !rule.is_left_out()) {
            rule.check()
                .map_err(|error| format!("rule {} of `computer`: {error}", at + 1))?;
        }
        Ok(())
    }
}

/// Which rules in the role file `content` are left out, where the first is and
/// what to do instead. `None`: all of them count.
pub fn left_out(content: &str) -> Option<String> {
    let file = serde_yaml_ng::from_str::<super::Role>(content).ok()?;
    let rules = file.computer?.rules;
    let more = rules
        .iter()
        .filter(|it| it.is_left_out())
        .count()
        .checked_sub(1)?;
    let first = serde_yaml_ng::from_str::<ToFirst>(content).err();
    let line = first.and_then(|error| error.location()).map(|it| it.line());
    let line = line.map_or(String::new(), |line| format!("line {line}: "));
    let more = match more {
        0 => String::new(),
        1 => ", like one more".into(),
        more => format!(", like {more} more"),
    };
    Some(format!(
        "{line}{EVERY_FILE}. This rule is left out{more}, and the others count"
    ))
}

/// A role's file, read up to the first rule that is left out: only an error
/// says on which line it is.
#[derive(Deserialize)]
struct ToFirst {
    #[serde(rename = "computer")]
    _computer: Option<RulesToFirst>,
}

#[derive(Deserialize)]
struct RulesToFirst {
    #[serde(default, rename = "rules")]
    _rules: Vec<Counts>,
}

struct Counts;

impl<'de> Deserialize<'de> for Counts {
    fn deserialize<D: serde::Deserializer<'de>>(from: D) -> Result<Self, D::Error> {
        from.deserialize_map(Self)
    }
}

impl<'de> serde::de::Visitor<'de> for Counts {
    type Value = Self;

    fn expecting(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a rule")
    }

    fn visit_map<A: serde::de::MapAccess<'de>>(self, map: A) -> Result<Self, A::Error> {
        let rule = RoleRule::deserialize(serde::de::value::MapAccessDeserializer::new(map))?;
        match rule.is_left_out() {
            true => Err(serde::de::Error::custom(EVERY_FILE)),
            false => Ok(self),
        }
    }
}

/// Which role an agent has, as far as what is kept for it goes.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerWho"))]
#[serde(rename_all = "snake_case", deny_unknown_fields)]
pub enum Who {
    /// It was started without one.
    NoRole,
    /// The same, by another mesh member.
    NoRoleOn { machine: String },
    Role {
        #[serde(deserialize_with = "super::role_name")]
        name: String,
        /// The project its file is in. `None`: it is the machine's.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        project: Option<String>,
        /// The mesh member whose role it is. `None`: this machine.
        #[serde(default, skip_serializing_if = "Option::is_none")]
        #[cfg_attr(feature = "ts", ts(optional))]
        machine: Option<String>,
    },
    /// A role of this name, from when nobody noted whose it is.
    Unknown {
        #[serde(deserialize_with = "super::role_name")]
        name: String,
    },
}

impl Who {
    /// The role `name` of this machine.
    pub fn role_here(name: &str) -> Self {
        Self::Role {
            name: name.to_owned(),
            project: None,
            machine: None,
        }
    }

    /// The name of the role, if it has one.
    pub fn role(&self) -> Option<&str> {
        match self {
            Self::NoRole | Self::NoRoleOn { .. } => None,
            Self::Role { name, .. } | Self::Unknown { name } => Some(name),
        }
    }

    pub fn is_known(&self) -> bool {
        !matches!(self, Self::Unknown { .. })
    }

    /// Whether what is never allowed to `self` counts for `other`. Where it
    /// isn't known whose role it is, the name is enough. An agent without a
    /// role is one wherever it comes from.
    pub fn covers(&self, other: &Self) -> bool {
        self == other
            || (!other.is_known() && self.role() == other.role())
            || (*self == Self::NoRole && other.role().is_none())
    }

    /// The same, as `there` tells it to another machine.
    pub fn told_by(self, there: &str) -> Self {
        match self {
            Self::Role {
                name,
                project,
                machine: None,
            } => Self::Role {
                name,
                project,
                machine: Some(there.to_owned()),
            },
            other => other,
        }
    }

    /// The same, as `here` reads what the machine `from` told. What says
    /// nothing of a machine is `from`'s: never one's own.
    pub fn read_by(self, here: Option<&str>, from: &str) -> Self {
        let is_here = |machine: &str| Some(machine) == here;
        match self {
            Self::NoRole => Self::NoRoleOn {
                machine: from.to_owned(),
            },
            Self::NoRoleOn { machine } if is_here(&machine) => Self::NoRole,
            Self::Role {
                name,
                project,
                machine,
            } => {
                let machine = machine.unwrap_or_else(|| from.to_owned());
                Self::Role {
                    name,
                    project,
                    machine: (!is_here(&machine)).then_some(machine),
                }
            }
            other => other,
        }
    }

    /// The other machine it belongs to, if it does.
    pub fn machine(&self) -> Option<&str> {
        match self {
            Self::NoRoleOn { machine } => Some(machine),
            Self::Role { machine, .. } => machine.as_deref(),
            Self::NoRole | Self::Unknown { .. } => None,
        }
    }
}

/// "an agent as “reviewer” (purepoint)".
impl std::fmt::Display for Who {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let (name, project, machine) = match self {
            Self::NoRole => return f.write_str("an agent without a role"),
            Self::NoRoleOn { .. } => {
                return f.write_str("an agent without a role on another computer");
            }
            Self::Unknown { name } => (name, None, None),
            Self::Role {
                name,
                project,
                machine,
            } => (name, project.as_deref(), machine.as_deref()),
        };
        write!(f, "an agent in the role “{name}”")?;
        let folder = |path: &str| {
            let last = path.rsplit(['/', '\\']).find(|part| !part.is_empty());
            last.unwrap_or(path).replace(hidden, "")
        };
        match (project.map(folder), machine) {
            (Some(project), Some(_)) => write!(f, " of {project} on another computer"),
            (Some(project), None) => write!(f, " of {project}"),
            (None, Some(_)) => f.write_str(" of another computer"),
            (None, None) => Ok(()),
        }
    }
}

/// What one agent's role says about the apps, and of which role it is.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerLink"))]
#[serde(deny_unknown_fields)]
pub struct Link {
    pub who: Who,
    #[serde(default = "full", skip_serializing_if = "is_full")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Trust>", optional))]
    pub level: Trust,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<RoleRule>>", optional))]
    pub rules: Vec<RoleRule>,
    /// How often the person had lowered a role's level here when its agent was
    /// started: each [`Lowered`] after that counts for it.
    #[serde(default, skip_serializing_if = "is_zero")]
    #[cfg_attr(feature = "ts", ts(type = "number", optional))]
    pub as_of: u64,
}

/// The person lowered a role's level here, which counts at once for each agent
/// that has it, or was started by one that does.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Lowered {
    pub who: Who,
    pub level: Trust,
    /// Which time it was, from 1 on.
    pub nth: u64,
}

fn is_zero(times: &u64) -> bool {
    *times == 0
}

fn full() -> Trust {
    Trust::Full
}

fn is_full(trust: &Trust) -> bool {
    *trust == Trust::Full
}

impl Link {
    pub fn new(who: Who, computer: Option<&Computer>) -> Self {
        Self {
            who,
            level: computer.and_then(|it| it.level).unwrap_or(Trust::Full),
            rules: computer.map_or_else(Vec::new, |it| it.rules.clone()),
            as_of: 0,
        }
    }

    /// One that keeps nothing from `who`.
    pub fn free(who: Who) -> Self {
        Self::new(who, None)
    }

    /// Keep it to what the person allows its role by now.
    pub fn hold(&mut self, lowered: &[Lowered]) {
        let since = lowered.iter().filter(|it| it.nth > self.as_of);
        let its = since.filter(|it| it.who.covers(&self.who));
        self.level = its.map(|it| it.level).fold(self.level, Trust::min);
    }

    /// Whether it keeps anything from its agent.
    pub fn limits(&self) -> bool {
        self.level != Trust::Full || !self.rules.is_empty()
    }
}

/// `own`, and then each of `above` once, nearest first.
pub(super) fn chain<'a>(own: Link, above: impl IntoIterator<Item = &'a Link>) -> Vec<Link> {
    let mut chain = vec![own];
    for link in above {
        if !chain[1..].contains(link) {
            chain.push(link.clone());
        }
    }
    chain
}

/// A rule that this computer's daemon keeps.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "KeptComputerRule"))]
#[serde(deny_unknown_fields)]
pub struct KeptRule {
    /// `cr-…`.
    pub id: String,
    pub rule: Rule,
    /// Whom the person said it of, on a card. `None`: every agent here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub said_of: Option<SaidOf>,
}

impl KeptRule {
    /// For whom it counts, for people.
    pub fn whose(&self) -> String {
        match &self.said_of {
            None => "every agent".into(),
            Some(of) if self.rule.answer == Answer::Never => {
                format!("{}, and each it starts", of.who)
            }
            Some(of) => of.says(),
        }
    }
}

/// A rule as this computer shows it to people: every app says the same words.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ShownComputerRule"))]
pub struct ShownRule {
    pub kept: KeptRule,
    /// What it is about: "send in “Mail” (com.apple.mail)". An app or a page
    /// chose the names in it.
    pub about: String,
    /// For whom it counts: "every agent".
    pub whose: String,
}

impl From<KeptRule> for ShownRule {
    fn from(kept: KeptRule) -> Self {
        Self {
            about: kept.rule.about.says(),
            whose: kept.whose(),
            kept,
        }
    }
}

/// A rule in a role's file, as this computer shows it to people.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ShownRoleRule"))]
pub struct ShownRoleRule {
    pub answer: Answer,
    /// What it is about, as in [`ShownRule`].
    pub about: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub until: Option<DateTime<Utc>>,
}

impl From<&RoleRule> for ShownRoleRule {
    fn from(rule: &RoleRule) -> Self {
        let app = match &rule.app {
            None => None,
            Some(App::Every(Every::Every)) => Some(EVERY.to_owned()),
            Some(App::Ids(Ids { mac, windows })) => {
                let here = match System::here() {
                    Some(System::Windows) => windows.as_ref(),
                    _ => mac.as_ref(),
                };
                // Of another system, it still says which app.
                here.or(mac.as_ref()).or(windows.as_ref()).cloned()
            }
        };
        Self {
            answer: rule.answer,
            about: rule.with(app).about.says(),
            until: rule.until,
        }
    }
}

/// A tool of the person's that uses the apps on this computer.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerTool"))]
pub struct ComputerTool {
    pub name: String,
    /// Whether it says that it can be held to the level and the rules. One that
    /// can't decides by itself. `None`: it hasn't been started yet to ask.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    #[cfg_attr(feature = "ts", ts(optional))]
    pub held: Option<bool>,
}

/// The agent that the person answered “Always” or “Never” to.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[cfg_attr(feature = "ts", derive(ts_rs::TS))]
#[cfg_attr(feature = "ts", ts(rename = "ComputerSaidOf"))]
#[serde(deny_unknown_fields)]
pub struct SaidOf {
    pub who: Who,
    /// Who stood above it then, each once.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    #[cfg_attr(feature = "ts", ts(as = "Option<Vec<Who>>", optional))]
    pub above: Vec<Who>,
}

impl SaidOf {
    /// The agent that has `chain`, if it is known whose roles they are.
    pub fn of(chain: &[Link]) -> Option<Self> {
        let (own, links) = chain.split_first()?;
        let mut above: Vec<Who> = Vec::new();
        for link in links {
            if !above.contains(&link.who) {
                above.push(link.who.clone());
            }
        }
        let known = own.who.is_known() && above.iter().all(Who::is_known);
        known.then(|| Self {
            who: own.who.clone(),
            above,
        })
    }

    /// Whether an “Always” said of it counts for the agent that has `chain`:
    /// the same role, and nobody above that wasn't there then.
    pub fn allows(&self, chain: &[Link]) -> bool {
        chain.split_first().is_some_and(|(own, above)| {
            own.who == self.who && above.iter().all(|link| self.above.contains(&link.who))
        })
    }

    /// For whom an “Always” counts, for people.
    pub fn says(&self) -> String {
        let above: Vec<_> = self.above.iter().map(ToString::to_string).collect();
        match above.as_slice() {
            [] => format!("{} that you started yourself", self.who),
            above => format!("{} that you or {} started", self.who, above.join(", or ")),
        }
    }
}
