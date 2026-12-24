//! What a check prints, as it prints it: only the end is kept, in memory, so
//! no amount of it fills the disk.

use std::collections::VecDeque;
use std::io::{self, PipeReader, PipeWriter, Read};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use super::OUTPUT_KEPT;

/// How long the last of the output may take once the check has ended. Only
/// something that left the check's process group can keep it open longer.
const LAST_WORDS: Duration = Duration::from_secs(1);

pub(super) struct Output {
    end: Arc<Mutex<End>>,
    /// Closed once everything that can write has ended.
    closed: tokio::sync::oneshot::Receiver<()>,
}

#[derive(Default)]
struct End {
    bytes: VecDeque<u8>,
    cut: bool,
}

impl Output {
    /// Start reading, and what the check writes to.
    pub(super) fn capture() -> io::Result<(Self, PipeWriter)> {
        let (reader, writer) = io::pipe()?;
        let end = Arc::new(Mutex::new(End::default()));
        let (open, closed) = tokio::sync::oneshot::channel();
        let kept = Arc::clone(&end);
        std::thread::Builder::new()
            .name("check-output".into())
            .spawn(move || {
                keep_end(reader, &kept);
                drop(open);
            })?;
        Ok((Self { end, closed }, writer))
    }

    /// The end of what the check printed, now that it has ended.
    pub(super) async fn end(self) -> String {
        let _ = tokio::time::timeout(LAST_WORDS, self.closed).await;
        let mut end = lock(&self.end);
        let text = String::from_utf8_lossy(end.bytes.make_contiguous()).into_owned();
        if !end.cut {
            return text;
        }
        let whole_lines = text.split_once('\n').map_or(&*text, |(_, rest)| rest);
        format!("[earlier output left out]\n{whole_lines}")
    }
}

fn lock(end: &Mutex<End>) -> MutexGuard<'_, End> {
    end.lock().unwrap_or_else(|e| e.into_inner())
}

fn keep_end(mut reader: PipeReader, end: &Mutex<End>) {
    let mut chunk = [0; 16 * 1024];
    loop {
        let read = match reader.read(&mut chunk) {
            Ok(0) => return,
            Ok(read) => read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        };
        let mut end = lock(end);
        end.bytes.extend(&chunk[..read]);
        let over = end.bytes.len().saturating_sub(OUTPUT_KEPT);
        if over > 0 {
            end.bytes.drain(..over);
            end.cut = true;
        }
    }
}
