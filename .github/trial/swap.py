"""The gate test with both answers noted, and "outlived" judged first. The shipped file isn't changed anywhere else."""
p = "crates/pu-engine/src/gate.rs"; s = open(p, encoding="utf8").read()
i = s.index("    async fn given_a_check_that_ends_by_itself_should_kill_what_it_left_running() {"); j = s.index("\n    }\n", i) + 7
new = '''    async fn given_a_check_that_ends_by_itself_should_kill_what_it_left_running() {
        let mut seen = Vec::new();
        for exit in [0, 3] {
            let dir = tempfile::tempdir().unwrap();
            let command = format!("(sleep 2; touch outlived) & echo done; exit {exit}");
            let run = run_check(&command, dir.path(), LONG, &env()).await.unwrap();
            assert_eq!(run.exit_code, Some(exit));
            assert!(!run.stopped);
            // A fork that failed is tried again after a second, and then after longer.
            tokio::time::sleep(Duration::from_secs(20)).await;
            seen.push((dir.path().join("outlived").exists(), run.output.trim().to_owned()));
        }
        println!("SEEN {seen:?}");
        assert!(seen.iter().all(|(outlived, _)| !outlived), "SURVIVED {seen:?}");
        assert!(seen.iter().all(|(_, output)| output == "done"), "ONLY THE OUTPUT {seen:?}");
    }
'''
s = s[:i] + new + s[j:]
open(p, "w", encoding="utf8", newline="\n").write(s)
