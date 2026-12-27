use std::io::Read as _;
use std::process::{Child, Command, Stdio};

use super::*;

/// Ends with the test.
struct Sleeps(Child);

impl Sleeps {
    fn new() -> Self {
        let sleep = Command::new("/bin/sleep")
            .arg("30")
            .stdin(Stdio::null())
            .spawn();
        Self(sleep.unwrap())
    }

    fn end(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

impl Drop for Sleeps {
    fn drop(&mut self) {
        self.end();
    }
}

#[test]
fn given_a_program_that_is_not_thirdhands_should_keep_the_secrets() {
    let mut child = Sleeps::new();
    let pid = child.0.id();
    let sleep = Path::new("/bin/sleep");
    let signed = |token: &Token| is_delivered_as(token, IDENTIFIER);
    let why = is_it(pid, sleep, signed).unwrap_err();
    assert!(why.contains("isn't thirdhand's app-store"), "{why}");

    // Signed as it should be, it still has what this process is allowed.
    let why = is_it(pid, sleep, |_| Ok(())).unwrap_err();
    assert!(why.contains("what PurePoint is allowed"), "{why}");

    child.end();
    let why = is_it(pid, sleep, |_| Ok(())).unwrap_err();
    assert!(why.contains("ended"), "{why}");
}

#[test]
fn given_what_was_not_checked_should_write_nothing() {
    let (mut read, write) = std::io::pipe().unwrap();
    let no = || Err("no".to_owned());
    assert_eq!(Secretly(write).give_if(no, "{}"), Err("no".to_owned()));
    let mut got = String::new();
    read.read_to_string(&mut got).unwrap();
    assert_eq!(got, "");

    let (mut read, write) = std::io::pipe().unwrap();
    Secretly(write).give_if(|| Ok(()), r#"{"K":"v"}"#).unwrap();
    read.read_to_string(&mut got).unwrap();
    assert_eq!(got, r#"{"K":"v"}"#);
}

#[test]
fn given_a_child_should_know_its_token_until_it_ends() {
    let mut child = Sleeps::new();
    let pid = child.0.id();
    let token = token_of(pid).unwrap();
    assert_eq!(token_of(pid), Some(token));
    assert_ne!(token_of(std::process::id()), Some(token));
    child.end();
    assert_eq!(token_of(pid), None);
}

/// The whole way, but for the check: `cat` for `app-store`, and a script for
/// the daemon's own program.
#[tokio::test]
async fn given_what_was_checked_should_have_its_secrets_as_descriptor_3() {
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::AsyncReadExt as _;
    let dir = tempfile::tempdir().unwrap();
    let loose = dir.path().join("loose");
    let words = "#!/bin/sh\n[ \"$1 $2 $3\" = 'responsible-exec --or-nothing --' ] || exit 1\nshift 3\nexec \"$@\"\n";
    std::fs::write(&loose, words).unwrap();
    std::fs::set_permissions(&loose, std::fs::Permissions::from_mode(0o700)).unwrap();
    let args = ["/dev/fd/3".to_owned()];
    let started = start(&loose, "/bin/cat", &args, &[], dir.path());
    let ((mut child, _), pipe) = started.unwrap();
    // Longer than a pipe holds.
    let secrets = format!(r#"{{"K":"{}"}}"#, "v".repeat(200_000));
    let given = secrets.clone();
    let gives = tokio::task::spawn_blocking(move || pipe.give_if(|| Ok(()), &given));
    let mut got = String::new();
    let mut output = child.stdout.take().unwrap();
    // It ends only once every other copy of the pipe is closed.
    let read = output.read_to_string(&mut got);
    tokio::time::timeout(Duration::from_secs(10), read)
        .await
        .unwrap()
        .unwrap();
    gives.await.unwrap().unwrap();
    assert!(got == secrets, "{} bytes", got.len());
    assert!(child.wait().await.unwrap().success());
}
