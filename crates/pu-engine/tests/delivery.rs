//! Prompt delivery against a slow-rendering fake Claude TUI: the Python
//! fake in a Unix PTY, or its Node twin in a ConPTY on Windows.

use std::time::Duration;

use pu_engine::delivery::{DeliveryOptions, OtherInput, deliver_prompt, deliver_prompt_watching};
use pu_engine::pty_manager::{AgentHandle, NativePtyHost, SpawnConfig};

const LONG_PROMPT: &str = "Run: pagespace pages read abc123 and follow it exactly. Then report back with a summary of every file you touched.";

struct Fake {
    host: NativePtyHost,
    handle: AgentHandle,
    log: std::path::PathBuf,
    box_log: std::path::PathBuf,
    box_draw_release: std::path::PathBuf,
    _tmp: tempfile::TempDir,
}

async fn spawn_fake(env: &[(&str, &str)]) -> Fake {
    let tmp = tempfile::TempDir::new().unwrap();
    let log = tmp.path().join("submits.jsonl");
    let box_log = tmp.path().join("box.txt");
    let box_draw_release = tmp.path().join("box-draw.release");
    let mut env: Vec<(String, String)> = env
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    env.push(("SUBMIT_LOG".into(), log.display().to_string()));
    env.push(("BOX_LOG".into(), box_log.display().to_string()));
    env.push((
        "BOX_DRAW_RELEASE".into(),
        box_draw_release.display().to_string(),
    ));
    env.push(("PYTHONUNBUFFERED".into(), "1".into()));
    #[cfg(unix)]
    let (command, script) = (
        "python3",
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_tui.py"),
    );
    #[cfg(windows)]
    let (command, script) = (
        "node",
        concat!(env!("CARGO_MANIFEST_DIR"), "/tests/fixtures/fake_tui.mjs"),
    );
    let host = NativePtyHost::new();
    let handle = host
        .spawn(SpawnConfig {
            command: command.into(),
            args: vec![script.into()],
            cwd: tmp.path().display().to_string(),
            env,
            env_remove: vec![],
            cols: 80,
            rows: 24,
            cgroup_procs: None,
            disclaim: false,
            low_priority: false,
        })
        .await
        .unwrap();
    Fake {
        host,
        handle,
        log,
        box_log,
        box_draw_release,
        _tmp: tmp,
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        // The PTY reader is a blocking read; without killing the child the
        // runtime never shuts down.
        #[cfg(unix)]
        unsafe {
            libc::kill(self.handle.pid as i32, libc::SIGKILL)
        };
        #[cfg(windows)]
        self.host.kill_now(&self.handle);
    }
}

impl Fake {
    fn submits(&self) -> Vec<String> {
        std::fs::read_to_string(&self.log)
            .unwrap_or_default()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect()
    }

    /// What the fake's input box holds right now.
    fn input_box(&self) -> String {
        std::fs::read_to_string(&self.box_log).unwrap_or_default()
    }
}

async fn deliver(f: &Fake, text: &str) -> Result<(), String> {
    // Shortened from the production timings to keep the suite fast. On
    // Windows every keystroke's full redraw also goes through conhost, which
    // a machine loaded by other work can stall past 800ms, so the fake runs
    // with the production stall and retry timings there.
    #[cfg(unix)]
    let opts = DeliveryOptions {
        ready_timeout: Duration::from_secs(10),
        type_stall: Duration::from_millis(800),
        submit_retry_after: Duration::from_millis(800),
        submit_timeout: Duration::from_secs(3),
        ..DeliveryOptions::default()
    };
    #[cfg(windows)]
    let opts = DeliveryOptions {
        ready_timeout: Duration::from_secs(10),
        ..DeliveryOptions::default()
    };
    deliver_prompt(
        &f.host,
        &f.handle.pty(),
        &f.handle.output_buffer,
        text,
        &opts,
    )
    .await
    .map_err(|e| e.to_string())
}

async fn settle() {
    tokio::time::sleep(Duration::from_millis(1500)).await;
}

#[tokio::test(flavor = "multi_thread")]
async fn given_agent_still_starting_should_deliver_full_prompt_once() {
    // given
    let f = spawn_fake(&[("READY_DELAY_MS", "1500")]).await;
    // when
    let r = deliver(&f, LONG_PROMPT).await;
    settle().await;
    // then
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![LONG_PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_slow_input_processing_should_not_submit_a_fragment() {
    // given
    let f = spawn_fake(&[("PROCESS_DELAY_MS", "25")]).await;
    // when
    let r = deliver(&f, LONG_PROMPT).await;
    settle().await;
    // then
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![LONG_PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_swallowed_enter_should_still_submit_once() {
    // given
    let f = spawn_fake(&[("SWALLOW_ENTER", "1")]).await;
    // when
    let r = deliver(&f, LONG_PROMPT).await;
    settle().await;
    // then
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![LONG_PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_healthy_agent_should_deliver_full_prompt_once() {
    // given
    let f = spawn_fake(&[]).await;
    // when
    let r = deliver(&f, LONG_PROMPT).await;
    settle().await;
    // then
    assert!(r.is_ok());
    assert_eq!(f.submits(), vec![LONG_PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_input_box_that_never_appears_should_fail_loudly() {
    // given
    let f = spawn_fake(&[("READY_DELAY_MS", "60000")]).await;
    let opts = DeliveryOptions {
        ready_timeout: Duration::from_millis(600),
        ..DeliveryOptions::default()
    };
    // when
    let r = deliver_prompt(
        &f.host,
        &f.handle.pty(),
        &f.handle.output_buffer,
        LONG_PROMPT,
        &opts,
    )
    .await;
    // then
    assert!(
        matches!(r, Err(pu_engine::delivery::DeliveryError::NotReady)),
        "{r:?}"
    );
    assert!(f.submits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn given_enter_that_never_works_should_fail_without_double_submit() {
    // given
    let f = spawn_fake(&[("SWALLOW_ENTER", "99")]).await;
    // when
    let r = deliver(&f, LONG_PROMPT).await;
    // then
    assert!(r.is_err());
    assert!(f.submits().is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn given_keystrokes_that_keep_dropping_should_leave_an_empty_box_and_submit_nothing() {
    // given: typing never matches and Ctrl-U does nothing, so every clear
    // must backspace over the whole attempt, spaces included.
    let f = spawn_fake(&[("DROP_EVERY", "7"), ("IGNORE_CTRL_U", "1")]).await;
    // when
    let r = deliver(&f, LONG_PROMPT).await;
    settle().await;
    // then
    assert!(r.unwrap_err().contains("never fully appeared"));
    assert!(f.submits().is_empty());
    assert_eq!(
        f.input_box(),
        "",
        "a failed delivery must not leave text stacked in the box"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn given_submitted_turn_that_is_not_echoed_should_report_unconfirmed_after_one_submit() {
    // given
    let f = spawn_fake(&[("NO_ECHO", "1")]).await;
    // when
    let r = deliver_prompt(
        &f.host,
        &f.handle.pty(),
        &f.handle.output_buffer,
        LONG_PROMPT,
        &DeliveryOptions {
            ready_timeout: Duration::from_secs(10),
            submit_retry_after: Duration::from_millis(800),
            submit_timeout: Duration::from_secs(2),
            ..DeliveryOptions::default()
        },
    )
    .await;
    settle().await;
    // then: the agent got the turn exactly once, and the error says so.
    assert!(
        matches!(r, Err(pu_engine::delivery::DeliveryError::Unconfirmed)),
        "{r:?}"
    );
    assert_eq!(f.submits(), vec![LONG_PROMPT.to_string()]);
}

#[tokio::test(flavor = "multi_thread")]
async fn given_box_unreadable_after_enter_should_report_unobserved_and_not_retry() {
    // given: Enter lands mid-redraw and the box never comes back into view,
    // so the prompt is still sitting unsubmitted in the agent's input box.
    let f = spawn_fake(&[("BLANK_ON_ENTER", "1")]).await;
    // when
    let r = deliver_prompt(
        &f.host,
        &f.handle.pty(),
        &f.handle.output_buffer,
        LONG_PROMPT,
        &DeliveryOptions {
            ready_timeout: Duration::from_secs(10),
            submit_retry_after: Duration::from_millis(800),
            submit_timeout: Duration::from_secs(2),
            ..DeliveryOptions::default()
        },
    )
    .await;
    settle().await;
    // then: neither reported as delivered nor pressed again blind.
    assert!(
        matches!(r, Err(pu_engine::delivery::DeliveryError::Unobserved)),
        "{r:?}"
    );
    assert!(f.submits().is_empty(), "{:?}", f.submits());
    assert_eq!(f.input_box(), LONG_PROMPT);
}

/// When another writer's input (a person typing, the phone's clear key)
/// reaches the agent relative to a delivery. In every case the fake's
/// `SWALLOW_CLEARS` empties the box after Enter, standing in for its effect.
#[derive(Clone, Copy)]
enum OtherWrite {
    /// Started and landed before delivery began.
    Before,
    /// Started and landed while the fake held back the full prompt redraw.
    During,
    /// Started before delivery began and still not returned when it ends:
    /// its bytes are in, but the writer is paused before marking it landed.
    StillLanding,
}

/// Delivers like the engine does for a screen-aware agent, with the engine's
/// record of another write placed as `other` says.
async fn deliver_watching(
    f: &Fake,
    other: OtherWrite,
) -> Result<(), pu_engine::delivery::DeliveryError> {
    let other_input = OtherInput::default();
    match other {
        OtherWrite::Before => {
            other_input.started();
            other_input.landed();
        }
        OtherWrite::StillLanding => other_input.started(),
        OtherWrite::During => {}
    }
    let opts = DeliveryOptions {
        ready_timeout: Duration::from_secs(10),
        submit_timeout: Duration::from_secs(2),
        ..DeliveryOptions::default()
    };
    let pty = f.handle.pty();
    let delivery = deliver_prompt_watching(
        &f.host,
        &pty,
        &f.handle.output_buffer,
        LONG_PROMPT,
        &opts,
        &other_input,
    );
    let editor = async {
        if !matches!(other, OtherWrite::During) {
            return;
        }
        // The fake logs the full box before drawing it. Delivery cannot send
        // Enter until the redraw is released, so the editor cannot miss the box.
        tokio::time::timeout(Duration::from_secs(10), async {
            while f.input_box() != LONG_PROMPT {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("the fake never reached the gated redraw");
        other_input.started();
        other_input.landed();
        std::fs::write(&f.box_draw_release, []).unwrap();
    };
    let (r, ()) = tokio::join!(delivery, editor);
    r
}

#[tokio::test(flavor = "multi_thread")]
async fn given_box_emptied_by_other_input_should_report_interfered_not_unconfirmed() {
    // given: Enter is swallowed and the box is emptied without a submit,
    // while other input reached the agent during delivery.
    let f = spawn_fake(&[
        ("SWALLOW_ENTER", "1"),
        ("SWALLOW_CLEARS", "1"),
        ("HOLD_DRAW_FOR", LONG_PROMPT),
    ])
    .await;
    // when
    let r = deliver_watching(&f, OtherWrite::During).await;
    settle().await;
    // then: the empty box is not taken as proof the prompt was submitted.
    assert!(
        matches!(r, Err(pu_engine::delivery::DeliveryError::Interfered)),
        "{r:?}"
    );
    assert!(f.submits().is_empty(), "{:?}", f.submits());
}

#[tokio::test(flavor = "multi_thread")]
async fn given_write_still_landing_when_delivery_starts_should_report_interfered() {
    // given: a write began before delivery and its writer has not returned by
    // the verdict, so nothing about it changes during delivery.
    let f = spawn_fake(&[("SWALLOW_ENTER", "1"), ("SWALLOW_CLEARS", "1")]).await;
    // when
    let r = deliver_watching(&f, OtherWrite::StillLanding).await;
    settle().await;
    // then
    assert!(
        matches!(r, Err(pu_engine::delivery::DeliveryError::Interfered)),
        "{r:?}"
    );
    assert!(f.submits().is_empty(), "{:?}", f.submits());
}

#[tokio::test(flavor = "multi_thread")]
async fn given_box_emptied_with_no_other_input_should_stay_unconfirmed() {
    // given: the same screen, and the only other write landed before delivery.
    let f = spawn_fake(&[("SWALLOW_ENTER", "1"), ("SWALLOW_CLEARS", "1")]).await;
    // when
    let r = deliver_watching(&f, OtherWrite::Before).await;
    settle().await;
    // then: an empty box after Enter alone keeps its "probably submitted" meaning.
    assert!(
        matches!(r, Err(pu_engine::delivery::DeliveryError::Unconfirmed)),
        "{r:?}"
    );
}

/// ASCII words of exactly `len` bytes ending in a marker, like a long brief.
#[cfg(unix)]
fn long_prompt(len: usize) -> String {
    let mut text = String::new();
    let mut word = 0;
    while text.len() < len {
        text.push_str(&format!("w{word:04} lorem ipsum dolor "));
        word += 1;
    }
    text.truncate(len - 4);
    text.push_str("ENDZ");
    text
}

/// Waits until the fake has drawn its box and gone quiet, so a timed
/// delivery starts from a ready input box.
#[cfg(unix)]
async fn ready(f: &Fake) {
    tokio::time::timeout(Duration::from_secs(10), async {
        while !f.handle.output_buffer.input_phase().eq("input_ready") {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("the fake never drew its input box");
    tokio::time::sleep(Duration::from_millis(400)).await;
}

// The knobs below exist only in the Unix fake.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_prompt_taller_than_a_scrolling_box_should_deliver_it_once() {
    // given: like Claude Code, the box shows its last 3 rows under `↑ N more`
    let f = spawn_fake(&[("BOX_ROWS", "3"), ("DRAW_PER_READ", "1")]).await;
    let text = long_prompt(1024);
    // when
    let r = deliver(&f, &text).await;
    settle().await;
    // then
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![text]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_ready_box_should_submit_a_4kb_prompt_well_within_a_second() {
    // given
    let f = spawn_fake(&[("BOX_ROWS", "10"), ("DRAW_PER_READ", "1")]).await;
    ready(&f).await;
    let text = long_prompt(4096);
    // when
    let started = std::time::Instant::now();
    let r = deliver(&f, &text).await;
    let elapsed = started.elapsed();
    settle().await;
    // then: PERF-AG-3's budget is 400ms; this bound only has to catch
    // typing at 8 bytes per 6ms (3.5s), on any CI machine.
    assert!(r.is_ok(), "{r:?}");
    assert!(elapsed < Duration::from_millis(1500), "took {elapsed:?}");
    assert_eq!(f.submits(), vec![text]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_busy_tui_that_pastes_large_reads_should_type_without_a_paste_placeholder() {
    // given: each read takes 10ms to render, and a read of more than 300
    // characters becomes `[Pasted text #N]`, as Claude Code does
    let f = spawn_fake(&[
        ("BOX_ROWS", "10"),
        ("DRAW_PER_READ", "1"),
        ("RENDER_DELAY_MS", "10"),
        ("PASTE_THRESHOLD", "300"),
    ])
    .await;
    ready(&f).await;
    let text = long_prompt(4096);
    // when
    let started = std::time::Instant::now();
    let r = deliver(&f, &text).await;
    let elapsed = started.elapsed();
    settle().await;
    // then: the full text, typed on the first attempt (a pasted attempt
    // would stall, clear and retype slowly, taking several seconds)
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![text]);
    assert!(elapsed < Duration::from_millis(2500), "took {elapsed:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_prompt_taller_than_the_terminal_should_deliver_it_once() {
    // given: the box grows past the 24-row terminal, scrolling its top
    // border and first rows into the terminal's scrollback, as Claude Code's
    // does with a 4KB prompt at 120x40
    let f = spawn_fake(&[("DRAW_PER_READ", "1")]).await;
    let text = long_prompt(2048);
    // when
    let r = deliver(&f, &text).await;
    settle().await;
    // then
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![text]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_keystrokes_dropping_under_a_scrolled_box_should_never_submit() {
    // given: the box shows only its last 3 rows, and keystrokes keep dropping
    let f = spawn_fake(&[
        ("BOX_ROWS", "3"),
        ("DRAW_PER_READ", "1"),
        ("DROP_EVERY", "7"),
    ])
    .await;
    let text = long_prompt(1024);
    // when
    let r = deliver(&f, &text).await;
    settle().await;
    // then
    assert!(r.unwrap_err().contains("never fully appeared"));
    assert!(f.submits().is_empty());
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_keystroke_lost_above_a_scrolled_box_should_retype_and_submit_the_whole_prompt() {
    // given: the 5th character is lost, then scrolls out of the 3-row box
    // long before typing ends, so the final screen alone looks correct
    let f = spawn_fake(&[
        ("BOX_ROWS", "3"),
        ("DRAW_PER_READ", "1"),
        ("DROP_ONLY", "5"),
    ])
    .await;
    ready(&f).await;
    let text = long_prompt(1024);
    // when
    let r = deliver(&f, &text).await;
    settle().await;
    // then: never the truncated text
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![text]);
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_tui_slower_to_echo_than_its_spinner_should_type_without_a_paste_placeholder() {
    // given: each read takes 400ms to render while a spinner repaints every
    // 10ms, and a read of more than 300 characters becomes a paste
    let f = spawn_fake(&[
        ("BOX_ROWS", "10"),
        ("DRAW_PER_READ", "1"),
        ("RENDER_DELAY_MS", "400"),
        ("PASTE_THRESHOLD", "300"),
        ("SPINNER_MS", "10"),
    ])
    .await;
    ready(&f).await;
    let text = long_prompt(1024);
    // when
    let started = std::time::Instant::now();
    let r = deliver(&f, &text).await;
    let elapsed = started.elapsed();
    settle().await;
    // then: typed on the first attempt (6 writes of 400ms); a pasted attempt
    // stalls, clears and retypes in smaller writes, taking seconds longer
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![text]);
    assert!(elapsed < Duration::from_secs(8), "took {elapsed:?}");
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn given_a_narrow_scrolling_box_should_type_the_prompt_on_the_first_attempt() {
    // given: a 20-column pane whose box shows 3 rows of 14 characters, far
    // less than one full-size write
    let logs = tempfile::TempDir::new().unwrap();
    let clears = logs.path().join("clears");
    let clears_env = clears.display().to_string();
    let f = spawn_fake(&[
        ("BOX_COLS", "20"),
        ("BOX_ROWS", "3"),
        ("DRAW_PER_READ", "1"),
        ("CLEAR_LOG", &clears_env),
    ])
    .await;
    ready(&f).await;
    let text = long_prompt(1024);
    // when
    let r = deliver(&f, &text).await;
    settle().await;
    // then: delivered without a failed attempt to clear
    assert!(r.is_ok(), "{r:?}");
    assert_eq!(f.submits(), vec![text]);
    assert!(!clears.exists(), "an attempt stalled and was cleared");
}
