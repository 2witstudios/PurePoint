//! MESH-ISSUE.52 probe (draft only): where a Status call's time goes.
use std::time::Instant;

tokio::task_local! {
    pub static ON: ();
}

pub fn on() -> bool {
    ON.try_with(|_| ()).is_ok()
}

pub fn mark_if(probe: bool, label: &str, since: Instant) {
    let elapsed = since.elapsed();
    if probe && elapsed.as_millis() >= 15 {
        eprintln!("M52 {label} {elapsed:?}");
    }
}

pub fn mark(label: &str, since: Instant) {
    mark_if(on(), label, since);
}
