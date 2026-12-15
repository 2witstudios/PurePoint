use super::*;

/// (remote URL, expected key). Every spelling of one repository must give one
/// key; every credential must be gone.
const KEY_CASES: &[(&str, Option<&str>)] = &[
    // The three spellings of one GitHub repository.
    (
        "git@github.com:2witstudios/purepoint.git",
        Some("github.com/2witstudios/purepoint"),
    ),
    (
        "ssh://git@github.com/2witstudios/purepoint.git",
        Some("github.com/2witstudios/purepoint"),
    ),
    (
        "https://github.com/2witstudios/purepoint",
        Some("github.com/2witstudios/purepoint"),
    ),
    // Host case, path case on case-insensitive hosts, trailing slashes, `.git`.
    (
        "https://GitHub.com/2WitStudios/PurePoint.git/",
        Some("github.com/2witstudios/purepoint"),
    ),
    (
        "git@GITLAB.com:Group/Sub/Repo.git",
        Some("gitlab.com/group/sub/repo"),
    ),
    (
        "https://bitbucket.org/Team/Repo",
        Some("bitbucket.org/team/repo"),
    ),
    (
        "https://example.com/Team/Repo.GIT",
        Some("example.com/Team/Repo"),
    ),
    (
        "https://example.com//team//repo//",
        Some("example.com/team/repo"),
    ),
    // Credentials and tokens in userinfo.
    (
        "https://ghp_SECRET@github.com/o/r.git",
        Some("github.com/o/r"),
    ),
    (
        "https://x-access-token:ghs_SECRET@github.com/o/r",
        Some("github.com/o/r"),
    ),
    (
        "https://user:p%40ss@example.com/o/r",
        Some("example.com/o/r"),
    ),
    ("ssh://git:SECRET@example.com/o/r", Some("example.com/o/r")),
    ("git:SECRET@github.com:o/r.git", Some("github.com/o/r")),
    // Tokens in a query or fragment.
    (
        "https://gitlab.example.com/o/r.git?private_token=SECRET",
        Some("gitlab.example.com/o/r"),
    ),
    ("https://example.com/o/r#SECRET", Some("example.com/o/r")),
    // Default and non-default ports.
    ("https://github.com:443/o/r", Some("github.com/o/r")),
    ("ssh://git@github.com:22/o/r.git", Some("github.com/o/r")),
    ("git://example.com:9418/o/r", Some("example.com/o/r")),
    ("http://example.com:80/o/r", Some("example.com/o/r")),
    (
        "ssh://git@example.com:2222/o/r.git",
        Some("example.com:2222/o/r"),
    ),
    ("https://example.com:8443/o/r", Some("example.com:8443/o/r")),
    ("git+ssh://git@example.com/o/r", Some("example.com/o/r")),
    // IPv6 hosts.
    (
        "ssh://git@[2001:DB8::1]:2222/o/r.git",
        Some("[2001:db8::1]:2222/o/r"),
    ),
    ("ssh://git@[::1]/o/r", Some("[::1]/o/r")),
    ("git@[::1]:o/r.git", Some("[::1]/o/r")),
    ("https://[fe80::1]:443/o/r", Some("[fe80::1]/o/r")),
    // scp-like without a user, and a user's home path.
    ("example.com:o/r.git", Some("example.com/o/r")),
    (
        "ssh://host.example/~alice/r.git",
        Some("host.example/~alice/r"),
    ),
    // Local paths and file:// URLs.
    ("/srv/git/repo.git", Some("file:/srv/git/repo.git")),
    ("/srv/git/repo/", Some("file:/srv/git/repo")),
    ("file:///srv/git/repo", Some("file:/srv/git/repo")),
    ("file:///Users/日本/repo", Some("file:/Users/日本/repo")),
    ("file://localhost/日本語/r", Some("file:/日本語/r")),
    ("file://localhost/srv/git/repo", Some("file:/srv/git/repo")),
    ("../upstream", Some("file:../upstream")),
    ("upstream-dir", Some("file:upstream-dir")),
    // Windows paths.
    (r"C:\repos\project", Some("file:C:/repos/project")),
    ("C:/repos/project/", Some("file:C:/repos/project")),
    ("file:///C:/repos/project", Some("file:C:/repos/project")),
    (r"\\server\share\repo", Some("file://server/share/repo")),
    // Remote helpers (`<transport>::<address>`) key by their address.
    (
        "hg::https://user:SECRET@hg.example.com/repo",
        Some("hg::hg.example.com/repo"),
    ),
    (
        "gcrypt::https://user:SECRET@github.com/O/R.git",
        Some("gcrypt::github.com/o/r"),
    ),
    (
        "GCrypt::rsync://user:SECRET@example.com/r.git",
        Some("gcrypt::example.com/r"),
    ),
    ("hg::/srv/hg/repo", Some("hg::file:/srv/hg/repo")),
    (
        "codecommit::us-east-1://my-repo",
        Some("codecommit::us-east-1/my-repo"),
    ),
    ("hg::https://user:pa/ss@host/repo", None),
    // Unknown schemes: userinfo never reaches the key.
    (
        "foo+https://ghp_SECRET@github.com/o/r",
        Some("github.com/o/r"),
    ),
    // Not a repository.
    ("a::b::c", None),
    ("x y::https://SECRET@github.com/o/r", None),
    ("", None),
    ("   ", None),
    ("https://github.com", None),
    ("https://github.com/", None),
    ("git@github.com:", None),
    ("https://user:pa/ss@example.com/o/r", None),
    ("https://bad host/o/r", None),
];

#[test]
fn given_remote_urls_should_give_one_key_per_repository() {
    assert!(KEY_CASES.len() >= 25);
    for (url, expected) in KEY_CASES {
        assert_eq!(remote_key(url).as_deref(), *expected, "remote_key({url:?})");
    }
}

/// Property: whatever the input, neither the key nor the shown URL holds
/// the input's userinfo.
#[test]
fn given_userinfo_in_any_form_should_never_reach_key_or_shown_url() {
    let forms = [
        "https://{u}@github.com/o/r",
        "http://{u}@example.com:8080/o/r",
        "ftp://{u}@example.com/r",
        "foo+https://{u}@github.com/o/r",
        "persistent-https://{u}@host.example/o/r",
        "hg::https://{u}@hg.example.com/r",
        "gcrypt::rsync://{u}@example.com/r",
        "ssh://git:{p}@example.com/r",
        "git://git:{p}@example.com/r",
        "git:{p}@github.com:o/r",
        "hg::git:{p}@host:repo",
        "file://{u}@host/srv/r",
        "user:to/{p}@host:o/r",
        "us/er:{p}@host:o/r",
        "ssh://us/er:{p}@host/o/r",
        "ext::my-helper --token={p} %S",
        "ext::ssh -i {p} host %S",
        "fd::3,4/{p}",
        "gcrypt::{p}",
        "hg::--token={p}",
        "https//{u}@github.com/o/r",
        "https//u:{p}@github.com/o/r",
        "./u:{p}@host/o/r",
    ];
    for form in forms {
        let url = form.replace("{u}", "tok:SECRET").replace("{p}", "SECRET");
        for out in [remote_key(&url), strip_credentials(&url)]
            .into_iter()
            .flatten()
        {
            assert!(!out.contains("SECRET"), "{url:?} gave {out:?}");
        }
        let url = form.replace("{u}", "SECRETTOKEN").replace("{p}", "SECRET");
        if let Some(key) = remote_key(&url) {
            assert!(!key.contains("SECRET"), "{url:?} keyed {key:?}");
        }
        if form.contains("{u}")
            && let Some(shown) = strip_credentials(&url)
        {
            assert!(!shown.contains("SECRET"), "{url:?} showed {shown:?}");
        }
    }
}

#[test]
fn given_any_remote_key_should_never_contain_a_secret() {
    for (url, _) in KEY_CASES {
        if let Some(key) = remote_key(url) {
            assert!(
                !key.contains("SECRET") && !key.contains('@'),
                "{url:?} gave {key:?}"
            );
        }
    }
}

#[test]
fn given_urls_should_strip_credentials_for_display() {
    let cases = [
        (
            "https://ghp_SECRET@github.com/o/r.git",
            Some("https://github.com/o/r.git"),
        ),
        (
            "https://x-access-token:SECRET@github.com/o/r",
            Some("https://github.com/o/r"),
        ),
        (
            "https://github.com/o/r?token=SECRET#frag",
            Some("https://github.com/o/r"),
        ),
        (
            "ssh://git:SECRET@example.com:2222/o/r",
            Some("ssh://git@example.com:2222/o/r"),
        ),
        (
            "ssh://git@example.com/o/r",
            Some("ssh://git@example.com/o/r"),
        ),
        ("git@github.com:o/r.git", Some("git@github.com:o/r.git")),
        (
            "git:SECRET@github.com:o/r.git",
            Some("git@github.com:o/r.git"),
        ),
        ("/srv/git/repo", Some("/srv/git/repo")),
        ("file:///srv/git/repo", Some("file:///srv/git/repo")),
        ("https://user:pa/ss@example.com/o/r", None),
        ("", None),
        // Remote helpers and unknown schemes fail closed.
        (
            "hg::https://user:SECRET@hg.example.com/repo",
            Some("hg::https://hg.example.com/repo"),
        ),
        (
            "foo+https://ghp_SECRET@github.com/o/r",
            Some("foo+https://github.com/o/r"),
        ),
        (
            "persistent-https://ghp_SECRET@host.example/o/r",
            Some("persistent-https://host.example/o/r"),
        ),
        (
            "gcrypt::https://user:SECRET@github.com/o/r",
            Some("gcrypt::https://github.com/o/r"),
        ),
        (
            "svn+custom://u:SECRET@example.com/r",
            Some("svn+custom://example.com/r"),
        ),
        (
            "git://u:SECRET@example.com/r",
            Some("git://u@example.com/r"),
        ),
        ("hg::user:SECRET@host:repo", Some("hg::user@host:repo")),
    ];
    for (url, expected) in cases {
        if let Some(shown) = strip_credentials(url) {
            assert!(!shown.contains("SECRET"), "{url:?} showed {shown:?}");
        }
        assert_eq!(
            strip_credentials(url).as_deref(),
            expected,
            "strip_credentials({url:?})"
        );
    }
    // Every table URL, stripped, keeps no secret.
    for (url, _) in KEY_CASES {
        if let Some(shown) = strip_credentials(url) {
            assert!(!shown.contains("SECRET"), "{url:?} showed {shown:?}");
        }
    }
}

#[test]
fn given_local_remotes_should_expose_their_path_for_canonicalizing() {
    assert_eq!(local_remote_path("../up").as_deref(), Some("../up"));
    assert_eq!(
        local_remote_path("file:///srv/r").as_deref(),
        Some("/srv/r")
    );
    assert_eq!(local_remote_path("git@github.com:o/r"), None);
    assert_eq!(local_remote_key("/srv/r/"), "file:/srv/r");
    assert_eq!(local_remote_key("/"), "file:/");
}

#[test]
fn given_a_remote_key_should_derive_a_stable_project_id() {
    let id = project_id("github.com/2witstudios/purepoint");
    assert!(id.starts_with("p-"));
    assert_eq!(id.len(), 2 + PROJECT_ID_HASH_LEN);
    assert!(id[2..].chars().all(|c| matches!(c, 'a'..='z' | '2'..='7')));
    // Fixed: every computer must derive the same ID for the same key.
    assert_eq!(id, project_id("github.com/2witstudios/purepoint"));
    assert_ne!(id, project_id("github.com/2witstudios/pagespace"));
    // base32(SHA-256("")) starts 4oymiquy7qobjgx3.
    assert_eq!(project_id(""), "p-4oymiquy7qobjgx3");
}

#[test]
fn given_no_remote_should_derive_a_local_id_from_install_and_root() {
    let id = local_project_id("install-a", "/work/repo");
    assert!(id.starts_with("l-"));
    assert_eq!(id.len(), 2 + PROJECT_ID_HASH_LEN);
    assert_eq!(id, local_project_id("install-a", "/work/repo"));
    assert_ne!(id, local_project_id("install-b", "/work/repo"));
    assert_ne!(id, local_project_id("install-a", "/work/other"));
}

#[test]
fn given_rfc4648_vectors_should_encode_base32() {
    for (input, expected) in [
        ("", ""),
        ("f", "my"),
        ("fo", "mzxq"),
        ("foo", "mzxw6"),
        ("foob", "mzxw6yq"),
        ("fooba", "mzxw6ytb"),
        ("foobar", "mzxw6ytboi"),
    ] {
        assert_eq!(base32_lower(input.as_bytes()), expected, "{input:?}");
    }
}

// --- config ---

const CONFIG: &str = r#"
[core]
	repositoryformatversion = 0
	bare = false
[remote "origin"]
	url = https://ghp_SECRET@github.com/2witstudios/purepoint.git
	fetch = +refs/heads/*:refs/remotes/origin/*
[remote "upstream"]
	url = "git@github.com:other/purepoint.git" ; a comment
[branch "main"]
	remote = origin
	merge = refs/heads/main
[Branch "Feature/X"]
	remote = upstream
[init]
	defaultBranch = trunk
"#;

#[test]
fn given_a_config_should_read_remotes_and_branches() {
    let config = GitConfig::parse(CONFIG).unwrap();
    assert_eq!(config.remotes(), vec!["origin", "upstream"]);
    assert_eq!(
        config.remote_url("upstream").as_deref(),
        Some("git@github.com:other/purepoint.git")
    );
    assert_eq!(config.branch_remote("main"), Some("origin"));
    assert_eq!(config.branch_remote("Feature/X"), Some("upstream"));
    assert_eq!(config.get("init", None, "defaultbranch"), Some("trunk"));
    assert_eq!(config.get("core", None, "bare"), Some("false"));
}

#[test]
fn given_values_should_handle_quotes_escapes_comments_and_continuations() {
    let config = GitConfig::parse(
        "[a]\n x = \"  spaced \" # c\n y = one\\\n two\n z\n w = say \\\"hi\\\"\n v = tail   \n",
    )
    .unwrap();
    assert_eq!(config.get("a", None, "x"), Some("  spaced "));
    assert_eq!(config.get("a", None, "y"), Some("one two"));
    assert_eq!(config.get("a", None, "z"), None);
    assert!(
        config
            .entries
            .iter()
            .any(|e| e.key == "z" && e.value.is_none())
    );
    assert_eq!(config.get("a", None, "w"), Some("say \"hi\""));
    assert_eq!(config.get("a", None, "v"), Some("tail"));
}

#[test]
fn given_legacy_and_inline_section_headers_should_parse_them() {
    let config = GitConfig::parse("[Remote.Origin]\nurl = a:b\n[x] k = v\n").unwrap();
    assert_eq!(config.remotes(), vec!["origin"]);
    assert_eq!(config.get("x", None, "k"), Some("v"));
}

#[test]
fn given_a_broken_config_should_report_the_line_without_its_text() {
    for text in [
        "[remote \"origin\"\nurl = https://ghp_SECRET@github.com/o/r\n",
        "url = https://ghp_SECRET@github.com/o/r\n",
        "[remote \"origin\"]\n  url https://ghp_SECRET@github.com/o/r\n",
        "[remote \"origin\"]\n  url = \"https://ghp_SECRET@github.com/o/r\n",
        "[]\n",
    ] {
        let error = GitConfig::parse(text).unwrap_err();
        let shown = error.to_string();
        assert!(!shown.contains("SECRET"), "{shown}");
        assert!(shown.starts_with("git config line "), "{shown}");
    }
}

#[test]
fn given_instead_of_rules_should_rewrite_the_remote_url() {
    let config = GitConfig::parse(
        "[url \"git@github.com:\"]\n insteadOf = gh:\n[url \"https://github.com/\"]\n insteadOf = g\n[remote \"origin\"]\n url = gh:o/r\n",
    )
    .unwrap();
    assert_eq!(
        config.remote_url("origin").as_deref(),
        Some("git@github.com:o/r")
    );
}

#[test]
fn given_remotes_should_choose_the_identifying_one() {
    let parse = |text: &str| GitConfig::parse(text).unwrap();
    // origin wins over any other.
    let config = parse("[remote \"upstream\"]\nurl=a:b\n[remote \"origin\"]\nurl=c:d\n");
    assert_eq!(identifying_remote(&config, None), Some("origin"));
    // the only remote.
    let config = parse("[remote \"fork\"]\nurl=a:b\n");
    assert_eq!(identifying_remote(&config, Some("main")), Some("fork"));
    // the remote the default branch tracks.
    let config =
        parse("[remote \"a\"]\nurl=a:b\n[remote \"b\"]\nurl=c:d\n[branch \"main\"]\nremote = b\n");
    assert_eq!(identifying_remote(&config, Some("main")), Some("b"));
    assert_eq!(identifying_remote(&config, Some("other")), None);
    assert_eq!(identifying_remote(&config, None), None);
    // a tracked remote with no URL is no remote.
    let config = parse(
        "[remote \"a\"]\nurl=a:b\n[remote \"b\"]\nurl=c:d\n[branch \"main\"]\nremote = gone\n",
    );
    assert_eq!(identifying_remote(&config, Some("main")), None);
    // no remote, or a remote without a URL.
    assert_eq!(
        identifying_remote(&parse("[core]\nbare=false\n"), None),
        None
    );
    assert_eq!(
        identifying_remote(&parse("[remote \"origin\"]\nfetch=x\n"), None),
        None
    );
}

#[test]
fn given_equal_instead_of_prefixes_should_apply_the_first_read() {
    let config = GitConfig::parse(
        "[url \"https://first.example/\"]\n\tinsteadOf = gh:\n\
         [url \"https://second.example/\"]\n\tinsteadOf = gh:\n\
         [remote \"origin\"]\n\turl = gh:o/r\n",
    )
    .unwrap();
    assert_eq!(
        config.remote_url("origin").as_deref(),
        Some("https://first.example/o/r")
    );
}

#[test]
fn given_a_scheme_naming_a_repository_by_host_should_key_it() {
    // MESH-ISSUE.2: git-remote-codecommit's own scheme, region from the AWS
    // profile, names the repository by its "host" alone.
    for (url, key) in [
        ("codecommit://MyRepo", Some("codecommit/myrepo")),
        ("codecommit://MyRepo/", Some("codecommit/myrepo")),
        ("codecommit://profile@MyRepo", Some("codecommit/myrepo")),
        ("CodeCommit://MyRepo", Some("codecommit/myrepo")),
        ("codecommit://", None),
        // Well-known schemes still need a path to name a repository.
        ("https://host.example", None),
        ("ssh://host.example/", None),
    ] {
        assert_eq!(remote_key(url).as_deref(), key, "{url}");
    }
    assert_ne!(
        remote_key("codecommit://MyRepo"),
        remote_key("codecommit::us-east-1://MyRepo"),
        "a region the profile picks is not a region the URL names"
    );
    assert_ne!(
        remote_key("codecommit://MyRepo"),
        remote_key("https://myrepo"),
    );
}

#[test]
fn given_a_helper_naming_a_repository_by_host_should_key_it() {
    assert_eq!(
        remote_key("codecommit::us-east-1://MyRepo").as_deref(),
        Some("codecommit::us-east-1/myrepo")
    );
    assert_ne!(
        remote_key("codecommit::us-east-1://MyRepo"),
        remote_key("codecommit::eu-west-1://MyRepo"),
        "one name in two regions is two repositories"
    );
    // git refuses a transport name that does not start with a letter.
    assert_eq!(remote_key("1hg::https://host/o/r"), None);
    assert_eq!(remote_key("h_g::https://host/o/r"), None);
}

#[test]
fn given_a_git_error_naming_a_tokened_url_should_redact_every_credential() {
    let url = "https://user:ghp_SECRET123@github.com/o/r.git";
    let message = format!(
        "fatal: unable to access '{url}': Could not resolve host\nalso https://x:other_SECRET@h.example/p and ssh://git@h/r"
    );
    let redacted = redact_credentials(&message, url);
    assert!(!redacted.contains("SECRET"), "{redacted}");
    assert!(
        redacted.contains("'https://github.com/o/r.git'"),
        "{redacted}"
    );
    assert!(redacted.contains("https://h.example/p"), "{redacted}");
    assert!(redacted.contains("ssh://h/r"), "{redacted}");
}

#[test]
fn given_an_unparseable_url_in_a_message_should_hide_it_whole() {
    let url = "not a url @@ secret";
    assert_eq!(
        redact_credentials(&format!("bad {url}"), url),
        "bad <remote>"
    );
    assert_eq!(redact_credentials("plain text", ""), "plain text");
}

#[test]
fn given_remote_urls_should_name_the_folder_a_clone_gets() {
    for (url, name) in [
        ("https://github.com/owner/repo.git", Some("repo")),
        ("https://user:tok@github.com/owner/repo/", Some("repo")),
        ("git@github.com:owner/repo.git", Some("repo")),
        ("host:repo", Some("repo")),
        ("ssh://git@host:2222/a/b/project.git", Some("project")),
        ("file:///srv/git/notes.git", Some("notes")),
        ("/srv/git/notes.git", Some("notes")),
        ("codecommit::us-east-1://my-repo", Some("my-repo")),
        ("https://github.com/", None),
        ("https://github.com", None),
        ("", None),
    ] {
        assert_eq!(repository_name(url).as_deref(), name, "{url}");
    }
}

#[test]
fn given_a_password_or_token_in_the_userinfo_should_say_the_url_carries_credentials() {
    // D-H29: refused by publish and clone; a bare SSH login is fine.
    for (url, carries) in [
        ("https://ghp_TOKEN@github.com/o/r.git", true),
        ("https://user:secret@github.com/o/r.git", true),
        ("https://x-access-token:tok@github.com/o/r", true),
        ("http://user@host.example/r", true),
        ("ssh://user:secret@host.example/r", true),
        ("user:secret@host.example:o/r", true),
        ("hg::https://TOKEN@host.example/r", true),
        ("https://github.com/o/r.git", false),
        ("git@github.com:o/r.git", false),
        ("ssh://git@github.com/o/r", false),
        ("git://host.example/r", false),
        ("codecommit::us-east-1://MyRepo", false),
        // D-H29 exception: codecommit's userinfo names an AWS profile.
        ("codecommit://profile@MyRepo", false),
        ("CodeCommit://profile@MyRepo", false),
        ("codecommit::us-east-1://profile@MyRepo", false),
        ("codecommit://profile:secret@MyRepo", true),
        ("codecommit::us-east-1://profile:secret@MyRepo", true),
        ("codecommit::https://TOKEN@host.example/r", true),
        ("/srv/repos/r.git", false),
        ("./a@b/r", false),
        ("file:///srv/r.git", false),
        ("C:\\repos\\r", false),
    ] {
        assert_eq!(carries_credentials(url), carries, "{url}");
    }
}

#[test]
fn given_an_id_should_accept_only_what_a_project_id_spells() {
    assert!(is_project_id(&project_id("github.com/o/r")));
    assert!(is_project_id(&local_project_id("install-a", "/work/repo")));
    for bad in [
        "",
        "p-",
        "p-4oymiquy7qobjgx",
        "p-4oymiquy7qobjgx3a",
        "p-4oymiquy7qobjgx1",
        "p-4OYMIQUY7QOBJGX3",
        "x-4oymiquy7qobjgx3",
        "p-abc; rm -rf /    ",
        "p-4oymiquy7qobjg x3",
    ] {
        assert!(!is_project_id(bad), "{bad:?}");
    }
}
