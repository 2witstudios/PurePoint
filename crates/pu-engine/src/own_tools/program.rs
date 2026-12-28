//! A program of the person's as a tool (TOOL-3): run once for each call, in
//! the folder the agent works in, for as long as somebody waits for it.

use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

use base64::Engine as _;
use pu_core::protocol::OwnTool;
use pu_core::protocol::own_tools::RUN;
use serde_json::{Map, Value, json};
use tokio::io::{AsyncRead, AsyncReadExt as _, AsyncWriteExt as _};

use super::store::Blank;
use super::{Tasks, clean, lock};
use crate::callers::Registered;
use crate::chat::{AgentStream, end_with_descendants};

/// The most bytes a program may print that are passed on: one picture.
const MOST: usize = 4 * 1024 * 1024;
const MOST_ARGS: usize = 1000;

/// The one tool of the program `tool`.
pub(super) fn tool(tool: &OwnTool) -> Value {
    let guide = tool.guide.as_deref().and_then(about);
    let about = guide.unwrap_or_else(|| format!("Run the program `{}`.", tool.name));
    json!({
        "name": RUN,
        "description": format!(
            "{about}\n\nGives what it prints, and its exit code when it fails. A picture it prints is shown."
        ),
        "inputSchema": {
            "type": "object",
            "properties": {
                "args": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "Its arguments, one in each string. No shell reads them, so nothing needs quoting and `*` or `|` mean nothing.",
                },
                "stdin": {"type": "string", "description": "What it reads from its standard input."},
            },
            "additionalProperties": false,
        },
    })
}

/// What a guide says it is about: its `description` field, or else its first
/// paragraph.
pub(super) fn about(guide: &str) -> Option<String> {
    let guide = guide.trim_start();
    let (fields, body) = match guide.strip_prefix("---\n").map(|it| it.split_once("\n---")) {
        Some(Some((fields, body))) => (Some(fields), body),
        _ => (None, guide),
    };
    let field = fields
        .and_then(|fields| serde_yaml_ng::from_str::<serde_yaml_ng::Value>(fields).ok())
        .and_then(|fields| fields.get("description")?.as_str().map(str::to_owned));
    let paragraph = || {
        let mut lines = body
            .lines()
            .map(str::trim)
            .skip_while(|line| line.is_empty() || line.starts_with(['#', '-']));
        let first: Vec<_> = lines.by_ref().take_while(|line| !line.is_empty()).collect();
        first.join(" ")
    };
    let about = clean::line(&field.unwrap_or_else(paragraph), 1000);
    (!about.is_empty()).then_some(about)
}

/// One run.
pub(super) struct Run {
    pub command: String,
    pub args: Vec<String>,
    pub stdin: Option<String>,
    pub env: Vec<(String, String)>,
    pub folder: PathBuf,
    /// To take out of what it prints.
    pub blank: Blank,
}

/// What a call asks for, or what is wrong with it.
pub(super) fn asked(
    arguments: &Map<String, Value>,
) -> Result<(Vec<String>, Option<String>), String> {
    if let Some(other) = arguments
        .keys()
        .find(|key| !matches!(key.as_str(), "args" | "stdin"))
    {
        return Err(format!(
            "there is no `{other}`: it takes `args` and `stdin`"
        ));
    }
    let args = match arguments.get("args") {
        None | Some(Value::Null) => Vec::new(),
        Some(args) => serde_json::from_value::<Vec<String>>(args.clone())
            .map_err(|_| "`args` is a list of strings".to_owned())?,
    };
    if args.len() > MOST_ARGS || args.iter().any(|arg| arg.contains('\0')) {
        return Err(format!(
            "`args` has more than {MOST_ARGS} of them, or one that no program can be given"
        ));
    }
    let stdin = match arguments.get("stdin") {
        None | Some(Value::Null) => None,
        Some(Value::String(stdin)) => Some(stdin.clone()),
        Some(_) => return Err("`stdin` is a string".into()),
    };
    Ok((args, stdin))
}

/// Run it, and give what it printed as a tool's result. It ends when this is
/// dropped.
pub(super) async fn run(
    run: Run,
    limit: Duration,
    tasks: &Tasks,
    register: impl FnOnce(u32) -> Option<Registered>,
) -> Value {
    let input = match run.stdin {
        Some(_) => AgentStream::Piped,
        None => AgentStream::Null,
    };
    let started = super::spawn(&run.command, &run.args, &run.env, &run.folder, input);
    let (mut child, containment) = match started {
        Ok(started) => started,
        // It names the command, with the values in it.
        Err(why) => return clean::failed(&run.blank.text(&why)),
    };
    let pid = child.id().unwrap_or(0);
    let registered = register(pid);
    let (stdin, output, errors) = (
        child.stdin.take(),
        child.stdout.take().expect("piped"),
        child.stderr.take().expect("piped"),
    );
    let (ask_to_end, mut end) = tokio::sync::oneshot::channel::<()>();
    let (ended, exit) = tokio::sync::oneshot::channel();
    let closing = tasks.closing.clone();
    // Its own task, so that it is ended and waited for however this stops.
    tasks.tracker.spawn(async move {
        tokio::select! {
            status = child.wait() => {
                let _ = ended.send(status);
                // What it left running holds its output open until that is
                // read, or it would seem to end where this ends that.
                tokio::select! {
                    _ = &mut end => {}
                    () = closing.cancelled() => {}
                }
            }
            _ = &mut end => {}
            () = closing.cancelled() => {}
        }
        end_with_descendants(&mut child, pid).await;
        drop((containment, registered));
    });
    let text = run.stdin.unwrap_or_default();
    let feed = async {
        if let Some(mut stdin) = stdin {
            // One that doesn't read it all is no failure.
            let _ = stdin.write_all(text.as_bytes()).await;
            let _ = stdin.shutdown().await;
        }
    };
    let (out, err) = (Mutex::<Printed>::default(), Mutex::<Printed>::default());
    let work = async {
        let printed = async { tokio::join!(all(output, &out), all(errors, &err), feed) };
        tokio::pin!(printed);
        let mut exit = std::pin::pin!(exit);
        tokio::select! {
            _ = &mut printed => (exit.await, true),
            status = &mut exit => {
                // Something it left running may hold its output open.
                let rest = tokio::time::timeout(Duration::from_millis(500), printed).await;
                (status, rest.is_ok())
            }
        }
    };
    let done = tokio::time::timeout(limit, work).await;
    drop(ask_to_end);
    let is_whole = matches!(done, Ok((_, true)));
    let end = match done {
        Err(_) => End::TooLong(limit),
        Ok((Ok(Ok(status)), _)) => status.code().map_or(End::Signal, End::Code),
        Ok(_) => End::Signal,
    };
    let (output, errors) = (
        std::mem::take(&mut *lock(&out)),
        std::mem::take(&mut *lock(&err)),
    );
    said(&output, &errors, end, is_whole, &run.blank)
}

#[derive(Debug, Clone, Copy)]
pub(super) enum End {
    Code(i32),
    Signal,
    TooLong(Duration),
}

/// What came out of a stream, and how much more there was.
#[derive(Debug, Default)]
pub(super) struct Printed {
    pub bytes: Vec<u8>,
    pub more: usize,
}

/// Reads `from` to its end into `printed`, which has what came so far when
/// this is given up.
async fn all(mut from: impl AsyncRead + Unpin, printed: &Mutex<Printed>) {
    let mut some = vec![0; 64 * 1024];
    while let Ok(read @ 1..) = from.read(&mut some).await {
        let mut printed = lock(printed);
        let room = (MOST - printed.bytes.len()).min(read);
        printed.bytes.extend_from_slice(&some[..room]);
        printed.more += read - room;
    }
}

/// `is_whole`: all that it printed was read, to the end.
pub(super) fn said(
    output: &Printed,
    errors: &Printed,
    end: End,
    is_whole: bool,
    blank: &Blank,
) -> Value {
    let mut content = Vec::new();
    let is_whole = is_whole && matches!(end, End::Code(_));
    match picture(&output.bytes) {
        // Half of one is no picture.
        Some(_) if matches!(end, End::TooLong(_)) => {}
        Some(_) if output.more > 0 => {
            content.push(text(
                "It printed a picture that is too large to show.".into(),
            ));
        }
        Some(kind) => content.push(json!({
            "type": "image",
            "mimeType": kind,
            "data": base64::engine::general_purpose::STANDARD.encode(&output.bytes),
        })),
        None => content.extend(readable(output, "", blank, is_whole)),
    }
    content.extend(readable(errors, "It printed as errors:\n", blank, is_whole));
    match end {
        End::Code(0) if content.is_empty() => content.push(text("It printed nothing.".into())),
        End::Code(0) => {}
        End::Code(code) => content.push(text(format!("It failed with exit code {code}."))),
        End::Signal => content.push(text("It was ended by a signal.".into())),
        End::TooLong(limit) => content.push(text(format!(
            "It was stopped: it took longer than {} s.",
            limit.as_secs()
        ))),
    }
    let mut said = json!({"content": content, "isError": !matches!(end, End::Code(0))});
    // Once more, in what the agent gets.
    blank.value(&mut said);
    said
}

fn text(said: String) -> Value {
    json!({"type": "text", "text": said})
}

fn readable(printed: &Printed, before: &str, blank: &Blank, is_whole: bool) -> Option<Value> {
    if printed.bytes.is_empty() {
        return None;
    }
    if printed.bytes.contains(&0) {
        let size = printed.bytes.len() + printed.more;
        return Some(text(format!("{before}[{size} bytes that are not text]")));
    }
    let more = printed.more;
    let said = String::from_utf8_lossy(&printed.bytes);
    // Before it is cut, or part of one could stay.
    let said = match is_whole && more == 0 {
        true => blank.text(&said),
        false => blank.start_of(&said),
    };
    let mut said = clean::text(&said, clean::LONGEST_TEXT);
    if more > 0 {
        said.push_str(&format!("\n[and {more} bytes after that]"));
    }
    (!said.trim().is_empty()).then(|| text(format!("{before}{said}")))
}

/// The type of the picture that `bytes` are, by how they begin.
fn picture(bytes: &[u8]) -> Option<&'static str> {
    match bytes {
        [0x89, b'P', b'N', b'G', b'\r', b'\n', 0x1a, b'\n', ..] => Some("image/png"),
        [0xff, 0xd8, 0xff, ..] => Some("image/jpeg"),
        [b'G', b'I', b'F', b'8', b'7' | b'9', b'a', ..] => Some("image/gif"),
        [
            b'R',
            b'I',
            b'F',
            b'F',
            _,
            _,
            _,
            _,
            b'W',
            b'E',
            b'B',
            b'P',
            ..,
        ] => Some("image/webp"),
        _ => None,
    }
}

/// The folder a program runs in: the caller's, if it is one here.
pub(super) fn folder(named: Option<&str>, home: &Path) -> PathBuf {
    let named = named
        .map(Path::new)
        .filter(|it| it.is_absolute() && it.is_dir());
    named.unwrap_or(home).to_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_a_guide_should_say_what_it_is_about() {
        let skill = "---\nname: x\ndescription: \"Sends mail: fast\"\n---\n# X\n\nMore.";
        assert_eq!(about(skill).unwrap(), "Sends mail: fast");
        assert_eq!(
            about("# Title\n\nFirst line\nof it.\n\nMore").unwrap(),
            "First line of it."
        );
        assert_eq!(about("# Title\n"), None);
    }

    #[test]
    fn given_arguments_should_say_what_is_wrong() {
        let asked = |it: Value| asked(it.as_object().unwrap());
        assert_eq!(
            asked(json!({"args": ["a b"], "stdin": "x"})),
            Ok((vec!["a b".into()], Some("x".into())))
        );
        assert_eq!(asked(json!({})), Ok((vec![], None)));
        for bad in [
            json!({"args": "a"}),
            json!({"args": [1]}),
            json!({"arg": []}),
            json!({"stdin": 1}),
            json!({"args": ["\0"]}),
        ] {
            assert!(asked(bad.clone()).is_err(), "{bad}");
        }
    }

    #[test]
    fn given_what_was_printed_should_show_it_as_it_is() {
        let said = |out: &Printed, err: &Printed, end| said(out, err, end, true, &Blank::default());
        let printed = |bytes: &[u8]| Printed {
            bytes: bytes.to_vec(),
            more: 0,
        };
        let none = Printed::default();
        let shown = said(&printed(b"\x89PNG\r\n\x1a\nxx"), &none, End::Code(0));
        assert_eq!(shown["content"][0]["mimeType"], "image/png");
        assert_eq!(shown["isError"], false);
        let failed = said(&printed(b"out"), &printed(b"bad"), End::Code(3));
        assert_eq!(failed["isError"], true);
        assert_eq!(failed["content"][0]["text"], "out");
        assert_eq!(failed["content"][1]["text"], "It printed as errors:\nbad");
        assert_eq!(failed["content"][2]["text"], "It failed with exit code 3.");
        let binary = said(&printed(b"a\0b"), &none, End::Code(0));
        assert_eq!(binary["content"][0]["text"], "[3 bytes that are not text]");
        assert_eq!(
            said(&none, &none, End::Code(0))["content"][0]["text"],
            "It printed nothing."
        );
    }

    #[test]
    fn given_a_secret_where_it_is_cut_should_leave_no_part_of_it() {
        use pu_core::protocol::Secret;
        let secrets = [("K".to_owned(), Secret::new("sesame-open"))].into();
        let bytes = format!("{}sesame-open", "x".repeat(clean::LONGEST_TEXT - 6)).into_bytes();
        let printed = Printed { bytes, more: 0 };
        let shown = readable(&printed, "", &Blank::of(&secrets), true).unwrap();
        assert!(!shown.to_string().contains("sesame"));
        // Where it stopped reading.
        let bytes = b"so far: sesame".to_vec();
        let printed = Printed { bytes, more: 5 };
        let shown = readable(&printed, "", &Blank::of(&secrets), true).unwrap();
        assert!(!shown.to_string().contains("sesam"), "{shown}");
        // Where it was stopped.
        let bytes = b"so far: sesame".to_vec();
        let printed = Printed { bytes, more: 0 };
        let shown = readable(&printed, "", &Blank::of(&secrets), false).unwrap();
        assert_eq!(shown["text"], "so far: ");
        // One that is whole there, once those before it are told in less.
        let long = format!("sesame{}", "k".repeat(1018));
        let secrets = [("K".to_owned(), Secret::new(&*long))].into();
        let bytes = format!(
            "{}{}{}",
            "x".repeat(512),
            long.repeat(4095),
            "y".repeat(512)
        );
        let bytes = bytes.into_bytes();
        assert_eq!(bytes.len(), MOST);
        let printed = Printed { bytes, more: 1 };
        let shown = readable(&printed, "", &Blank::of(&secrets), true).unwrap();
        assert!(!shown.to_string().contains("kkkk"));
    }

    #[test]
    fn given_a_secret_with_codes_in_it_should_not_put_it_together_again() {
        use pu_core::protocol::Secret;
        let secrets = [("K".to_owned(), Secret::new("sesame-open"))].into();
        let none = Printed::default();
        for printed in [
            "sesa\x1b[1mme-open",
            "sesame\u{202e}-open\x1b[0m",
            "\x1b[7msesame-open",
        ] {
            let bytes = format!("found {printed}").into_bytes();
            let printed = Printed { bytes, more: 0 };
            let told = said(&printed, &none, End::Code(0), true, &Blank::of(&secrets));
            let told = told["content"][0]["text"].as_str().unwrap();
            assert_eq!(told, "found [saved value of K, not shown]");
        }
    }
}
