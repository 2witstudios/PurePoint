//! Opt-in timing for the daemon perf harness (`tests/perf.rs`).
//!
//! A [`span`] guard logs one `perf` event when it drops: the operation name,
//! how long it ran (`elapsed_us`) and when it ended (`at_us`, Unix
//! microseconds). Events go to the `pu_perf` target at DEBUG, which the daemon
//! prints only when started with `PU_PERF_LOG=1`; otherwise they cost one
//! `Instant::now()` and a disabled-callsite check. Measurement only: nothing
//! here changes what an operation does.

use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tracing_subscriber::filter::{LevelFilter, Targets};

/// The tracing target every perf event uses (pu-core's manifest reads too).
pub const TARGET: &str = "pu_perf";

/// Set to `1` to print perf events on the daemon's stderr.
pub const ENV: &str = "PU_PERF_LOG";

/// Whether the daemon's environment asks for perf events.
pub fn enabled_by_env() -> bool {
    std::env::var_os(ENV).is_some_and(|value| value == "1")
}

/// The daemon's log filter: INFO everywhere, as before, plus perf events
/// when `perf` is set.
pub fn log_filter(perf: bool) -> Targets {
    let filter = Targets::new().with_default(LevelFilter::INFO);
    if perf {
        filter.with_target(TARGET, LevelFilter::DEBUG)
    } else {
        filter
    }
}

/// Times an operation until dropped.
#[must_use = "the span measures until it is dropped"]
pub struct Span {
    op: &'static str,
    start: Instant,
}

/// Starts timing `op`; the event is logged when the guard drops.
pub fn span(op: &'static str) -> Span {
    Span {
        op,
        start: Instant::now(),
    }
}

impl Drop for Span {
    fn drop(&mut self) {
        let op = self.op;
        let elapsed = self.start.elapsed();
        tracing::debug!(
            target: TARGET,
            op,
            elapsed_us = micros(elapsed),
            at_us = unix_micros(),
            "perf"
        );
    }
}

fn micros(duration: Duration) -> u64 {
    u64::try_from(duration.as_micros()).unwrap_or(u64::MAX)
}

/// Wall-clock now in Unix microseconds, comparable across processes.
pub fn unix_micros() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(micros)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;
    use std::sync::{Arc, Mutex};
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

    fn logged_with(perf: bool, work: impl FnOnce()) -> String {
        let capture = Capture::default();
        let writer = capture.clone();
        let subscriber = tracing_subscriber::registry()
            .with(
                tracing_subscriber::fmt::layer()
                    .with_ansi(false)
                    .with_writer(move || writer.clone()),
            )
            .with(log_filter(perf));
        tracing::subscriber::with_default(subscriber, work);
        String::from_utf8(capture.0.lock().unwrap().clone()).unwrap()
    }

    #[test]
    fn given_perf_logging_should_report_the_op_and_its_elapsed_time() {
        // given / when
        let log = logged_with(true, || {
            let _span = span("spawn");
            std::thread::sleep(Duration::from_millis(5));
        });
        // then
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

    #[test]
    fn given_perf_logging_off_should_log_nothing_for_a_span() {
        // given / when
        let log = logged_with(false, || {
            let _span = span("spawn");
        });
        // then
        assert_eq!(log, "");
    }

    #[test]
    fn given_perf_logging_off_should_keep_info_logs() {
        // given / when
        let log = logged_with(false, || tracing::info!("starting pu-engine"));
        // then
        assert!(log.contains("starting pu-engine"), "{log}");
    }
}
