"""Makes the test of a process that is gone say its refusal and how long it took, and adds one where somebody else holds a handle to it."""
p = "crates/pu-engine/src/callers/tests.rs"; s = open(p, encoding="utf8").read()
old = '    assert!(refusal(callers.by_process(Some(pid)).await).contains("ended before"));\n'; assert s.count(old) == 1
s = s.replace(old, '''    let since = std::time::Instant::now();
    let said = refusal(callers.by_process(Some(pid)).await);
    println!("GONE {} ms: {said}", since.elapsed().as_millis());
    assert!(said.contains("ended before"));
''')
s += '''
#[cfg(windows)]
#[tokio::test]
async fn trial_gone_but_held() {
    use std::os::windows::io::AsHandle as _;
    for _ in 0..5 {
        let run = waits();
        let pid = run.pid();
        let elsewhere = run.0.as_handle().try_clone_to_owned().unwrap();
        drop(run);
        let since = std::time::Instant::now();
        let said = refusal(Callers::default().by_process(Some(pid)).await);
        println!("STILL-HELD {} ms: {said}", since.elapsed().as_millis());
        drop(elsewhere);
    }
}
'''
open(p, "w", encoding="utf8", newline="\n").write(s)
