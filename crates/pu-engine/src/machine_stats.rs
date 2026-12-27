//! This machine's load (MESH-LOAD.1, .3): `Request::MachineStats` and the
//! `SubscribeMachineStats` stream.
//!
//! - Sampled on demand, never on a timer: a request (or a subscriber's
//!   3 s tick) samples, and the answer is cached for [`CACHE_FOR`], so any
//!   number of subscribers and callers share one sample.
//! - Nothing runs while nobody asks (MESH-ISSUE.58): each subscription is a
//!   [`Subscription`] guard, and with the last one gone no tick is left to
//!   sample.
//! - CPU and memory come from `sysinfo`, disk from `fs4` (the volume that
//!   holds `~/.pu/worktrees`), the heavy-build count from the lock
//!   `scripts/heavy-build.sh` holds, and the battery from the OS.
//! - Windows has no load average: `load_1m` there is the CPU busy fraction
//!   over [`sysinfo::MINIMUM_CPU_UPDATE_INTERVAL`] (about 200 ms) times the
//!   CPU count, so `load_1m / cpu_count` reads the same on every OS.
//! - A sample is bounded by [`SAMPLE_TIMEOUT`], and at most one host sample
//!   runs at a time ([`Sampler::begin_host`]). One that fails, panics or
//!   runs late is an error, never zeros: a machine that couldn't measure
//!   itself must not look idle.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use pu_core::protocol::MachineStats;

/// How long one sample answers for (shorter in this crate's tests, so a
/// test can wait past it).
pub const CACHE_FOR: Duration = if cfg!(test) {
    Duration::from_millis(200)
} else {
    Duration::from_secs(2)
};
/// How long one whole sample may take before it is an error.
pub const SAMPLE_TIMEOUT: Duration = Duration::from_secs(5);
/// How long `pmset` may take before it is killed.
#[cfg(target_os = "macos")]
const PMSET_TIMEOUT: Duration = Duration::from_secs(2);
/// How often a subscriber gets a snapshot (shorter in this crate's tests).
pub const STREAM_EVERY: Duration = if cfg!(test) {
    Duration::from_millis(100)
} else {
    Duration::from_secs(3)
};

/// The host-wide part of a sample: everything but what the engine knows
/// (its agents, the agent CLIs on its PATH).
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Host {
    pub cpu_count: u32,
    pub load_1m: f64,
    pub mem_total_bytes: u64,
    pub mem_used_bytes: u64,
    pub disk_free_bytes: u64,
    pub disk_total_bytes: u64,
    pub heavy_builds_running: u32,
    pub on_battery: Option<bool>,
}

impl Host {
    /// Within what the numbers can mean: at least one CPU, a finite
    /// non-negative load, used memory and free disk no more than their
    /// totals.
    pub fn bounded(mut self) -> Self {
        self.cpu_count = self.cpu_count.max(1);
        if !self.load_1m.is_finite() || self.load_1m < 0.0 {
            self.load_1m = 0.0;
        }
        self.mem_used_bytes = self.mem_used_bytes.min(self.mem_total_bytes);
        self.disk_free_bytes = self.disk_free_bytes.min(self.disk_total_bytes);
        self.heavy_builds_running = self.heavy_builds_running.min(1);
        self
    }
}

/// Sample the host. Blocking (a short CPU window on Windows, a battery
/// query): run it off the async workers.
pub fn sample_host(worktrees: &Path, heavy_lock: Option<&Path>) -> Host {
    let (cpu_count, load_1m, mem_total_bytes, mem_used_bytes) = cpu_and_memory();
    let (disk_free_bytes, disk_total_bytes) = disk(worktrees);
    Host {
        cpu_count,
        load_1m,
        mem_total_bytes,
        mem_used_bytes,
        disk_free_bytes,
        disk_total_bytes,
        heavy_builds_running: heavy_lock.map_or(0, heavy_builds),
        on_battery: on_battery(),
    }
    .bounded()
}

fn cpu_and_memory() -> (u32, f64, u64, u64) {
    use sysinfo::{CpuRefreshKind, MemoryRefreshKind, RefreshKind, System};
    let system = System::new_with_specifics(
        RefreshKind::nothing()
            .with_cpu(CpuRefreshKind::nothing())
            .with_memory(MemoryRefreshKind::nothing().with_ram()),
    );
    let Ok(mut system) = system else {
        return (0, 0.0, 0, 0);
    };
    let cpu_count = u32::try_from(system.cpus().len()).unwrap_or(u32::MAX);
    let total = system.total_memory();
    // Used is what is not available to a new process (caches it can
    // reclaim count as available), the same on every OS.
    let used = total.saturating_sub(system.available_memory());
    let load = if cfg!(windows) {
        system.refresh_cpu_usage();
        std::thread::sleep(sysinfo::MINIMUM_CPU_UPDATE_INTERVAL);
        system.refresh_cpu_usage();
        f64::from(system.global_cpu_usage()) / 100.0 * f64::from(cpu_count)
    } else {
        System::load_average().map_or(0.0, |load| load.one)
    };
    (cpu_count, load, total, used)
}

/// Free and total bytes on the volume holding `path` (its nearest existing
/// ancestor: a machine with no worktrees yet has no `~/.pu/worktrees`).
/// Both 0 when neither can be read.
pub fn disk(path: &Path) -> (u64, u64) {
    let Some(existing) = path.ancestors().find(|dir| dir.exists()) else {
        return (0, 0);
    };
    match (fs4::available_space(existing), fs4::total_space(existing)) {
        (Ok(free), Ok(total)) => (free, total),
        _ => (0, 0),
    }
}

/// `scripts/heavy-build.sh`'s host lock: `PU_HEAVY_BUILD_LOCK`, as the
/// script reads it, else `~/.pu/heavy-build.lock`.
pub fn heavy_build_lock() -> Option<PathBuf> {
    match std::env::var_os("PU_HEAVY_BUILD_LOCK") {
        Some(path) if !path.is_empty() => Some(PathBuf::from(path)),
        _ => pu_core::paths::global_pu_dir()
            .ok()
            .map(|dir| dir.join("heavy-build.lock")),
    }
}

/// 1 while a heavy build holds `lock` (one runs per host), else 0. The
/// script holds a kernel `flock` on it; a try-lock on a fresh open fails
/// exactly then. A missing file is no build, and nothing is created.
pub fn heavy_builds(lock: &Path) -> u32 {
    let Ok(file) = std::fs::File::open(lock) else {
        return 0;
    };
    match file.try_lock() {
        Ok(()) => {
            let _ = file.unlock();
            0
        }
        Err(std::fs::TryLockError::WouldBlock) => 1,
        Err(std::fs::TryLockError::Error(_)) => 0,
    }
}

/// Whether this machine runs on battery: `None` with no battery, or when
/// it can't be told.
#[cfg(target_os = "macos")]
fn on_battery() -> Option<bool> {
    let mut child = std::process::Command::new("/usr/bin/pmset")
        .args(["-g", "ps"])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .ok()?;
    // Its output is a few lines, well within a pipe's buffer, so it can
    // exit before anything reads it.
    let deadline = Instant::now() + PMSET_TIMEOUT;
    loop {
        match child.try_wait() {
            Ok(Some(_)) => break,
            Ok(None) if Instant::now() < deadline => {
                std::thread::sleep(Duration::from_millis(20));
            }
            _ => {
                let _ = child.kill();
                let _ = child.wait();
                return None;
            }
        }
    }
    let output = child.wait_with_output().ok()?;
    output
        .status
        .success()
        .then(|| pmset_on_battery(&String::from_utf8_lossy(&output.stdout)))
        .flatten()
}

/// `pmset -g ps`: the source it draws from, when it has an internal
/// battery at all (a desktop Mac lists none).
pub fn pmset_on_battery(text: &str) -> Option<bool> {
    if !text.contains("InternalBattery") {
        return None;
    }
    let source = text.lines().next()?;
    if source.contains("'Battery Power'") {
        Some(true)
    } else if source.contains("'AC Power'") {
        Some(false)
    } else {
        None
    }
}

#[cfg(all(unix, not(target_os = "macos")))]
fn on_battery() -> Option<bool> {
    let supplies = std::fs::read_dir("/sys/class/power_supply").ok()?;
    let read = |dir: &Path, name: &str| {
        std::fs::read_to_string(dir.join(name))
            .map(|value| value.trim().to_string())
            .unwrap_or_default()
    };
    let supplies: Vec<PowerSupply> = supplies
        .flatten()
        .map(|entry| {
            let dir = entry.path();
            PowerSupply {
                kind: read(&dir, "type"),
                status: read(&dir, "status"),
                scope: read(&dir, "scope"),
            }
        })
        .collect();
    sysfs_on_battery(&supplies)
}

/// One entry of Linux's `/sys/class/power_supply`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PowerSupply {
    /// `type`: `Mains`, `Battery`, `USB`, …
    pub kind: String,
    /// `status`: `Charging`, `Discharging`, `Full`, …
    pub status: String,
    /// `scope`: `Device` for a peripheral's battery (a wireless mouse or
    /// keyboard), `System` or empty for the machine's own.
    pub scope: String,
}

/// On battery when one of the machine's own batteries is discharging;
/// `None` with none. A peripheral's battery (`scope` `Device`) is not the
/// machine's and is ignored.
pub fn sysfs_on_battery(supplies: &[PowerSupply]) -> Option<bool> {
    let batteries: Vec<&str> = supplies
        .iter()
        .filter(|supply| supply.kind == "Battery" && supply.scope != "Device")
        .map(|supply| supply.status.as_str())
        .collect();
    if batteries.is_empty() {
        return None;
    }
    Some(batteries.contains(&"Discharging"))
}

#[cfg(windows)]
fn on_battery() -> Option<bool> {
    use windows_sys::Win32::System::Power::{GetSystemPowerStatus, SYSTEM_POWER_STATUS};
    // SAFETY: a plain out-parameter struct, zeroed and written by the call.
    let mut status: SYSTEM_POWER_STATUS = unsafe { std::mem::zeroed() };
    // SAFETY: `status` is a valid, writable SYSTEM_POWER_STATUS.
    if unsafe { GetSystemPowerStatus(&mut status) } == 0 {
        return None;
    }
    windows_on_battery(status.ACLineStatus, status.BatteryFlag)
}

/// `GetSystemPowerStatus`: `BatteryFlag` 128 is no battery and 255
/// unknown; `ACLineStatus` 0 is offline (on battery), 1 online.
pub fn windows_on_battery(ac_line_status: u8, battery_flag: u8) -> Option<bool> {
    if battery_flag == 128 || battery_flag == 255 {
        return None;
    }
    match ac_line_status {
        0 => Some(true),
        1 => Some(false),
        _ => None,
    }
}

/// The 2 s cache, and who is subscribed.
#[derive(Debug, Default)]
pub struct Sampler {
    cache: tokio::sync::Mutex<Option<(Instant, MachineStats)>>,
    subscribers: AtomicUsize,
    samples: AtomicU64,
    host_in_flight: AtomicBool,
}

impl Sampler {
    /// The cached sample if it is under [`CACHE_FOR`] old, else a new one
    /// from `sample`, within [`SAMPLE_TIMEOUT`]. Callers that arrive while
    /// one is sampled wait for it rather than sample again. A failed or late
    /// sample is an error and is not cached.
    pub async fn get<F, Fut>(&self, sample: F) -> Result<MachineStats, String>
    where
        F: FnOnce() -> Fut,
        Fut: std::future::Future<Output = Result<MachineStats, String>>,
    {
        let mut cache = self.cache.lock().await;
        if let Some((at, stats)) = cache.as_ref()
            && at.elapsed() < CACHE_FOR
        {
            return Ok(stats.clone());
        }
        self.samples.fetch_add(1, Ordering::Relaxed);
        let stats = tokio::time::timeout(SAMPLE_TIMEOUT, sample())
            .await
            .map_err(|_| format!("sampling took longer than {} s", SAMPLE_TIMEOUT.as_secs()))??;
        *cache = Some((Instant::now(), stats.clone()));
        Ok(stats)
    }

    /// The one host sample's slot, held until the blocking sample ends
    /// (which may be after its caller gave up on it). `None` while an
    /// earlier one still runs: a hung `pmset` or a stalled volume never
    /// leaves more than one blocking thread behind.
    pub fn begin_host(self: &Arc<Self>) -> Option<HostSlot> {
        (!self.host_in_flight.swap(true, Ordering::AcqRel)).then(|| HostSlot {
            sampler: Arc::clone(self),
        })
    }

    /// One subscriber, until the guard drops.
    pub fn subscribe(self: &Arc<Self>) -> Subscription {
        if self.subscribers.fetch_add(1, Ordering::AcqRel) == 0 {
            tracing::info!("machine stats: sampling for a subscriber");
        }
        Subscription {
            sampler: Arc::clone(self),
        }
    }

    /// Subscriptions open now.
    pub fn subscribers(&self) -> usize {
        self.subscribers.load(Ordering::Acquire)
    }

    /// Samples taken so far (each cache miss).
    pub fn samples(&self) -> u64 {
        self.samples.load(Ordering::Relaxed)
    }
}

/// The host sample in flight; dropping it frees the slot.
#[derive(Debug)]
pub struct HostSlot {
    sampler: Arc<Sampler>,
}

impl Drop for HostSlot {
    fn drop(&mut self) {
        self.sampler.host_in_flight.store(false, Ordering::Release);
    }
}

/// An open `SubscribeMachineStats`: dropping it is the subscriber leaving.
#[derive(Debug)]
pub struct Subscription {
    sampler: Arc<Sampler>,
}

impl Drop for Subscription {
    fn drop(&mut self) {
        if self.sampler.subscribers.fetch_sub(1, Ordering::AcqRel) == 1 {
            tracing::info!("machine stats: last subscriber left, sampling stopped");
        }
    }
}

#[cfg(test)]
#[path = "machine_stats_tests.rs"]
mod tests;
