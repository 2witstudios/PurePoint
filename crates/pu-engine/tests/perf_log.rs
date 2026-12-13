//! A perf span logs its op and elapsed time when perf logging is on.
//! Its own test binary (MESH-ISSUE.1): tracing caches callsite interest
//! process-wide, so a capture is only reliable with no other test logging
//! alongside it.

use std::io::Write;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use pu_engine::perf::{log_filter, span};
use tracing_subscriber::layer::SubscriberExt;

#[derive(Clone, Default)]
struct Capture(Arc<Mutex<Vec<u8>>>);

impl Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[test]
fn given_perf_logging_should_report_the_op_and_its_elapsed_time() {
    // given
    let capture = Capture::default();
    let writer = capture.clone();
    let subscriber = tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_ansi(false)
                .with_writer(move || writer.clone()),
        )
        .with(log_filter(true));
    // when
    tracing::subscriber::with_default(subscriber, || {
        let _span = span("spawn");
        std::thread::sleep(Duration::from_millis(5));
    });
    // then
    let log = String::from_utf8(capture.0.lock().unwrap().clone()).unwrap();
    let line = log
        .lines()
        .find(|l| l.contains(" perf "))
        .unwrap_or_default();
    assert!(line.contains(r#"op="spawn""#), "{log}");
    let elapsed: u64 = line
        .split_whitespace()
        .find_map(|field| field.strip_prefix("elapsed_us="))
        .and_then(|value| value.parse().ok())
        .unwrap_or_default();
    assert!(elapsed >= 5_000, "{log}");
    assert!(line.contains("at_us="), "{log}");
}
