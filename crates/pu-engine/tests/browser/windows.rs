//! Windows process assertions for the real browser integration suite.

use super::{BrowserOp, Client, Request, Response, TempDir, browser, browser_test_permit, serve};
use pu_engine::test_isolation;
use std::collections::HashMap;
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use windows_sys::Win32::Foundation::{
    ERROR_INVALID_PARAMETER, FILETIME, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows_sys::Win32::System::Threading::{
    GetProcessTimes, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_SYNCHRONIZE,
    WaitForSingleObject,
};

#[derive(Debug, serde::Deserialize)]
#[serde(rename_all = "PascalCase")]
struct ProcessSnapshot {
    process_id: u32,
    parent_process_id: u32,
    created: u64,
    /// Chromium's `--type=` (renderer, gpu-process, ...); empty for the browser.
    #[serde(default)]
    kind: String,
}

/// The WMI walk emits parents before their children. Windows reuses process IDs,
/// so a reported parent that was created later cannot have launched the child.
fn browser_descendants(snapshot: &[ProcessSnapshot]) -> Vec<&ProcessSnapshot> {
    let (root, descendants) = snapshot.split_first().expect("browser root");
    let mut accepted = HashMap::from([(root.process_id, root.created)]);
    let mut tree = vec![root];
    for process in descendants {
        if let Some(&parent_created) = accepted.get(&process.parent_process_id)
            && process.created >= parent_created
        {
            accepted.insert(process.process_id, process.created);
            tree.push(process);
        }
    }
    tree
}

fn creation_time(handle: &OwnedHandle) -> u64 {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    assert_ne!(
        unsafe {
            GetProcessTimes(
                handle.as_raw_handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        },
        0,
        "{}",
        std::io::Error::last_os_error()
    );
    (u64::from(created.dwHighDateTime) << 32) | u64::from(created.dwLowDateTime)
}

/// Find the browser by its unique user-data-dir, then retain handles to its whole
/// tree. A process handle still refers to the same process after the PID is reused.
pub(super) async fn process_tree(profile: &Path) -> Vec<(u32, OwnedHandle)> {
    process_tree_with_kinds(profile)
        .await
        .into_iter()
        .map(|(pid, _, handle)| (pid, handle))
        .collect()
}

/// [`process_tree`], with each process's Chromium `--type`.
async fn process_tree_with_kinds(profile: &Path) -> Vec<(u32, String, OwnedHandle)> {
    let system = std::env::var_os("SystemRoot").expect("Windows system root");
    let powershell = Path::new(&system).join(r"System32\WindowsPowerShell\v1.0\powershell.exe");
    let output = tokio::process::Command::new(powershell)
        .args([
            "-NoProfile",
            "-NonInteractive",
            "-Command",
            r#"
            $ErrorActionPreference = 'Stop'
            $processes = Get-CimInstance Win32_Process
            $roots = @($processes | Where-Object {
                $_.CommandLine -and $_.CommandLine.Contains('--remote-debugging-io-pipes=') -and
                $_.CommandLine.IndexOf($env:PU_TEST_BROWSER_PROFILE, [StringComparison]::OrdinalIgnoreCase) -ge 0
            })
            if ($roots.Count -ne 1) { throw "Expected one browser, found $($roots.Count)" }
            $byId = @{}
            foreach ($process in $processes) { $byId[[uint32]$process.ProcessId] = $process }
            $queue = [System.Collections.Generic.Queue[uint32]]::new()
            $queue.Enqueue($roots[0].ProcessId)
            $seen = [System.Collections.Generic.HashSet[uint32]]::new()
            $tree = @(
                while ($queue.Count -gt 0) {
                    $id = $queue.Dequeue()
                    if (!$seen.Add($id)) { continue }
                    $process = $byId[$id]
                    @{
                        ProcessId = $id
                        ParentProcessId = $process.ParentProcessId
                        Created = $process.CreationDate.ToFileTimeUtc()
                        Kind = $(if ($process.CommandLine -match '--type=(\S+)') { $Matches[1] } else { 'browser' }) + ' ' + $process.Name
                    }
                    foreach ($child in $processes | Where-Object { $_.ParentProcessId -eq $id }) {
                        $queue.Enqueue($child.ProcessId)
                    }
                }
            )
            ConvertTo-Json -InputObject $tree -Compress
            "#,
        ])
        .env("PU_TEST_BROWSER_PROFILE", pu_core::canon::normalize(profile))
        .kill_on_drop(true)
        .output()
        .await
        .unwrap();
    assert!(
        output.status.success(),
        "{}: {}",
        profile.display(),
        String::from_utf8_lossy(&output.stderr)
    );
    let snapshot: Vec<ProcessSnapshot> = serde_json::from_slice(&output.stdout).unwrap();
    let mut processes = Vec::new();
    for (index, entry) in browser_descendants(&snapshot).into_iter().enumerate() {
        let pid = entry.process_id;
        let raw = unsafe {
            OpenProcess(
                PROCESS_SYNCHRONIZE | PROCESS_QUERY_LIMITED_INFORMATION,
                0,
                pid,
            )
        };
        if raw.is_null() {
            let error = std::io::Error::last_os_error();
            // Transient renderer processes can exit between the snapshot and OpenProcess.
            assert_ne!(
                index, 0,
                "could not retain the browser root {entry:?}: {error}"
            );
            assert_eq!(
                error.raw_os_error(),
                Some(ERROR_INVALID_PARAMETER as i32),
                "could not retain browser process {entry:?}: {error}",
            );
            continue;
        }
        let handle = unsafe { OwnedHandle::from_raw_handle(raw) };
        // CIM timestamps have microsecond precision. A different creation time
        // means the PID was reused between the snapshot and OpenProcess.
        let handle_created = creation_time(&handle);
        if handle_created.abs_diff(entry.created) >= 10 {
            assert_ne!(
                index, 0,
                "the browser root PID was reused: {entry:?}, handle creation time {handle_created}"
            );
            continue;
        }
        processes.push((pid, entry.kind.clone(), handle));
    }
    assert!(!processes.is_empty(), "no browser process handles");
    processes
}

#[test]
fn given_a_reused_parent_pid_should_keep_only_the_new_browser_descendants() {
    let snapshot = [
        (20, 10, 100),
        (21, 20, 90),  // The PID's previous owner was this process's parent.
        (22, 20, 100), // A genuine child can share the parent's timestamp.
        (23, 21, 110), // A descendant of the unrelated process is also excluded.
        (24, 22, 120),
    ]
    .map(|(process_id, parent_process_id, created)| ProcessSnapshot {
        process_id,
        parent_process_id,
        created,
        kind: String::new(),
    });

    let pids: Vec<_> = browser_descendants(&snapshot)
        .into_iter()
        .map(|process| process.process_id)
        .collect();
    assert_eq!(pids, [20, 22, 24]);
}

/// Now, as a Windows FILETIME (100 ns ticks since 1601).
fn filetime_now() -> u64 {
    let since_unix = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    since_unix.as_nanos() as u64 / 100 + 116_444_736_000_000_000
}

/// When an exited process exited, as a FILETIME.
fn exit_time(handle: &OwnedHandle) -> u64 {
    let mut created = FILETIME::default();
    let mut exited = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    assert_ne!(
        unsafe {
            GetProcessTimes(
                handle.as_raw_handle(),
                &mut created,
                &mut exited,
                &mut kernel,
                &mut user,
            )
        },
        0
    );
    (u64::from(exited.dwHighDateTime) << 32) | u64::from(exited.dwLowDateTime)
}

fn ms(ticks: i128) -> i128 {
    ticks / 10_000
}

/// Kill-and-reopen rounds per run: each takes about 1.5 s.
const ROUNDS: usize = 3;

/// How long a killed daemon's browser tree may take to end. The job ends it
/// in well under 100 ms on CI (86 measured rounds, Chrome and Edge); this only
/// bounds the test when one never ends.
const TREE_EXIT_WAIT_MS: u32 = 30_000;

pub(super) fn assert_exited(processes: &[(u32, OwnedHandle)]) {
    for (pid, process) in processes {
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_OBJECT_0,
            "browser process {pid} is still running"
        );
    }
}

async fn daemon(home: &Path, socket: &Path) -> (tokio::process::Child, Client) {
    let mut child = tokio::process::Command::from(test_isolation::program(
        env!("CARGO_BIN_EXE_pu-engine"),
        home,
    ))
    .env("PU_DAEMON_PARENT_PID", std::process::id().to_string())
    // Chrome doesn't start under a profile folder that isn't a user's. The
    // daemon and Git go by HOME, which stays the test's.
    .env(
        "USERPROFILE",
        std::env::var_os("USERPROFILE").expect("a user profile"),
    )
    .arg("--socket")
    .arg(socket)
    .stdin(Stdio::null())
    .kill_on_drop(true)
    .spawn()
    .unwrap();
    let endpoint = pu_transport::Endpoint::for_socket(socket).unwrap();
    let stream = tokio::time::timeout(Duration::from_secs(15), async {
        loop {
            assert!(child.try_wait().unwrap().is_none(), "daemon stopped early");
            if let Ok(stream) = pu_transport::connect(&endpoint).await {
                return stream;
            }
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("daemon started");
    let (reader, writer) = stream.into_split();
    let mut client = Client {
        reader: tokio::io::BufReader::new(reader),
        writer,
    };
    assert!(matches!(
        client.call(&Request::Health).await,
        Response::HealthReport { .. }
    ));
    (child, client)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn given_a_killed_daemon_should_end_the_browser_tree_and_reopen_the_same_private_profile() {
    let Some(_browser_permit) = browser_test_permit().await else {
        eprintln!("skipping: no Chromium browser (set PU_BROWSER)");
        return;
    };
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("Windows home 測試");
    let project = home.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let root = pu_core::canon::canonicalize(&project).unwrap();
    let root = root.to_str().unwrap();
    let socket = home.join(".pu/daemon.sock");
    let base = home.join(".pu/browser");
    let profile = base.join("profile");
    let page = serve().await;
    let request = browser(
        root,
        BrowserOp::Open {
            url: Some(page),
            opener: None,
        },
    );
    for round in 0..ROUNDS {
        let (mut first, mut client) = daemon(&home, &socket).await;
        let opened = client.call(&request).await;
        assert!(
            matches!(&opened, Response::BrowserTab { tab, .. } if tab.title == "Fixture"),
            "{opened:?}"
        );
        pu_core::private_fs::check_private(&profile).unwrap();
        assert!(!profile.join("DevToolsActivePort").exists());
        let mut processes = process_tree_with_kinds(&profile).await;
        // Chromium's transient helpers can exit on their own after the snapshot (MESH-ISSUE.14:
        // asserting every snapshotted process was still running failed the test on CI). The
        // guarantee below is about the tree the kill ends, so keep only what is still running;
        // anything that exits from here on exits before the kill and passes it.
        let browser_pid = processes[0].0;
        processes.retain(|(_, _, handle)| {
            (unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }) == WAIT_TIMEOUT
        });
        assert!(
            processes
                .first()
                .is_some_and(|(pid, _, _)| *pid == browser_pid),
            "the browser {browser_pid} exited before the kill"
        );
        assert!(processes.len() > 1, "fixture page should have a renderer");

        first.kill().await.unwrap(); // TerminateProcess, with no daemon shutdown handler.
        let killed = filetime_now();
        drop(client);
        let (mut second, mut client) = daemon(&home, &socket).await;
        let reopened = client.call(&request).await;
        let answered = filetime_now();
        assert!(
            matches!(&reopened, Response::BrowserTab { tab, .. } if tab.title == "Fixture"),
            "{reopened:?}"
        );
        let new_browser = process_tree(&profile).await;
        let new_started = creation_time(&new_browser[0].1);
        // The guarantee: kill-on-close ends the whole old tree before a new browser
        // starts on its profile. Judged by when each process actually exited (its
        // own exit time), so a slow check cannot fail it and a late exit cannot hide.
        let mut late = Vec::new();
        let header = format!(
            "round {round} ({} old processes): new browser started {} ms after the kill, open answered {} ms after",
            processes.len(),
            ms(i128::from(new_started) - i128::from(killed)),
            ms(i128::from(answered) - i128::from(killed)),
        );
        for (pid, kind, handle) in &processes {
            let exited = unsafe { WaitForSingleObject(handle.as_raw_handle(), TREE_EXIT_WAIT_MS) };
            let mut in_job = 0;
            unsafe {
                windows_sys::Win32::System::JobObjects::IsProcessInJob(
                    handle.as_raw_handle(),
                    std::ptr::null_mut(),
                    &mut in_job,
                )
            };
            let kind = format!("{kind} in_job={in_job}");
            if exited != WAIT_OBJECT_0 {
                late.push(format!(
                    "{pid} {kind}: still running after {TREE_EXIT_WAIT_MS} ms"
                ));
                continue;
            }
            let at = i128::from(exit_time(handle));
            if at > i128::from(new_started) {
                late.push(format!(
                    "{pid} {kind}: exited {} ms after the kill, {} ms after the new browser started",
                    ms(at - i128::from(killed)),
                    ms(at - i128::from(new_started)),
                ));
            }
        }
        assert!(
            late.is_empty(),
            "{header}: the old browser tree outlived the new browser's start on its profile:\n{}",
            late.join("\n")
        );
        assert!(matches!(
            client.call(&Request::Shutdown).await,
            Response::ShuttingDown
        ));
        assert!(
            tokio::time::timeout(Duration::from_secs(10), second.wait())
                .await
                .unwrap()
                .unwrap()
                .success()
        );
    }
}
