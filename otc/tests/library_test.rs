//! Libraries and the shelf beyond the end-to-end walk:
//! a tag that moves, an install from the lock with GitHub gone, one
//! project needing two versions of a name, the old home layout moved by
//! `otc doctor --fix`, and the doctor's checks of the shelf.

mod support;

use support::*;

#[test]
fn a_moved_tag_is_refused_until_accepted_and_the_lock_needs_no_network() {
    let scratch = std::env::temp_dir().join(format!("otc_gh_lib_moved_{}", std::process::id()));
    let _ = make_writable_and_remove(&scratch);
    let gh = FakeGitHub::start(&scratch);
    let work = publish_repo(&gh, "me/shapes", &[("v1.0.0", "1.0.0", "one", "")], true);
    let m = Machine::new("lib_moved", Some(&gh));
    m.ok(&m.dir, &["new", "app"]);
    let app = m.dir.join("app");
    let out = m.ok(&app, &["add", "me/shapes"]);
    assert!(out.contains("shapes is now 1.0.0"), "{out}");
    let j = m.otc(&app, &["list", "--format", "json"]).json();
    assert_eq!(j["dependencies"][0]["rule"], "asked", "{j}");
    assert_eq!(j["dependencies"][0]["source"], "github", "{j}");

    // the tag is moved to another commit upstream
    write_library(&work, "shapes", "1.0.0", "one, moved", "");
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "moved"]);
    git(&work, &["tag", "-f", "v1.0.0"]);
    republish(&gh, "me/shapes");
    let out = m.fails(&m.dir, &["shelf", "add", "me/shapes@v1.0.0"]);
    assert!(
        out.contains("has moved")
            && out.contains("next: otc shelf add me/shapes@v1.0.0 --accept-moved"),
        "{out}"
    );
    m.ok(
        &m.dir,
        &["shelf", "add", "me/shapes@v1.0.0", "--accept-moved"],
    );

    // GitHub gone: an install from the lock needs only the shelf
    let mut offline = Machine::new("lib_moved_offline", None);
    offline.home = m.home.clone();
    let out = offline.ok(&app, &["install", "--frozen"]);
    assert!(out.contains("olang.lock unchanged"), "{out}");
    m.cleanup();
    offline.cleanup();
    let _ = make_writable_and_remove(&scratch);
}

#[test]
fn one_project_gets_one_version_of_a_name() {
    let scratch = std::env::temp_dir().join(format!("otc_gh_lib_two_{}", std::process::id()));
    let _ = make_writable_and_remove(&scratch);
    let gh = FakeGitHub::start(&scratch);
    publish_repo(
        &gh,
        "me/geometry",
        &[("v1.1.0", "1.1.0", "a", ""), ("v2.0.0", "2.0.0", "b", "")],
        true,
    );
    let m = Machine::new("lib_two", Some(&gh));
    m.ok(&m.dir, &["shelf", "add", "me/geometry@v1.1.0"]);
    m.ok(&m.dir, &["shelf", "add", "me/geometry@v2.0.0"]);
    // a library that asks for geometry 1.1
    let lib = m.dir.join("drawing");
    write_library(&lib, "drawing", "0.1.0", "d", "");
    let manifest = std::fs::read_to_string(lib.join("olang.toml")).unwrap();
    std::fs::write(
        lib.join("olang.toml"),
        format!("{manifest}\n[dependencies]\ngeometry = \"1.1\"\n"),
    )
    .unwrap();
    m.ok(&m.dir, &["new", "app"]);
    let app = m.dir.join("app");
    m.ok(&app, &["add", "geometry@2"]);
    let out = m.fails(&app, &["add", lib.to_str().unwrap()]);
    assert!(
        out.contains("this project gets geometry 2.0.0")
            && out.contains("drawing asks for geometry 1.1"),
        "{out}"
    );
    assert!(
        !std::fs::read_to_string(app.join("olang.toml"))
            .unwrap()
            .contains("drawing"),
        "a failed add changes nothing"
    );
    // the shelf's default for a bare name, said and used
    let out = m.ok(&m.dir, &["shelf", "use", "geometry@1.1.0"]);
    assert!(
        out.contains("a bare `geometry` now gives 1.1.0 (default)"),
        "{out}"
    );
    m.ok(&m.dir, &["new", "other"]);
    let other = m.dir.join("other");
    m.ok(&other, &["add", "geometry"]);
    assert!(m.ok(&other, &["list"]).contains("1.1.0"), "default");
    m.cleanup();
    let _ = make_writable_and_remove(&scratch);
}

#[test]
fn doctor_fix_moves_the_old_layout_and_locks_keep_working() {
    let m = Machine::new("lib_migrate", None);
    // the old layout: a starter in shelf/<name>/, a snapshot in pins/, revs
    let home = &m.home;
    let starter = home.join("shelf/textkit");
    write_library(&starter, "textkit", "0.88.0", "old textkit", "");
    let pin = home.join("shelf/pins/sdk-4f2a91c03e1b");
    write_library(&pin, "sdk", "0.3.0", "sdk at a commit", "");
    let mine = m.dir.join("mine");
    write_library(&mine, "mine", "0.1.0", "mine", "");
    std::fs::write(
        home.join("shelf.toml"),
        format!(
            "version = 1\n\n[libraries]\ntextkit = \"{}\"\nsdk = \"{}\"\nmine = \"{}\"\n\n[revs]\nsdk = \"4f2a91c03e1b0000000000000000000000000000\"\n",
            starter.display(),
            pin.display(),
            mine.display()
        ),
    )
    .unwrap();
    // an old link folder: toolchains/<made-up>/bin/olang -> a checkout's build
    let checkout = m.dir.join("olang-src");
    std::fs::create_dir_all(&checkout).unwrap();
    std::fs::write(checkout.join("Cargo.toml"), "[package]\nname = \"olang\"\n").unwrap();
    git(&checkout, &["init", "-q", "-b", "main"]);
    git(&checkout, &["add", "-A"]);
    git(&checkout, &["commit", "-q", "-m", "x"]);
    fake_olang(&checkout.join("target/release/olang"), "1.0.0-rc.8");
    std::fs::create_dir_all(home.join("toolchains/9.9.9/bin")).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(
        checkout.join("target/release/olang"),
        home.join("toolchains/9.9.9/bin/olang"),
    )
    .unwrap();

    // read as it is: the file stays as 1.0 wrote it
    let before = std::fs::read_to_string(home.join("shelf.toml")).unwrap();
    let out = m.ok(&m.dir, &["shelf", "list"]);
    assert!(out.contains("sdk  gives 0.3.0 (default)"), "{out}");
    assert_eq!(
        std::fs::read_to_string(home.join("shelf.toml")).unwrap(),
        before
    );
    let out = m.ok(&m.dir, &["doctor"]);
    assert!(
        out.contains("old layout") && out.contains("old-style link"),
        "{out}"
    );
    let out = m.ok(&m.dir, &["doctor", "--fix"]);
    assert!(
        out.contains("moved the shelf") && out.contains("is now the linked build 'main'"),
        "{out}"
    );
    assert!(!home.join("shelf/pins").exists());
    assert!(
        home.join("shelf/textkit/0.88.0/index.ol").is_file(),
        "the starter is a copy"
    );
    assert!(
        home.join("shelf/sdk/0.3.0/index.ol").is_file(),
        "the snapshot is a copy"
    );
    let out = m.ok(&m.dir, &["shelf", "list"]);
    assert!(
        out.contains("sdk  gives 0.3.0 (default)") && out.contains("mine  gives the local folder"),
        "{out}"
    );
    assert!(m.ok(&m.dir, &["toolchain", "list"]).contains("(main)"));
    // a project whose lock pinned the old snapshot still resolves it
    m.ok(&m.dir, &["new", "app"]);
    let app = m.dir.join("app");
    m.ok(&app, &["add", "sdk"]);
    assert!(
        std::fs::read_to_string(app.join("olang.lock"))
            .unwrap()
            .contains("rev = \"4f2a91c03e1b")
    );
    // the doctor checks the shelf: a copy changed since fetched
    let copy = home.join("shelf/sdk/0.3.0/index.ol");
    let _ = std::process::Command::new("chmod")
        .arg("u+w")
        .arg(&copy)
        .status();
    let _ = std::process::Command::new("chmod")
        .arg("u+w")
        .arg(copy.parent().unwrap())
        .status();
    std::fs::write(&copy, "share fn version() = \"tampered\"\n").unwrap();
    std::fs::create_dir_all(home.join("shelf/stray/1.0.0")).unwrap();
    let out = m.ok(&m.dir, &["doctor"]);
    assert!(out.contains("was changed since it was fetched"), "{out}");
    assert!(
        out.contains("stray/1.0.0 is on the shelf's disk but recorded nowhere"),
        "{out}"
    );
    m.cleanup();
}

/// A change to a library that keeps its version: one more commit on main.
fn commit_to_main(gh: &FakeGitHub, work: &std::path::Path, answer: &str) -> String {
    write_library(work, "shapes", "0.1.0", answer, "");
    git(work, &["commit", "-q", "-am", answer]);
    republish(gh, "me/shapes");
    git(work, &["rev-parse", "HEAD"])
}

#[test]
fn a_branch_dependency_moves_to_the_branchs_newest_commit_and_never_back() {
    let scratch = std::env::temp_dir().join(format!("otc_gh_lib_branch_{}", std::process::id()));
    let _ = make_writable_and_remove(&scratch);
    let gh = FakeGitHub::start(&scratch);
    let work = publish_repo(&gh, "me/shapes", &[("start", "0.1.0", "one", "")], true);
    let first = git(&work, &["rev-parse", "HEAD"]);
    let m = Machine::new("lib_branch", Some(&gh));
    m.ok(&m.dir, &["new", "app"]);
    let app = m.dir.join("app");
    let toml = std::fs::read_to_string(app.join("olang.toml")).unwrap();
    let dep = "shapes = { github = \"me/shapes\", branch = \"main\" }";
    let toml = if toml.contains("[dependencies]") {
        toml.replace("[dependencies]", &format!("[dependencies]\n{dep}"))
    } else {
        format!("{toml}\n[dependencies]\n{dep}\n")
    };
    std::fs::write(app.join("olang.toml"), &toml).unwrap();
    let lock = || std::fs::read_to_string(app.join("olang.lock")).unwrap();
    m.ok(&app, &["install"]);
    assert!(lock().contains(&first), "{}", lock());

    // main moves and the version does not: install keeps the lock's
    // commit, outdated and upgrade compare commits
    let second = commit_to_main(&gh, &work, "two");
    m.ok(&app, &["install"]);
    assert!(lock().contains(&first), "{}", lock());
    let j = m.otc(&app, &["outdated", "--format", "json"]).json();
    assert_eq!(j["dependencies"][0]["behind"], true, "{j}");
    assert_eq!(j["dependencies"][0]["branch_commit"], second, "{j}");
    let out = m.ok(&app, &["upgrade", "--dry-run"]);
    assert!(
        out.contains(&first[..12]) && out.contains(&second[..12]),
        "{out}"
    );
    assert!(lock().contains(&first), "a dry run writes nothing");
    let out = m.ok(&app, &["upgrade"]);
    assert!(
        out.contains(&first[..12]) && out.contains(&second[..12]),
        "{out}"
    );
    assert!(lock().contains(&second), "{}", lock());
    let out = m.ok(&app, &["upgrade"]);
    assert!(out.contains("every dependency is at the newest"), "{out}");

    // a new lock gets the newest commit, whatever the shelf holds
    let third = commit_to_main(&gh, &work, "three");
    std::fs::remove_file(app.join("olang.lock")).unwrap();
    m.ok(&app, &["install"]);
    assert!(lock().contains(&third), "{}", lock());

    // the newest commit is on the shelf under its commit alone, and an
    // older one under the branch's name: nothing goes back to that
    let fourth = commit_to_main(&gh, &work, "four");
    m.ok(&m.dir, &["shelf", "add", &format!("me/shapes@{fourth}")]);
    let pinned = lock().replace(&third, &fourth);
    std::fs::write(app.join("olang.lock"), pinned).unwrap();
    m.ok(&app, &["install", "--update"]);
    assert!(lock().contains(&fourth), "{}", lock());
    // nor with GitHub out of reach
    let mut offline = Machine::new("lib_branch_offline", None);
    offline.home = m.home.clone();
    let out = offline.ok(&app, &["install", "--update"]);
    assert!(
        out.contains(&format!("stays at {}", &fourth[..12])),
        "{out}"
    );
    assert!(lock().contains(&fourth), "{}", lock());

    // the shelf's own upgrade fetches the branch's newest commit too
    let fifth = commit_to_main(&gh, &work, "five");
    let out = m.ok(&m.dir, &["shelf", "outdated"]);
    assert!(out.contains("the branch has moved"), "{out}");
    let out = m.ok(&m.dir, &["shelf", "upgrade"]);
    assert!(out.contains(&fifth[..12]), "{out}");
    let out = m.ok(&m.dir, &["shelf", "upgrade"]);
    assert!(out.contains("is the newest of main, and held"), "{out}");
    m.cleanup();
    offline.cleanup();
    let _ = make_writable_and_remove(&scratch);
}

#[test]
fn a_branch_of_any_git_repository_is_followed_by_its_commit() {
    let scratch = std::env::temp_dir().join(format!("otc_git_branch_repos_{}", std::process::id()));
    let _ = make_writable_and_remove(&scratch);
    let gh = FakeGitHub::start(&scratch);
    let start = |name: &str| {
        let work = publish_repo(&gh, name, &[("start", "0.1.0", "one", "")], true);
        let first = git(&work, &["rev-parse", "HEAD"]);
        (work, first)
    };
    let (shapes, shapes_first) = start("me/shapes");
    let (colors, colors_first) = start("me/colors");
    let m = Machine::new("git_branch", None);
    m.ok(&m.dir, &["new", "app"]);
    let app = m.dir.join("app");
    let toml = std::fs::read_to_string(app.join("olang.toml")).unwrap();
    let dep = |name: &str| {
        let repo = gh.root.join(format!("me/{name}.git"));
        format!(
            "{name} = {{ git = '{}', branch = \"main\" }}\n",
            repo.display()
        )
    };
    let deps = format!("[dependencies]\n{}{}", dep("shapes"), dep("colors"));
    let toml = if toml.contains("[dependencies]") {
        toml.replace("[dependencies]", &deps)
    } else {
        format!("{toml}\n{deps}")
    };
    std::fs::write(app.join("olang.toml"), &toml).unwrap();
    let lock = || std::fs::read_to_string(app.join("olang.lock")).unwrap();
    m.ok(&app, &["install"]);
    assert!(lock().contains(&shapes_first) && lock().contains(&colors_first));
    let out = m.ok(&app, &["upgrade"]);
    assert!(out.contains("every dependency is at the newest"), "{out}");

    // both branches move: a run and an install keep the lock's commits,
    // and an upgrade moves the dependency it names alone
    let shapes_second = commit_to_main(&gh, &shapes, "two");
    write_library(&colors, "colors", "0.1.0", "two", "");
    git(&colors, &["commit", "-q", "-am", "two"]);
    republish(&gh, "me/colors");
    let colors_second = git(&colors, &["rev-parse", "HEAD"]);
    m.ok(&app, &["install"]);
    assert!(lock().contains(&shapes_first), "{}", lock());
    let j = m.otc(&app, &["outdated", "--format", "json"]).json();
    let row = |name: &str| {
        let rows = j["dependencies"].as_array().unwrap();
        rows.iter().find(|r| r["name"] == name).unwrap().clone()
    };
    assert_eq!(row("shapes")["behind"], true, "{j}");
    assert_eq!(row("shapes")["branch_commit"], shapes_second, "{j}");
    let out = m.ok(&app, &["upgrade", "shapes", "--dry-run"]);
    assert!(out.contains(&shapes_second[..12]), "{out}");
    assert!(lock().contains(&shapes_first), "a dry run writes nothing");
    m.ok(&app, &["upgrade", "shapes"]);
    assert!(lock().contains(&shapes_second), "{}", lock());
    assert!(lock().contains(&colors_first), "{}", lock());
    m.ok(&app, &["upgrade"]);
    assert!(lock().contains(&colors_second), "{}", lock());
    m.cleanup();
    let _ = make_writable_and_remove(&scratch);
}

#[test]
fn shelf_changes_started_together_all_land() {
    let m = Machine::new("shelf_together", None);
    let names: Vec<String> = (0..8).map(|i| format!("lib{i}")).collect();
    for n in &names {
        std::fs::create_dir_all(m.dir.join(n)).unwrap();
        write_library(&m.dir.join(n), n, "0.1.0", "one", "");
    }
    m.ok(&m.dir, &["shelf", "list"]);
    std::thread::scope(|s| {
        for n in &names {
            let m = &m;
            s.spawn(move || m.ok(&m.dir, &["shelf", "add", &format!("./{n}")]));
        }
    });
    let shelf = std::fs::read_to_string(m.home.join("shelf.toml")).unwrap();
    for n in &names {
        assert!(shelf.contains(n.as_str()), "{n} is missing:\n{shelf}");
    }
    m.cleanup();
}
