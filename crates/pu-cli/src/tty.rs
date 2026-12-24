//! Terminal input and output that more than one command uses: a prompt that reads a secret
//! without echo, and a QR code drawn as text.

use std::io::{BufRead, IsTerminal, Write};

use crate::error::CliError;

/// Read one line without echo when stdin is a console.
#[cfg(windows)]
pub fn read_secret(prompt: &str) -> Result<String, CliError> {
    use windows_sys::Win32::System::Console::{
        ENABLE_ECHO_INPUT, GetConsoleMode, GetStdHandle, STD_INPUT_HANDLE, SetConsoleMode,
    };
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    // SAFETY: console mode calls on the stdin handle; a pipe just fails.
    let saved = unsafe {
        let input = GetStdHandle(STD_INPUT_HANDLE);
        let mut mode = 0u32;
        (GetConsoleMode(input, &mut mode) != 0
            && SetConsoleMode(input, mode & !ENABLE_ECHO_INPUT) != 0)
            .then_some((input, mode))
    };
    let mut line = String::new();
    let result = std::io::stdin().lock().read_line(&mut line);
    if let Some((input, mode)) = saved {
        // SAFETY: restores the mode read above.
        unsafe { SetConsoleMode(input, mode) };
        eprintln!();
    }
    result?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Read one line without echo when stdin is a terminal.
#[cfg(unix)]
pub fn read_secret(prompt: &str) -> Result<String, CliError> {
    eprint!("{prompt}");
    let _ = std::io::stderr().flush();
    let stdin = std::io::stdin();
    let tty = stdin.is_terminal();
    // SAFETY: termios calls on stdin with a zeroed struct filled by tcgetattr.
    let saved = unsafe {
        let mut t: libc::termios = std::mem::zeroed();
        if tty && libc::tcgetattr(libc::STDIN_FILENO, &mut t) == 0 {
            let saved = t;
            t.c_lflag &= !libc::ECHO;
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &t);
            Some(saved)
        } else {
            None
        }
    };
    let mut line = String::new();
    let result = stdin.lock().read_line(&mut line);
    if let Some(saved) = saved {
        // SAFETY: restores the attributes read above.
        unsafe {
            libc::tcsetattr(libc::STDIN_FILENO, libc::TCSANOW, &saved);
        }
        eprintln!();
    }
    result?;
    Ok(line.trim_end_matches(['\r', '\n']).to_string())
}

/// Ask a yes-or-no question on stderr, no by default. `None` when stdin is no
/// terminal, so nobody can answer.
pub fn confirm(question: &str) -> Result<Option<bool>, CliError> {
    if !std::io::stdin().is_terminal() {
        return Ok(None);
    }
    eprint!("{question} [y/N] ");
    let _ = std::io::stderr().flush();
    let mut line = String::new();
    std::io::stdin().lock().read_line(&mut line)?;
    let answer = line.trim().to_lowercase();
    Ok(Some(matches!(answer.as_str(), "y" | "yes")))
}

/// Render a QR as terminal text: explicit black-on-white so dark themes don't
/// invert it, a 4-module quiet zone, and two modules per character row.
pub fn render_qr(payload: &str) -> Result<(String, usize), CliError> {
    let code = qrcode::QrCode::with_error_correction_level(payload, qrcode::EcLevel::M)
        .map_err(|e| CliError::Other(format!("cannot encode QR: {e}")))?;
    let width = code.width();
    let colors = code.to_colors();
    let quiet = 4usize;
    let size = width + 2 * quiet;
    let dark = |x: usize, y: usize| -> bool {
        if x < quiet || y < quiet || x >= width + quiet || y >= width + quiet {
            return false;
        }
        colors[(y - quiet) * width + (x - quiet)] == qrcode::Color::Dark
    };
    let mut out = String::new();
    let mut y = 0;
    while y < size {
        out.push_str("\x1b[30;107m");
        for x in 0..size {
            let top = dark(x, y);
            let bottom = y + 1 < size && dark(x, y + 1);
            out.push(match (top, bottom) {
                (true, true) => '█',
                (true, false) => '▀',
                (false, true) => '▄',
                (false, false) => ' ',
            });
        }
        out.push_str("\x1b[0m\n");
        y += 2;
    }
    Ok((out, size))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn given_payload_should_render_scannable_sized_black_on_white_qr() {
        let payload = concat!(
            r#"{"type":"mesh-device-invite","version":1,"mesh":"m-0123456789abcdef","via":"6f1c2c1e4a5b4c6d","#,
            r#""addresses":["100.101.102.103:41114","192.168.100.200:41114"],"#,
            r#""root":"0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef","#,
            r#""secret":"AbCdEfGhIjKlMnOpQrStUvWxYz0123456789-_AbCd","expires_at":1790000000}"#
        );
        let (text, size) = render_qr(payload).unwrap();
        assert!(size <= 80, "fits an 80-column terminal: {size}");
        let lines: Vec<&str> = text.lines().collect();
        assert_eq!(lines.len(), size.div_ceil(2));
        assert!(
            lines
                .iter()
                .all(|l| l.starts_with("\x1b[30;107m") && l.ends_with("\x1b[0m"))
        );
        // Quiet zone: the first character row is blank.
        assert!(
            lines[0]
                .trim_start_matches("\x1b[30;107m")
                .starts_with("    ")
        );
    }
}
