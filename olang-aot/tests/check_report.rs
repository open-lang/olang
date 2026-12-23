//! What `check` says of each function. A reason has to point at the line
//! that causes it.

use std::path::Path;
use std::process::Command;

fn check(dir: &Path, args: &[&str]) -> (String, i32) {
    let done = Command::new(env!("CARGO_BIN_EXE_olang-aot"))
        .arg("check")
        .arg("main.ol")
        .args(args)
        .current_dir(dir)
        .env("OLANG_AOT_CACHE_DIR", dir.join("cache"))
        .output()
        .unwrap();
    (
        String::from_utf8_lossy(&done.stdout).into_owned(),
        done.status.code().unwrap_or(-1),
    )
}

#[test]
fn each_function_is_typed_or_has_the_line_that_boxes_it() {
    let dir = &std::env::temp_dir().join(format!("olang-aot-check-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(dir);
    std::fs::create_dir_all(dir).unwrap();
    std::fs::write(
        dir.join("sums.ol"),
        "share fn total(xs: [Int]) = fold(xs, 0, (a, x) => a + x)\n\
         share fn any(xs) = len(xs)\n\
         fn alone(n) = n + 1\n",
    )
    .unwrap();
    std::fs::write(dir.join("clock.ol"), "share fn now_ms() = {\n  let x = 1\n  time.monotonic() + x\n}\nshare fn next(n: Int) = n + 1\n").unwrap();
    std::fs::write(dir.join("main.ol"), "use sums\nuse clock\nfn twice(n) = sums.total([n, n])\nprintln(twice(2))\nprintln(sums.any([1]))\nprintln(clock.now_ms() > 0)\n").unwrap();
    let (text, code) = check(dir, &["--format", "json"]);
    assert_eq!(code, 0);
    let report: serde_json::Value = serde_json::from_str(&text).unwrap();
    let of = |name: &str| {
        let files = report["files"].as_array().unwrap().iter();
        let found = files
            .flat_map(|f| f["functions"].as_array().unwrap())
            .find(|f| f["name"] == name)
            .unwrap();
        (
            found["compiled"].as_str().unwrap().to_string(),
            found["reason"]["line"].as_u64(),
            found["reason"]["text"].as_str().unwrap_or("").to_string(),
        )
    };
    assert_eq!(of("total").0, "typed");
    assert_eq!(
        (of("any").1, of("any").2.as_str()),
        (Some(2), "the parameter `xs` has no type")
    );
    assert_eq!(of("now_ms").1, Some(3), "{:?}", of("now_ms"));
    // `next` could be typed, if line 3 did not keep its file boxed
    assert_eq!(of("next").1, Some(3), "{:?}", of("next"));
    assert!(of("next").2.contains("whole file"), "{:?}", of("next"));
    assert_eq!(of("alone").1, Some(3));
    assert_eq!(of("twice").0, "boxed");
    assert!(
        of("twice").2.contains("from another file"),
        "{:?}",
        of("twice")
    );

    let (one, _) = check(dir, &["--file", "sums.ol"]);
    assert!(
        one.starts_with("sums.ol: 1 typed, 2 boxed\n") && !one.contains("twice"),
        "{one}"
    );
    assert_eq!(check(dir, &["--file", "other.ol"]).1, 1);

    std::fs::write(
        dir.join("main.ol"),
        "fn f(n) = n * 2\nfn never(n) = n\nprintln(f(2))\n",
    )
    .unwrap();
    let (text, _) = check(dir, &[]);
    assert!(text.contains("1 typed, 0 boxed, 1 never called"), "{text}");
    let _ = std::fs::remove_dir_all(dir);
}
