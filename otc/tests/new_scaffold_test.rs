//! `otc new` shapes (roadmap W9): a hyphenated name scaffolds a package
//! imported by its identifier form, `--web` builds on the web SDK,
//! `--web-bare` keeps the raw-stdlib shape, and a project outside a git
//! repository is told so.

use std::path::PathBuf;
use std::process::Command;

fn workspace(tag: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("otc_new_{}_{}", std::process::id(), tag));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn otc(dir: &std::path::Path, args: &[&str]) -> (String, bool) {
    let out = Command::new(env!("CARGO_BIN_EXE_otc"))
        .args(args)
        .current_dir(dir)
        .output()
        .expect("run otc");
    (
        format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        ),
        out.status.success(),
    )
}

#[test]
fn a_hyphenated_library_is_imported_by_its_identifier() {
    let ws = workspace("hyphen");
    let (out, ok) = otc(&ws, &["new", "open-track-query", "--lib"]);
    assert!(ok, "{out}");
    let manifest = std::fs::read_to_string(ws.join("open-track-query/olang.toml")).unwrap();
    assert!(
        manifest.contains("name = \"open_track_query\""),
        "{manifest}"
    );
    assert!(out.contains("use open_track_query"), "{out}");
    assert!(out.contains("imported as `use open_track_query`"), "{out}");
    // The scaffold's own source uses the identifier, so it parses.
    let index = std::fs::read_to_string(ws.join("open-track-query/index.ol")).unwrap();
    assert!(
        index.contains("open_track_query") || index.contains("share fn"),
        "{index}"
    );
    // Outside a repository, the next steps end with the git hint.
    assert!(out.contains("git init"), "{out}");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn a_name_that_cannot_be_an_identifier_is_refused() {
    let ws = workspace("badname");
    let (out, ok) = otc(&ws, &["new", "9lives", "--lib"]);
    assert!(!ok);
    assert!(out.contains("cannot be a package name"), "{out}");
    assert!(!ws.join("9lives").exists());
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn the_web_shape_is_three_files_on_the_sdk() {
    let ws = workspace("web");
    let (out, ok) = otc(&ws, &["new", "notes", "--web"]);
    assert!(ok, "{out}");
    let root = ws.join("notes");
    assert!(root.join("main.ol").exists());
    assert!(root.join("lib/pages.ol").exists());
    assert!(root.join("client.ol").exists());
    assert!(
        !root.join("lib/router.ol").exists(),
        "the SDK shape hand-rolls nothing"
    );
    let main = std::fs::read_to_string(root.join("main.ol")).unwrap();
    assert!(
        main.contains("use web {") && main.contains("serve(#{"),
        "{main}"
    );
    // The first paint is wired: the server renders the shared view over
    // the current rows, and the client bundle carries the view module.
    assert!(
        main.contains("\"view\": home") && main.contains("\"initial\": () =>"),
        "{main}"
    );
    assert!(
        main.contains("\"client\": [\"lib/pages.ol\", \"client.ol\"]"),
        "{main}"
    );
    let pages = std::fs::read_to_string(root.join("lib/pages.ol")).unwrap();
    assert!(
        pages.contains("share fn home(s: Map)") && pages.contains("btn_confirm"),
        "{pages}"
    );
    let client = std::fs::read_to_string(root.join("client.ol")).unwrap();
    assert!(
        client.contains("mount(\"#app\", home") && client.contains("use lib.pages { home }"),
        "{client}"
    );
    let manifest = std::fs::read_to_string(root.join("olang.toml")).unwrap();
    assert!(manifest.contains("shelf = \"web\""), "{manifest}");
    assert!(manifest.contains("shelf = \"validate\""), "{manifest}");
    assert!(out.contains("on the web SDK"), "{out}");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn only_the_bare_web_shape_needs_a_browser_runtime_of_its_own() {
    let ws = workspace("webruntime");
    let runtime = ws.join("runtime.wasm");
    std::fs::write(&runtime, b"wasm").unwrap();
    let new = |name: &str, kind: &str, wasm: &std::path::Path| {
        let out = Command::new(env!("CARGO_BIN_EXE_otc"))
            .args(["new", name, kind])
            .current_dir(&ws)
            .env("HOME", &ws)
            .env("OLANG_WASM", wasm)
            .output()
            .expect("run otc");
        assert!(out.status.success());
        let copied = ws.join(name).join("static/olang_playground.wasm").exists();
        (String::from_utf8_lossy(&out.stdout).to_string(), copied)
    };
    let (_, copied) = new("sdk", "--web", &runtime);
    assert!(!copied, "`serve` sends the runtime olang carries");
    let (out, _) = new("sdk2", "--web", &ws.join("none"));
    assert!(!out.contains("olang_playground.wasm"), "{out}");
    let (_, copied) = new("bare", "--web-bare", &runtime);
    assert!(copied);
    let (out, _) = new("bare2", "--web-bare", &ws.join("none"));
    assert!(out.contains("no olang_playground.wasm"), "{out}");
    let _ = std::fs::remove_dir_all(&ws);
}

#[test]
fn the_bare_web_shape_keeps_every_seam() {
    let ws = workspace("webbare");
    let (out, ok) = otc(&ws, &["new", "notes", "--web-bare"]);
    assert!(ok, "{out}");
    let root = ws.join("notes");
    assert!(root.join("lib/router.ol").exists());
    assert!(root.join("static/index.html").exists());
    assert!(root.join("static/app.ol").exists());
    let manifest = std::fs::read_to_string(root.join("olang.toml")).unwrap();
    assert!(!manifest.contains("shelf ="), "{manifest}");
    let _ = std::fs::remove_dir_all(&ws);
}

/// Every kind is planned whole under `--dry-run --format json`: each file
/// with its text, the entry, the libraries, and nothing written.
#[test]
fn every_kind_is_planned_without_writing() {
    let ws = workspace("plan");
    for kind in [
        "library",
        "cli",
        "desktop",
        "terminal",
        "web",
        "web-bare",
        "service",
        "site",
        "notebooks",
        "game",
        "extension",
    ] {
        let name = format!("p-{kind}");
        let (out, ok) = otc(
            &ws,
            &[
                "--dry-run",
                "--format",
                "json",
                "new",
                &name,
                "--kind",
                kind,
            ],
        );
        assert!(ok, "{kind}: {out}");
        let start = out.find('{').expect("a JSON answer");
        let answer: serde_json::Value =
            serde_json::from_str(out[start..].lines().next().unwrap()).expect(&out);
        assert_eq!(answer["kind"], "change", "{out}");
        assert_eq!(answer["dry_run"], true);
        let now = &answer["now"];
        assert_eq!(now["kind"], kind);
        let files: Vec<&str> = now["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["path"].as_str().unwrap())
            .collect();
        assert!(files.contains(&"olang.toml"), "{kind}: {files:?}");
        assert!(files.contains(&"README.md"), "{kind}: {files:?}");
        let entry = now["entry"].as_str().unwrap();
        assert!(
            files.contains(&entry),
            "{kind}: the entry {entry} is a file"
        );
        assert!(
            !files.iter().any(|f| f.starts_with("src/")),
            "{kind}: no src/"
        );
        assert!(!ws.join(&name).exists(), "{kind}: a dry run writes nothing");
    }
    let _ = std::fs::remove_dir_all(&ws);
}

/// An application's entry is main.ol at the package root.
#[test]
fn an_application_starts_at_main_ol_beside_its_lib() {
    let ws = workspace("app");
    let (out, ok) = otc(&ws, &["new", "ledger"]);
    assert!(ok, "{out}");
    let root = ws.join("ledger");
    assert!(root.join("main.ol").exists());
    assert!(root.join("lib/commands.ol").exists());
    assert!(root.join("tests/commands_test.ol").exists());
    assert!(!root.join("src").exists());
    assert!(out.contains("olang main.ol --help"), "{out}");
    let _ = std::fs::remove_dir_all(&ws);
}

/// `--in`, `--with` and the extras: the folder, the shelf libraries the
/// manifest names, CLAUDE.md, tools/verify.sh (executable), the pin, git.
#[test]
fn the_extras_are_written_where_asked() {
    let ws = workspace("extras");
    std::fs::create_dir_all(ws.join("apps")).unwrap();
    let (out, ok) = otc(
        &ws,
        &[
            "new",
            "ledger",
            "--kind",
            "desktop",
            "--in",
            "apps",
            "--with",
            "textkit,validate",
            "--claude-md",
            "--verify",
            "--pin",
            "--git",
        ],
    );
    assert!(ok, "{out}");
    let root = ws.join("apps/ledger");
    let manifest = std::fs::read_to_string(root.join("olang.toml")).unwrap();
    for name in ["loom", "textkit", "validate"] {
        assert!(
            manifest.contains(&format!("shelf = \"{name}\"")),
            "{manifest}"
        );
    }
    assert!(manifest.contains("olang = \""), "{manifest}");
    for rel in [
        "main.ol",
        "core/model.ol",
        "face/app.ol",
        "CLAUDE.md",
        "tools/verify.sh",
    ] {
        assert!(root.join(rel).exists(), "{rel}");
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mode = std::fs::metadata(root.join("tools/verify.sh"))
            .unwrap()
            .permissions()
            .mode();
        assert!(mode & 0o111 != 0, "verify.sh is executable");
    }
    assert!(root.join(".git").exists(), "git init ran");
    let _ = std::fs::remove_dir_all(&ws);
}

/// An empty folder of that name is taken; one with anything in it is not,
/// and an unknown kind says the kinds.
#[test]
fn a_full_folder_and_an_unknown_kind_are_refused() {
    let ws = workspace("refuse");
    std::fs::create_dir_all(ws.join("empty")).unwrap();
    let (out, ok) = otc(&ws, &["new", "empty", "--lib"]);
    assert!(ok, "an empty folder is taken: {out}");
    assert!(ws.join("empty/index.ol").exists());
    let (out, ok) = otc(&ws, &["new", "empty", "--lib"]);
    assert!(!ok);
    assert!(out.contains("already exists"), "{out}");
    let (out, ok) = otc(&ws, &["new", "x", "--kind", "spaceship"]);
    assert!(!ok);
    assert!(out.contains("the kinds are library, cli"), "{out}");
    let (out, ok) = otc(&ws, &["new", "y", "--with", "../geometry"]);
    assert!(!ok);
    assert!(out.contains("by name"), "{out}");
    let _ = std::fs::remove_dir_all(&ws);
}

/// `otc new --kinds --format json` lists what a menu shows.
#[test]
fn the_kinds_are_listed_as_data() {
    let ws = workspace("kinds");
    let (out, ok) = otc(&ws, &["--format", "json", "new", "--kinds"]);
    assert!(ok, "{out}");
    let answer: serde_json::Value = serde_json::from_str(out.trim()).expect(&out);
    assert_eq!(answer["kind"], "kinds");
    assert_eq!(answer["kinds"].as_array().unwrap().len(), 11);
    assert_eq!(answer["kinds"][0]["name"], "library");
    let _ = std::fs::remove_dir_all(&ws);
}
