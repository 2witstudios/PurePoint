use std::sync::Arc;
use std::time::Duration;

use pu_core::protocol::MachineStats;

use super::*;

fn stats(cpu_count: u32) -> MachineStats {
    MachineStats {
        cpu_count,
        load_1m: 0.5,
        mem_total_bytes: 8,
        mem_used_bytes: 4,
        disk_free_bytes: 1,
        disk_total_bytes: 2,
        agents_running: 0,
        agents_resumable: Some(0),
        agents_ending: Some(0),
        heavy_builds_running: 0,
        on_battery: None,
        agent_clis: Vec::new(),
        os: Some("macos".into()),
        sampled_at: chrono::Utc::now(),
    }
}

#[test]
fn given_this_computer_should_sample_within_bounds() {
    let tmp = tempfile::TempDir::new().unwrap();
    // A worktrees folder that doesn't exist yet reads its nearest ancestor.
    let host = sample_host(&tmp.path().join("not/yet/worktrees"), None);
    assert!(host.cpu_count >= 1, "{host:?}");
    assert!(host.load_1m.is_finite() && host.load_1m >= 0.0, "{host:?}");
    assert!(host.mem_total_bytes > 0, "{host:?}");
    assert!(host.mem_used_bytes <= host.mem_total_bytes, "{host:?}");
    assert!(host.disk_total_bytes > 0, "{host:?}");
    assert!(host.disk_free_bytes <= host.disk_total_bytes, "{host:?}");
    assert_eq!(host.heavy_builds_running, 0);
}

#[test]
fn given_out_of_range_numbers_should_bound_them() {
    let host = Host {
        cpu_count: 0,
        load_1m: f64::NAN,
        mem_total_bytes: 10,
        mem_used_bytes: 11,
        disk_free_bytes: 30,
        disk_total_bytes: 20,
        heavy_builds_running: 4,
        on_battery: Some(true),
    }
    .bounded();
    assert_eq!(
        host,
        Host {
            cpu_count: 1,
            load_1m: 0.0,
            mem_total_bytes: 10,
            mem_used_bytes: 10,
            disk_free_bytes: 20,
            disk_total_bytes: 20,
            heavy_builds_running: 1,
            on_battery: Some(true),
        }
    );
    let negative = Host {
        load_1m: -1.0,
        ..host.clone()
    };
    assert_eq!(negative.bounded().load_1m, 0.0);
}

#[test]
fn given_no_disk_at_all_should_report_zero() {
    assert_eq!(disk(Path::new("")), (0, 0));
}

#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_a_fresh_sample_should_answer_from_the_cache_for_two_seconds() {
    let sampler = Sampler::default();
    let first = sampler.get(|| async { Ok(stats(1)) }).await.unwrap();
    let cached = sampler.get(|| async { Ok(stats(2)) }).await.unwrap();
    assert_eq!(cached, first, "within the cache's life the cache answers");
    assert_eq!(sampler.samples(), 1);
    // The cache ages by the wall clock (Instant), not tokio's paused one.
    std::thread::sleep(CACHE_FOR + Duration::from_millis(50));
    let fresh = sampler.get(|| async { Ok(stats(3)) }).await.unwrap();
    assert_eq!(fresh.cpu_count, 3, "a stale sample is taken again");
    assert_eq!(sampler.samples(), 2);
}

/// Review on #669: a sample that fails or runs late is an error, never an
/// idle-looking machine, and is not cached.
#[tokio::test(flavor = "current_thread", start_paused = true)]
async fn given_a_failed_or_late_sample_should_answer_an_error_and_cache_nothing() {
    let sampler = Sampler::default();
    let failed = sampler.get(|| async { Err("boom".to_string()) }).await;
    assert_eq!(failed, Err("boom".to_string()));
    let late = sampler
        .get(|| async {
            tokio::time::sleep(SAMPLE_TIMEOUT + Duration::from_secs(1)).await;
            Ok(stats(1))
        })
        .await;
    assert!(late.unwrap_err().contains("longer than"));
    let next = sampler.get(|| async { Ok(stats(2)) }).await.unwrap();
    assert_eq!(next.cpu_count, 2, "neither failure was cached");
}

/// Review on #669: one host sample at a time, however many callers gave up
/// on one that hangs.
#[test]
fn given_a_host_sample_in_flight_should_refuse_a_second_until_it_ends() {
    let sampler = Arc::new(Sampler::default());
    let slot = sampler
        .begin_host()
        .expect("the first sample gets the slot");
    assert!(
        sampler.begin_host().is_none(),
        "a second waits for the first"
    );
    drop(slot);
    assert!(sampler.begin_host().is_some(), "free again once it ends");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_callers_at_once_should_share_one_sample() {
    let sampler = Arc::new(Sampler::default());
    let calls = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let ask = |n: u32| {
        let (sampler, calls) = (sampler.clone(), calls.clone());
        tokio::spawn(async move {
            sampler
                .get(|| async move {
                    calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    tokio::time::sleep(Duration::from_millis(50)).await;
                    Ok(stats(n))
                })
                .await
        })
    };
    let (a, b, c) = tokio::join!(ask(1), ask(2), ask(3));
    let (a, b, c) = (
        a.unwrap().unwrap(),
        b.unwrap().unwrap(),
        c.unwrap().unwrap(),
    );
    assert_eq!(calls.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!((a.cpu_count, b.cpu_count), (c.cpu_count, c.cpu_count));
}

#[test]
fn given_subscriptions_should_count_until_each_guard_drops() {
    let sampler = Arc::new(Sampler::default());
    let one = sampler.subscribe();
    let two = sampler.subscribe();
    assert_eq!(sampler.subscribers(), 2);
    drop(one);
    assert_eq!(sampler.subscribers(), 1);
    drop(two);
    assert_eq!(sampler.subscribers(), 0);
}

#[test]
fn given_the_heavy_build_lock_should_count_it_only_while_held() {
    let tmp = tempfile::TempDir::new().unwrap();
    let lock = tmp.path().join("heavy-build.lock");
    assert_eq!(heavy_builds(&lock), 0, "no lock file: no build");
    assert!(!lock.exists(), "reading it creates nothing");
    let holder = std::fs::File::create(&lock).unwrap();
    assert_eq!(heavy_builds(&lock), 0, "a file nobody holds: no build");
    holder.lock().unwrap();
    assert_eq!(heavy_builds(&lock), 1);
    holder.unlock().unwrap();
    assert_eq!(heavy_builds(&lock), 0);
    // The try-lock left nothing held: the script can still take it.
    holder.try_lock().unwrap();
}

#[test]
fn given_pmset_output_should_tell_battery_from_mains_and_no_battery() {
    let laptop_battery = "Now drawing from 'Battery Power'\n -InternalBattery-0 (id=1)\t80%; discharging; 4:10 remaining present: true\n";
    let laptop_mains = "Now drawing from 'AC Power'\n -InternalBattery-0 (id=1)\t100%; charged; 0:00 remaining present: true\n";
    let desktop = "Now drawing from 'AC Power'\n";
    assert_eq!(pmset_on_battery(laptop_battery), Some(true));
    assert_eq!(pmset_on_battery(laptop_mains), Some(false));
    assert_eq!(pmset_on_battery(desktop), None);
}

#[test]
fn given_linux_power_supplies_should_tell_battery_from_mains_and_no_battery() {
    let supply = |kind: &str, status: &str| PowerSupply {
        kind: kind.into(),
        status: status.into(),
        scope: String::new(),
    };
    assert_eq!(
        sysfs_on_battery(&[supply("Mains", ""), supply("Battery", "Discharging")]),
        Some(true)
    );
    assert_eq!(
        sysfs_on_battery(&[supply("Mains", ""), supply("Battery", "Charging")]),
        Some(false)
    );
    assert_eq!(sysfs_on_battery(&[supply("Mains", "")]), None);
    assert_eq!(sysfs_on_battery(&[]), None);
    // A wireless mouse's battery is not the machine's (review on #669).
    let mouse = PowerSupply {
        scope: "Device".into(),
        ..supply("Battery", "Discharging")
    };
    assert_eq!(
        sysfs_on_battery(&[supply("Mains", ""), mouse.clone()]),
        None
    );
    let system = PowerSupply {
        scope: "System".into(),
        ..supply("Battery", "Charging")
    };
    assert_eq!(sysfs_on_battery(&[mouse, system]), Some(false));
}

#[test]
fn given_windows_power_status_should_tell_battery_from_mains_and_no_battery() {
    assert_eq!(windows_on_battery(0, 1), Some(true));
    assert_eq!(windows_on_battery(1, 8), Some(false));
    assert_eq!(windows_on_battery(1, 128), None, "no system battery");
    assert_eq!(windows_on_battery(255, 255), None, "unknown");
}
