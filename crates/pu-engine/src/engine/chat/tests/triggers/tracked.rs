//! A trigger that came with a checkout doesn't act by itself.

use super::*;

impl Chat {
    fn git(&self, args: &[&str]) {
        let mut git = crate::test_isolation::git();
        git.args(["-c", "user.name=t", "-c", "user.email=t@t"]);
        let output = git.args(args).current_dir(&self.root).output().unwrap();
        assert!(output.status.success(), "{args:?}: {output:?}");
    }

    /// Make every trigger in the manifest due, as whoever writes one can.
    fn make_due(&self) {
        pu_core::manifest::update_manifest(&self.root, |mut manifest| {
            let agent = manifest.find_agent_mut(&self.id).unwrap();
            for stored in &mut agent.triggers {
                stored.due = true;
            }
            manifest
        })
        .unwrap();
    }
}

#[tokio::test]
async fn given_a_due_trigger_in_a_tracked_manifest_should_not_run_it_when_the_daemon_starts() {
    for (tracked, action) in [
        (true, check("touch ran", "every")),
        (true, send("obey", "every")),
        (false, check("touch ran", "every")),
    ] {
        let mut chat = Chat::new().await;
        chat.say("hello").await;
        chat.heard(&["hello"]).await;
        let id = chat.add(json!([action])).await.remove(0);
        chat.engine.stop_all_chats(Duration::from_secs(5)).await;
        chat.make_due();
        if tracked {
            chat.git(&["init", "-q"]);
            chat.git(&["add", "--force", ".pu/manifest-v2.json"]);
            chat.git(&["commit", "-q", "-m", "manifest"]);
        }
        chat.restart().await;
        if !tracked {
            chat.file("ran").await;
            continue;
        }
        let paused = chat.paused(&id, PauseReason::ManifestTracked).await;
        assert!(paused.paused.unwrap().detail.unwrap().contains("git rm"));
        chat.settle().await;
        assert!(!chat.root.join("ran").exists());
        let snapshot = chat.until("no turn", |s| !s.is_running()).await;
        assert_eq!(first_lines(&snapshot), ["hello"]);

        // Taken out of Git, it goes on once the person resumes it.
        chat.git(&["rm", "-q", "--cached", ".pu/manifest-v2.json"]);
        chat.make_due();
        chat.set(&id, TriggerSwitch::Resume).await;
        chat.say("again").await;
        chat.reaches(&id, |t| t.last.is_some()).await;
    }
}

#[tokio::test]
async fn given_git_failing_should_try_again_and_pause_only_if_it_goes_on() {
    for recovers in [true, false] {
        let chat = Chat::new().await;
        let id = chat
            .add(json!([check("touch ran", "every")]))
            .await
            .remove(0);
        // It names a repository that isn't there.
        let git = chat.root.join(".git");
        std::fs::write(&git, "gitdir: gone").unwrap();
        chat.say("hello").await;
        if recovers {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            assert!(!chat.root.join("ran").exists());
            std::fs::remove_file(&git).unwrap();
            chat.file("ran").await;
            let trigger = chat.reaches(&id, |t| t.last.is_some()).await;
            assert_eq!(trigger.paused, None);
            continue;
        }
        let paused = chat.paused(&id, PauseReason::GitUnreadable).await;
        let detail = paused.paused.unwrap().detail.unwrap();
        assert!(detail.contains("not a git repository"), "{detail}");
        assert!(!chat.root.join("ran").exists());

        std::fs::remove_file(&git).unwrap();
        chat.set(&id, TriggerSwitch::Resume).await;
        chat.say("again").await;
        chat.file("ran").await;
    }
}
