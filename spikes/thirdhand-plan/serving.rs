//! thirdhand's App Store server as it is, on the practice store instead of Apple, for PurePoint's daemon to start.
//! It is copied into thirdhand's own tests, for their brief and their store. Everything in it is made up.

use std::fs::{self, File, OpenOptions};
use std::io::{self, BufRead as _, BufReader, Write, pipe, stdin};
use std::path::PathBuf;
use std::sync::Mutex;

use app_store::mcp::Tools;
use app_store::programs::Programs;
use app_store::wire::{Request, Sent, Wire};
use asc::api::Fake;
use asc::api::store::{OURS, to};
use serde_json::json;

use crate::bench::{Desk, FAST, apple, result, secret};
use crate::uploading::built;

/// The practice store. After each request it writes down what it was told to change and what it holds.
struct Store {
    fake: Mutex<Fake>,
    folder: PathBuf,
}

impl Wire for Store {
    fn send(&self, request: &Request) -> Sent {
        let fake = self.fake.lock().unwrap();
        // Somebody else at work there, when the test says so.
        if fs::remove_file(self.folder.join("meanwhile")).is_ok() {
            // Version 1.1 isn't there before the yes, so in what is: the subtitles that the plan calls empty.
            let mut store = fake.store.borrow_mut();
            let subtitles = store.things.iter_mut().filter(|t| t.kind == "appInfoLocalizations" && t.app == OURS);
            for t in subtitles {
                t.attributes.insert("subtitle".to_owned(), json!("Someone typed this."));
            }
        }
        let sent = fake.send(request);
        fs::write(self.folder.join("writes"), fake.writes().join("\n")).unwrap();
        fs::write(self.folder.join("account"), result(&fake).join("\n")).unwrap();
        sent
    }
}

/// Everything that the server says, in a file too.
struct Said(File, File);

impl Write for Said {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.1.write_all(bytes)?;
        self.0.write_all(bytes)?;
        Ok(bytes.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        self.0.flush()
    }
}

/// `DESK` is a folder for the brief and the records. `HOW` is `card`; `parts`, where PurePoint doesn't say that it
/// can show plans; `long`, a card with texts that are too long for it; or `many`, the same with more to ask than one call can.
#[test]
#[ignore = "PurePoint's daemon starts it, with its answers on number 3"]
fn serves() {
    let (folder, how) = (PathBuf::from(std::env::var("DESK").unwrap()), std::env::var("HOW").unwrap());
    let (desk, fake) = match how.as_str() {
        "many" => (built(), Fake::new()),
        "long" => (long(), apple()),
        _ => (Desk::new(), apple()),
    };
    if how == "many" {
        for n in 0..59 {
            let about = json!({ "name": format!("{n:02}{}", "x".repeat(80)), "isInternalGroup": false,
                "hasAccessToAllBuilds": true });
            fake.store.borrow_mut().add(OURS, "betaGroups", about, json!({ "app": to("apps", OURS) }));
        }
    }
    if !folder.join("brief.toml").exists() {
        let moved = std::process::Command::new("cp").arg("-R").arg(desk.dir.join(".")).arg(&folder).status();
        assert!(moved.unwrap().success());
    }
    let store = Store { fake: Mutex::new(fake), folder: folder.clone() };
    let log = |name: &str| OpenOptions::new().create(true).append(true).open(folder.join(name)).unwrap();
    let said = Said(OpenOptions::new().write(true).open("/dev/fd/3").unwrap(), log("said"));
    let ((theirs, mut heard), mut kept) = (pipe().unwrap(), log("heard"));
    std::thread::spawn(move || {
        for line in stdin().lock().lines() {
            let mut line = line.unwrap();
            if how != "card" && how != "long" {
                assert!(!line.contains("tools/call") || line.contains(PLAN), "{line}");
                line = line.replace(PLAN, "example.com/nothing");
            }
            writeln!(kept, "{line}").unwrap();
            writeln!(heard, "{line}").unwrap();
        }
    });
    let secrets = ["ASC_KEY", "DEMO_NAME", "DEMO_PASSWORD"].map(|n| (n, secret(n).unwrap()));
    let secrets = json!(std::collections::BTreeMap::from(secrets)).to_string();
    let programs = Programs::only_from(folder.clone());
    Tools::new(&secrets, (Some(&store), programs), FAST, &|| 1_000_000_000, Some(folder.join("own/kept")))
        .unwrap()
        .serve(BufReader::new(theirs), said);
}

/// The brief with a new text of several lines that is shown whole, and two descriptions that aren't.
fn long() -> Desk {
    let news = "Search finds words inside your lists.\\n\\nLists can be sorted by date, by name or by hand.\\n\\nThe app \
                starts faster on older phones, and it no longer forgets where you were in a long note.";
    let text = |first: &str, middle: &str, last: &str| format!("{first}\\n\\n{}\\n\\n{last}", middle.repeat(9));
    let english = text(
        "Notes keeps what you write, and finds it again when you need it.",
        "Write a line on the way, sort it into a list in the evening, and tick it off the next day. ",
        "Notes works without a connection. There is no account to make, and nothing leaves your phone.",
    );
    let german = text(
        "Notizen bewahrt, was du schreibst, und findet es wieder, wenn du es brauchst.",
        "Schreib unterwegs eine Zeile, ordne sie am Abend in eine Liste und hake sie am Tag danach ab. ",
        "Notizen geht auch ohne Netz. Du brauchst kein Konto, und nichts verlässt dein Telefon.",
    );
    let brief = Desk::new();
    let path = brief.dir.join("brief.toml");
    let all = fs::read_to_string(&path).unwrap();
    let (before, rest) = all.split_once("description = \"\"\"").unwrap();
    let (_, after) = rest.split_once("\"\"\"").unwrap();
    fs::write(&path, format!("{before}description = \"{english}\"{after}")).unwrap();
    brief.with("Faster search.", news).with("Notizen bewahrt, was du schreibst. Schöne Grüße!", &german)
}

const PLAN: &str = "dev.purepoint/person-only-plan";
