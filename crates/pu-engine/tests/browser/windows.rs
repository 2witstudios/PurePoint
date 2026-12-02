//! Windows process assertions for the real browser integration suite.

use super::{BrowserOp, Client, Request, Response, TempDir, browser, have_browser, serve};
use std::os::windows::io::{AsRawHandle, FromRawHandle, OwnedHandle};
use std::path::Path;
use std::process::Stdio;
use std::time::Duration;
use windows_sys::Win32::Foundation::{WAIT_OBJECT_0, WAIT_TIMEOUT};
use windows_sys::Win32::System::Threading::{
    OpenProcess, PROCESS_SYNCHRONIZE, WaitForSingleObject,
};

/// Find the browser by its unique user-data-dir, then retain handles to its whole
/// tree. A process handle still refers to the same process after the PID is reused.
pub(super) async fn process_tree(profile: &Path) -> Vec<(u32, OwnedHandle)> {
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
            $queue = [System.Collections.Generic.Queue[uint32]]::new()
            $queue.Enqueue($roots[0].ProcessId)
            $seen = [System.Collections.Generic.HashSet[uint32]]::new()
            while ($queue.Count -gt 0) {
                $id = $queue.Dequeue()
                if (!$seen.Add($id)) { continue }
                $id
                foreach ($child in $processes | Where-Object { $_.ParentProcessId -eq $id }) {
                    $queue.Enqueue($child.ProcessId)
                }
            }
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
    let mut processes = Vec::new();
    for (index, line) in String::from_utf8(output.stdout)
        .unwrap()
        .lines()
        .enumerate()
    {
        let pid: u32 = line.trim().parse().expect("browser process id");
        let process = unsafe { OpenProcess(PROCESS_SYNCHRONIZE, 0, pid) };
        if process.is_null() {
            // Transient renderer processes can exit between the snapshot and OpenProcess.
            assert_ne!(index, 0, "the browser root disappeared");
        } else {
            processes.push((pid, unsafe { OwnedHandle::from_raw_handle(process) }));
        }
    }
    assert!(!processes.is_empty(), "no browser process handles");
    processes
}

pub(super) fn assert_exited(processes: &[(u32, OwnedHandle)], context: &str) {
    for (pid, process) in processes {
        assert_eq!(
            unsafe { WaitForSingleObject(process.as_raw_handle(), 0) },
            WAIT_OBJECT_0,
            "{context}: browser process {pid} is still running"
        );
    }
}

async fn daemon(home: &Path, socket: &Path) -> (tokio::process::Child, Client) {
    let mut child = tokio::process::Command::new(env!("CARGO_BIN_EXE_pu-engine"))
        .arg("--socket")
        .arg(socket)
        .env("HOME", home)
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
    if !have_browser() {
        eprintln!("skipping: no Chromium browser (set PU_BROWSER)");
        return;
    }
    let tmp = TempDir::new().unwrap();
    let home = tmp.path().join("Windows home 測試");
    let project = home.join("project");
    std::fs::create_dir_all(&project).unwrap();
    let root = pu_core::canon::canonicalize(&project).unwrap();
    let root = root.to_str().unwrap();
    let socket = home.join(".pu/daemon.sock");
    let base = home.join(".pu/browser");
    let profile = base
        .join("profiles")
        .join(pu_engine::browser::launch::profile_key(root));
    let page = serve().await;
    let request = browser(root, BrowserOp::Open { url: Some(page) });
    let (mut first, mut client) = daemon(&home, &socket).await;
    let opened = client.call(&request).await;
    assert!(
        matches!(&opened, Response::BrowserTab { tab } if tab.title == "Fixture"),
        "{opened:?}"
    );
    pu_core::private_fs::check_private(&profile).unwrap();
    assert!(!profile.join("DevToolsActivePort").exists());
    let processes = process_tree(&profile).await;
    assert!(processes.len() > 1, "fixture page should have a renderer");
    assert!(processes.iter().all(|(_, handle)| {
        (unsafe { WaitForSingleObject(handle.as_raw_handle(), 0) }) == WAIT_TIMEOUT
    }));

    first.kill().await.unwrap(); // TerminateProcess, with no daemon shutdown handler.
    drop(client);
    let (mut second, mut client) = daemon(&home, &socket).await;
    let reopened = client.call(&request).await;
    assert!(
        matches!(&reopened, Response::BrowserTab { tab } if tab.title == "Fixture"),
        "{reopened:?}"
    );
    assert_exited(&processes, "profile reopened after daemon kill");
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
