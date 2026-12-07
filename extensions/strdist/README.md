# olang-strdist

String distances and nearest-word search for olang, written in Zig: the
first olang extension in Zig, and the example of how to publish one.

```toml
# olang.toml
[extensions]
olang-strdist = "1.2"
```

```bash
olang ext build      # needs Rust and Zig 0.17
```

```olang no-run
println(strdist.levenshtein("kitten", "sitting"))   // 3
println(strdist.damerau("ab", "ba"))                // 1
println(strdist.hamming("karolin", "kathrin"))      // 3
println(strdist.jaro_winkler("martha", "marhta"))   // 0.961...

let idx = strdist.index(["apple", "apply", "maple", "angle"])
println(idx)                        // Index(4 words)
println(idx.closest("appel", 2))    // [("apple", 2), ("apply", 2)]
```

Distances count Unicode code points. `closest` takes an optional limit
(5 when none is given) and stops on Ctrl-C or a budget.

The module is `src/strdist.zig`, written against `olang_ext.zig`;
`build.rs` compiles it with `olang_ext::zig::build` and `src/lib.rs` is
`olang_ext::zig_module!(strdist);`. See [Writing an extension in
Zig](../../docs/extensions.md#writing-an-extension-in-zig).
