//! Screen-state view of an agent's PTY output.
//!
//! Raw PTY bytes are fed through a terminal emulator so callers can ask what
//! is actually on screen (is the input box ready? what text is in it?) instead
//! of guessing from output timing.

use crate::output_buffer::OutputBuffer;

/// What the agent's input box currently holds.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InputBox {
    /// Text typed into the box; wrapped rows are joined with `\n`. When the
    /// box has scrolled, only the rows it shows.
    pub text: String,
    /// Rows of input scrolled out of view above the box (Claude Code's top
    /// border then reads `↑ N more`).
    pub hidden_rows: usize,
    /// Width of the box (its top border), which bounds how much text a
    /// row can hold.
    pub width: usize,
}

impl InputBox {
    pub fn is_empty(&self) -> bool {
        self.hidden_rows == 0 && self.text.trim().is_empty()
    }

    /// How much of `want` (whitespace-squashed chars) this frame proves was
    /// typed correctly, given that earlier frames proved `confirmed`.
    ///
    /// An unscrolled box must show a prefix of `want`. A scrolled box shows
    /// only a window, so it must equal a stretch of `want` that starts no
    /// later than `confirmed`: it then extends the proof without a gap, and
    /// text lost above the window cannot pass unnoticed. `None` means the
    /// frame contradicts `want` (a lost or stray character, a paste
    /// placeholder). Comparing every frame while typing is what lets a
    /// scrolled box be trusted at all.
    ///
    /// Limit: a window that matches `want` at more than one place is taken
    /// at the latest one the proof allows. So text that repeats one stretch
    /// for longer than the box shows (a run of `=` longer than the visible
    /// window, say) cannot prove that a character inside the run was not
    /// lost while it was scrolled out of view. Prose, code and logs do not
    /// repeat that long; an unscrolled box is always checked exactly.
    pub fn confirms(&self, want: &[char], confirmed: usize) -> Option<usize> {
        let seen: Vec<char> = squash(&self.text).chars().collect();
        if self.hidden_rows == 0 {
            return want.starts_with(&seen).then_some(seen.len());
        }
        if seen.is_empty() {
            return None;
        }
        let room = self.hidden_rows * self.width;
        (0..=confirmed.min(want.len().saturating_sub(seen.len())))
            .rev()
            .filter(|&start| start <= room)
            .find(|&start| want[start..].starts_with(&seen))
            .map(|start| start + seen.len())
    }

    /// Whether the box still holds `want` (whitespace-squashed): all of it,
    /// or for a scrolled box, its end below enough hidden rows to hold the
    /// rest. Only for text already proved typed by [`Self::confirms`].
    pub fn shows(&self, want: &str) -> bool {
        let seen = squash(&self.text);
        if self.hidden_rows == 0 {
            return seen == want;
        }
        let room = self.hidden_rows * self.width + seen.chars().count();
        !seen.is_empty() && want.ends_with(&seen) && room >= want.chars().count()
    }
}

/// Drops all whitespace so text that was wrapped or re-flowed by the terminal
/// compares equal to the original.
pub fn squash(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

fn is_prompt_marker(c: char) -> bool {
    c == '>' || c == '❯'
}

fn is_border(row: &str) -> bool {
    let t = row.trim_start();
    t.starts_with('╭') || t.starts_with('╰') || t.starts_with("──") || t.starts_with('─')
}

fn is_top_border(row: &str) -> bool {
    let t = row.trim_start();
    t.starts_with('╭') || t.starts_with('─')
}

/// The rows a top border says scrolled out above, e.g. `─── ↑ 21 more ───`.
fn hidden_rows(row: &str) -> usize {
    if !is_top_border(row) {
        return 0;
    }
    row.split_once('↑')
        .and_then(|(_, rest)| rest.trim_start().split_once(" more"))
        .and_then(|(n, _)| n.trim().parse().ok())
        .unwrap_or(0)
}

/// Strips the box side border and padding from a row.
fn strip_sides(row: &str) -> &str {
    let t = row.trim();
    let t = t.strip_prefix('│').unwrap_or(t);
    let t = t.strip_suffix('│').unwrap_or(t);
    t.trim()
}

/// Finds the input box in a list of screen rows: the last prompt row that is
/// preceded by a top border and followed (after any wrapped rows) by a bottom
/// border. Echoed turns in the transcript also start with `>`, but are never
/// enclosed by borders.
pub fn find_input_box(rows: &[String]) -> Option<InputBox> {
    find_input_box_ending(rows).map(|(found, _)| found)
}

/// [`find_input_box`], with the row of the box's bottom border.
fn find_input_box_ending(rows: &[String]) -> Option<(InputBox, usize)> {
    for start in (0..rows.len()).rev() {
        let first = strip_sides(&rows[start]);
        if start == 0 || !is_top_border(&rows[start - 1]) {
            continue;
        }
        let mut chars = first.chars();
        let hidden_rows = hidden_rows(&rows[start - 1]);
        let first = match chars.next() {
            Some(marker) if is_prompt_marker(marker) => chars.as_str().trim(),
            // The prompt marker scrolled away with the first rows.
            Some(_) if hidden_rows > 0 => first,
            _ => continue,
        };
        let mut lines = vec![first.to_string()];
        let mut end = start + 1;
        while end < rows.len() && !is_border(&rows[end]) {
            lines.push(strip_sides(&rows[end]).to_string());
            end += 1;
        }
        if end >= rows.len() {
            continue; // no bottom border: mid-redraw
        }
        while lines.last().is_some_and(|l| l.is_empty()) {
            lines.pop();
        }
        return Some((
            InputBox {
                text: lines.join("\n"),
                hidden_rows,
                width: rows[start - 1].trim().chars().count(),
            },
            end,
        ));
    }
    None
}

/// Incrementally feeds an [`OutputBuffer`] into a terminal emulator.
pub struct ScreenTracker {
    /// In a cell so the scrollback can be read on demand from `&self`.
    parser: std::cell::RefCell<vt100::Parser>,
    offset: usize,
    rows: u16,
    cols: u16,
    /// Screen rows, dim cells blanked, as of the last sync.
    screen: Vec<String>,
    /// Scrollback then screen rows, built only when the screen alone shows
    /// no whole box (it may reach into scrollback); dropped on every sync.
    history: std::cell::RefCell<Option<Vec<String>>>,
}

/// Screens of scrollback kept, so an input box taller than the terminal
/// (Claude Code's, holding a long prompt) can still be read whole.
const SCROLLBACK_SCREENS: usize = 4;

impl ScreenTracker {
    /// Replays everything currently in `buffer` onto a fresh `rows`×`cols`
    /// screen.
    pub fn new(buffer: &OutputBuffer, rows: u16, cols: u16) -> Self {
        let mut t = Self {
            parser: vt100::Parser::new(rows, cols, rows as usize * SCROLLBACK_SCREENS).into(),
            offset: 0,
            rows,
            cols,
            screen: Vec::new(),
            history: None.into(),
        };
        t.sync(buffer);
        t
    }

    /// Feeds any output written since the last sync.
    pub fn sync(&mut self, buffer: &OutputBuffer) {
        let (mut bytes, mut next, gap) = buffer.read_from(self.offset);
        if self.offset == 0 || gap {
            (bytes, next) = buffer.attach_snapshot();
        }
        let parser = self.parser.get_mut();
        parser.process(&bytes);
        self.offset = next;
        self.screen = Self::rows_without_dim(parser.screen(), self.cols, self.rows);
        *self.history.get_mut() = None;
    }

    pub fn rows(&self) -> Vec<String> {
        self.parser.borrow().screen().rows(0, self.cols).collect()
    }

    /// The scrollback, oldest first, then the screen, read as by
    /// [`Self::rows_without_dim`].
    fn rows_with_scrollback(&self) -> Vec<String> {
        let rows = self.rows as usize;
        let mut parser = self.parser.borrow_mut();
        let screen = parser.screen_mut();
        screen.set_scrollback(usize::MAX);
        let mut above = screen.scrollback();
        let mut lines = Vec::new();
        while above > 0 {
            // Viewed from `above` lines up, the first rows are scrollback.
            screen.set_scrollback(above);
            let take = above.min(rows);
            lines.extend(Self::rows_without_dim(screen, self.cols, take as u16));
            above -= take;
        }
        screen.set_scrollback(0);
        lines.extend(Self::rows_without_dim(screen, self.cols, self.rows));
        lines
    }

    /// The first `count` viewed rows with dim cells blanked. Claude Code
    /// draws a dim placeholder hint (`Try "..."`) in its empty input box,
    /// and that must not read as typed text.
    fn rows_without_dim(screen: &vt100::Screen, cols: u16, count: u16) -> Vec<String> {
        (0..count)
            .map(|r| {
                let mut row = String::new();
                for c in 0..cols {
                    match screen.cell(r, c) {
                        Some(cell) if cell.is_wide_continuation() => {}
                        Some(cell) if cell.has_contents() && !cell.dim() => {
                            row.push_str(cell.contents())
                        }
                        _ => row.push(' '),
                    }
                }
                row
            })
            .collect()
    }

    /// The input box on screen. Its top may have scrolled into scrollback,
    /// but a box that ends there is an old frame, not what is on screen.
    pub fn input_box(&self) -> Option<InputBox> {
        // A box wholly on screen is the last one in the scrollback too.
        if let Some((found, _)) = find_input_box_ending(&self.screen) {
            return Some(found);
        }
        let mut history = self.history.borrow_mut();
        let history = history.get_or_insert_with(|| self.rows_with_scrollback());
        let screen_top = history.len().saturating_sub(self.rows as usize);
        find_input_box_ending(history)
            .filter(|(_, end)| *end >= screen_top)
            .map(|(found, _)| found)
    }

    /// The input box is drawn and empty, so keystrokes will land in it.
    pub fn is_ready(&self) -> bool {
        self.input_box().is_some_and(|b| b.is_empty())
    }

    /// Whether `text` appears on screen outside the input box (an echoed turn).
    pub fn echoes(&self, text: &str) -> bool {
        let rows = self.rows();
        let boxed = self.box_row_range(&rows);
        let outside: String = rows
            .iter()
            .enumerate()
            .filter(|(i, _)| !boxed.contains(i))
            .map(|(_, r)| squash(&strip_echo_marker(r)))
            .collect();
        outside.contains(&squash(text))
    }

    /// True when `text` is too large to expect it fully visible on screen.
    pub fn exceeds_screen(&self, text: &str) -> bool {
        squash(text).chars().count() > (self.rows as usize * self.cols as usize) / 2
    }

    fn box_row_range(&self, rows: &[String]) -> std::ops::Range<usize> {
        let Some(bottom) = (0..rows.len()).rev().find(|&i| {
            let t = rows[i].trim_start();
            t.starts_with('╰') || t.starts_with('─')
        }) else {
            return 0..0;
        };
        let top = (0..bottom)
            .rev()
            .find(|&i| is_top_border(&rows[i]))
            .unwrap_or(bottom);
        top..bottom + 1
    }
}

fn strip_echo_marker(row: &str) -> String {
    let t = row.trim_start();
    match t.chars().next() {
        Some(c) if is_prompt_marker(c) => t[c.len_utf8()..].to_string(),
        _ => row.to_string(),
    }
}

/// Conservative phase classification; an absent box never establishes readiness.
pub fn input_phase(screen: &vt100::Screen) -> &'static str {
    let (height, width) = screen.size();
    let rows: Vec<String> = (0..height)
        .map(|r| {
            (0..width)
                .map(|c| match screen.cell(r, c) {
                    Some(cell) if cell.has_contents() && !cell.dim() => cell.contents().to_string(),
                    _ => " ".to_string(),
                })
                .collect()
        })
        .collect();
    let text = rows.join("\n").to_lowercase();
    if text.contains("esc to cancel")
        || text.contains("do you want to proceed")
        || text.contains("yes, allow")
        || text.contains("trust this folder")
    {
        "dialog"
    } else if let Some(b) = find_input_box(&rows) {
        if b.is_empty() {
            "input_ready"
        } else {
            "has_draft"
        }
    } else {
        "busy"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rows(lines: &[&str]) -> Vec<String> {
        lines.iter().map(|s| s.to_string()).collect()
    }

    #[test]
    fn given_screen_state_should_distinguish_ready_draft_dialog_and_unknown() {
        let buffer = OutputBuffer::new();
        assert_eq!(buffer.input_phase(), "busy");
        buffer.write("────────\r\n❯ \x1b[2mTry this\x1b[22m\r\n────────".as_bytes());
        assert_eq!(buffer.input_phase(), "input_ready");
        buffer.write("\x1b[2;3H\x1b[Kdraft".as_bytes());
        assert_eq!(buffer.input_phase(), "has_draft");
        buffer.write(b"\x1b[5;1HDo you want to proceed? Esc to cancel");
        assert_eq!(buffer.input_phase(), "dialog");
    }

    #[test]
    fn given_empty_box_should_report_empty_input() {
        let r = rows(&["╭────╮", "│ >  │", "╰────╯"]);
        let b = find_input_box(&r).unwrap();
        assert!(b.is_empty());
    }

    #[test]
    fn given_typed_text_should_return_it() {
        let r = rows(&["╭──────╮", "│ > hi │", "╰──────╯"]);
        assert_eq!(find_input_box(&r).unwrap().text, "hi");
    }

    #[test]
    fn given_wrapped_text_should_join_rows() {
        let r = rows(&["╭──────╮", "│ > ab │", "│   cd │", "╰──────╯"]);
        assert_eq!(squash(&find_input_box(&r).unwrap().text), "abcd");
    }

    #[test]
    fn given_echoed_turn_above_box_should_read_only_the_box() {
        let r = rows(&["> old turn", "", "╭──────╮", "│ > x  │", "╰──────╯"]);
        assert_eq!(find_input_box(&r).unwrap().text, "x");
    }

    #[test]
    fn given_rule_style_input_should_be_found() {
        let r = rows(&["────────", "❯ hello", "────────"]);
        assert_eq!(find_input_box(&r).unwrap().text, "hello");
    }

    #[test]
    fn given_box_scrolled_past_its_first_rows_should_read_the_rows_it_shows() {
        // As Claude Code 2.1 draws a prompt taller than its box.
        let r = rows(&[
            "─── ↑ 21 more ────────",
            "  dolor w0169 lorem",
            "  ipsum ENDZ",
            "─────────────────────",
        ]);
        let b = find_input_box(&r).unwrap();
        assert_eq!(b.hidden_rows, 21);
        assert!(!b.is_empty());
        assert!(b.shows("w0168loremipsumdolorw0169loremipsumENDZ"));
        assert!(!b.shows("w0169loremipsumENDZtypo"));
        // 21 hidden rows of 19 columns cannot hold this much more text, so
        // the screen is the tail of a prompt still being typed.
        assert!(!b.shows(&format!("{}dolorw0169loremipsumENDZ", "x".repeat(500))));
    }

    fn frame(text: &str, hidden_rows: usize) -> InputBox {
        InputBox {
            text: text.into(),
            hidden_rows,
            width: 10,
        }
    }

    #[test]
    fn given_unscrolled_frames_should_confirm_only_a_prefix() {
        let want: Vec<char> = "abcdefghij".chars().collect();
        assert_eq!(frame("abc", 0).confirms(&want, 0), Some(3));
        assert_eq!(frame("", 0).confirms(&want, 0), Some(0));
        // A lost character is never a prefix.
        assert_eq!(frame("abd", 0).confirms(&want, 3), None);
        assert_eq!(frame("abcdefghijk", 0).confirms(&want, 3), None);
    }

    #[test]
    fn given_scrolled_window_should_confirm_it_only_when_it_joins_the_proof() {
        let want: Vec<char> = "abcdefghijklmnopqrst".chars().collect();
        // Overlaps the 8 characters already confirmed.
        assert_eq!(frame("fghijkl", 1).confirms(&want, 8), Some(12));
        // Starts just where the proof ends.
        assert_eq!(frame("ijkl", 1).confirms(&want, 8), Some(12));
        // Leaves a gap: what was typed before the window is unproved.
        assert_eq!(frame("mnopqrst", 1).confirms(&want, 8), None);
        // Not a stretch of `want` at all.
        assert_eq!(frame("fgXij", 1).confirms(&want, 8), None);
        // An empty scrolled box shows nothing to join.
        assert_eq!(frame("", 1).confirms(&want, 8), None);
    }

    #[test]
    fn given_text_lost_above_a_scrolled_window_should_never_confirm_the_end() {
        // `c` was lost while the box was scrolling: every later window is a
        // stretch of `want`, but one shifted past the gap.
        let want: Vec<char> = "abcdefghijklmnop".chars().collect();
        let typed = "abdefghijklmnop"; // missing `c`
        let mut confirmed = frame(&typed[..2], 0).confirms(&want, 0).unwrap();
        for end in 3..=typed.len() {
            let window = &typed[end.saturating_sub(4)..end];
            if let Some(k) = frame(window, 1).confirms(&want, confirmed) {
                confirmed = k;
            }
        }
        assert!(confirmed < want.len(), "confirmed {confirmed}");
    }

    #[test]
    fn given_unscrolled_box_should_show_only_the_whole_text() {
        let r = rows(&["────────", "❯ ipsum ENDZ", "────────"]);
        let b = find_input_box(&r).unwrap();
        assert_eq!(b.hidden_rows, 0);
        assert!(b.shows("ipsumENDZ"));
        assert!(!b.shows("loremipsumENDZ"));
    }

    #[test]
    fn given_box_taller_than_the_screen_should_read_it_from_scrollback() {
        // A redraw taller than the terminal pushes the box's top border and
        // first rows into scrollback.
        let buf = OutputBuffer::new();
        let mut frame = String::from("\x1b[2J\x1b[H────────\r\n❯ first\r\n");
        for i in 0..8 {
            frame.push_str(&format!("  row{i}\r\n"));
        }
        frame.push_str("────────\r\nfooter");
        buf.write(frame.as_bytes());
        let mut t = ScreenTracker::new(&buf, 6, 40);
        let b = t.input_box().expect("box found through scrollback");
        assert_eq!(squash(&b.text), "firstrow0row1row2row3row4row5row6row7");

        // A screen without a box (mid-redraw) is not read from the old frame.
        buf.write("\x1b[2J\x1b[Hredrawing...".as_bytes());
        t.sync(&buf);
        assert!(t.input_box().is_none());
    }

    #[test]
    fn given_no_box_should_return_none() {
        assert!(find_input_box(&rows(&["loading hooks..."])).is_none());
    }

    #[test]
    fn given_mid_redraw_without_bottom_border_should_return_none() {
        assert!(find_input_box(&rows(&["╭────╮", "│ > a│"])).is_none());
    }

    #[test]
    fn given_pty_output_should_track_ready_and_echo() {
        let buf = OutputBuffer::new();
        buf.write(b"loading...\r\n");
        let mut t = ScreenTracker::new(&buf, 24, 80);
        assert!(!t.is_ready());
        buf.write(
            "\x1b[2J\x1b[H> full text here\r\n╭────────╮\r\n│ >      │\r\n╰────────╯\r\n"
                .as_bytes(),
        );
        t.sync(&buf);
        assert!(t.is_ready());
        assert!(t.echoes("full text here"));
        assert!(!t.echoes("something else"));
    }

    #[test]
    fn given_dim_placeholder_in_empty_box_should_be_ready() {
        // Claude Code's empty box, as captured from a live agent.
        let buf = OutputBuffer::new();
        buf.write(
            "\x1b[38;2;136;136;136m────────────────────\r\n\x1b[39m❯\u{a0}\x1b[2mTry \"fix typecheck errors\"\r\n\x1b[22m\x1b[38;2;136;136;136m────────────────────\x1b[39m\r\n"
                .as_bytes(),
        );
        let t = ScreenTracker::new(&buf, 24, 80);
        assert!(t.input_box().is_some_and(|b| b.is_empty()));
        assert!(t.is_ready());
    }

    #[test]
    fn given_typed_text_after_placeholder_should_read_typed_text() {
        let buf = OutputBuffer::new();
        buf.write(
            "────────\r\n❯\u{a0}\x1b[2mTry \"x\"\x1b[22m\r\n────────\r\n\x1b[2;3H\x1b[Khello\r\n"
                .as_bytes(),
        );
        let t = ScreenTracker::new(&buf, 24, 80);
        assert_eq!(t.input_box().unwrap().text, "hello");
    }

    // --- ConPTY captures from WIN-1.1 (`spikes/conpty`) ------------------
    //
    // `results/<name>.raw.txt` is the escaped byte stream a real ConPTY sent
    // (120x30), and `fixtures/<name>.txt` is the screen the spike parsed from
    // it. Replaying the bytes must give that screen, and the heuristics read
    // the parsed screen (with its attributes: Claude's placeholder is dim)
    // into the phase the spike recorded (REQ-WINAPP-018).

    macro_rules! conpty_capture {
        ($name:literal) => {
            (
                $name,
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../spikes/conpty/results/",
                    $name,
                    ".raw.txt"
                )),
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../spikes/conpty/fixtures/",
                    $name,
                    ".txt"
                )),
            )
        };
    }

    /// Inverse of the spike's `escape_raw`: `\e \r \n \a \xHH` are escapes,
    /// a real newline follows each `\n`, and any other backslash is literal.
    fn unescape_capture(raw: &str) -> Vec<u8> {
        let raw = raw.replace("\\n\n", "\\n");
        let mut out = Vec::new();
        let mut chars = raw.chars().peekable();
        while let Some(c) = chars.next() {
            let escaped = match (c, chars.peek()) {
                ('\\', Some('e')) => Some(0x1b),
                ('\\', Some('r')) => Some(b'\r'),
                ('\\', Some('n')) => Some(b'\n'),
                ('\\', Some('a')) => Some(0x07),
                _ => None,
            };
            if let Some(byte) = escaped {
                chars.next();
                out.push(byte);
                continue;
            }
            if c == '\\' && chars.peek() == Some(&'x') {
                let hex: String = chars.clone().skip(1).take(2).collect();
                if let Ok(byte) = u8::from_str_radix(&hex, 16)
                    && hex.len() == 2
                {
                    chars.nth(2);
                    out.push(byte);
                    continue;
                }
            }
            let mut utf8 = [0; 4];
            out.extend_from_slice(c.encode_utf8(&mut utf8).as_bytes());
        }
        out
    }

    /// The spike's `screen_text`: rows trimmed, trailing blank rows dropped.
    fn fixture_text(screen: &vt100::Screen) -> String {
        let (_, cols) = screen.size();
        let rows: Vec<String> = screen
            .rows(0, cols)
            .map(|r| r.trim_end().to_string())
            .collect();
        format!("{}\n", rows.join("\n").trim_end_matches('\n'))
    }

    #[test]
    fn given_conpty_captures_should_replay_to_their_fixtures_and_recorded_phases() {
        for ((name, raw, fixture), phase) in [
            (conpty_capture!("pwsh"), "busy"),
            (conpty_capture!("cmd"), "busy"),
            (conpty_capture!("cmd-conpty"), "busy"),
            (conpty_capture!("cmd-passthrough"), "busy"),
            (conpty_capture!("claude"), "input_ready"),
            (conpty_capture!("claude-conpty"), "input_ready"),
            (conpty_capture!("claude-passthrough"), "input_ready"),
            (conpty_capture!("claude-untrusted-dir"), "dialog"),
            // Redacting the user name changed its width, so the relative
            // cursor moves around it land elsewhere: the phase still holds.
            (conpty_capture!("codex"), "dialog"),
            (conpty_capture!("codex-trusted-override"), "busy"),
            (conpty_capture!("codex-conpty"), "busy"),
            (conpty_capture!("codex-passthrough"), "busy"),
        ] {
            let mut parser = vt100::Parser::new(30, 120, 0);
            parser.process(&unescape_capture(raw));
            if name != "codex" {
                assert_eq!(fixture_text(parser.screen()), fixture, "{name}: screen");
            }
            assert_eq!(input_phase(parser.screen()), phase, "{name}: phase");
            // The same bytes through the engine's own buffer and tracker.
            let buffer = OutputBuffer::new();
            buffer.write(&unescape_capture(raw));
            let tracker = ScreenTracker::new(&buffer, 30, 120);
            assert_eq!(tracker.is_ready(), phase == "input_ready", "{name}: ready");
        }
    }

    /// Plain-text fixtures with no attributes to lose: typed text in the
    /// Claude box is a draft, and dialogs and bare prompts are never ready.
    #[test]
    fn given_conpty_screen_fixtures_should_classify_like_the_spike() {
        for (name, fixture, phase) in [
            (
                "claude-typed",
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../spikes/conpty/fixtures/claude-typed.txt"
                )),
                "has_draft",
            ),
            (
                "claude-untrusted-dir",
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../spikes/conpty/fixtures/claude-untrusted-dir.txt"
                )),
                "dialog",
            ),
            (
                "pwsh-resize-after-70x30",
                include_str!(concat!(
                    env!("CARGO_MANIFEST_DIR"),
                    "/../../spikes/conpty/fixtures/pwsh-resize-after-70x30.txt"
                )),
                "busy",
            ),
        ] {
            let mut parser = vt100::Parser::new(30, 120, 0);
            parser.process(fixture.replace('\n', "\r\n").as_bytes());
            assert_eq!(input_phase(parser.screen()), phase, "{name}");
        }
        let typed = include_str!(concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../../spikes/conpty/fixtures/claude-typed.txt"
        ));
        let rows: Vec<String> = typed.lines().map(str::to_owned).collect();
        assert!(!find_input_box(&rows).unwrap().is_empty());
    }
}
