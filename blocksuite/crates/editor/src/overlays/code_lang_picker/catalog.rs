//! Shiki-compatible code-block language catalog, alias normalization, and prefix/alias
//! ranking matching BlockSuite `affine-filterable-list`.

/// One code-block language entry with its wire id, display label, and short search aliases.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CodeLanguageSpec {
    pub id: &'static str,
    pub label: &'static str,
    pub aliases: &'static [&'static str],
}

/// Core 25-entry `(wire_id, display_label)` slice kept for callers inspecting the compact list.
pub const CODE_LANGUAGES: &[(&str, &str)] = &[
    ("", "Plain Text"),
    ("rust", "Rust"),
    ("typescript", "TypeScript"),
    ("javascript", "JavaScript"),
    ("python", "Python"),
    ("go", "Go"),
    ("java", "Java"),
    ("c", "C"),
    ("cpp", "C++"),
    ("csharp", "C#"),
    ("swift", "Swift"),
    ("kotlin", "Kotlin"),
    ("html", "HTML"),
    ("css", "CSS"),
    ("json", "JSON"),
    ("yaml", "YAML"),
    ("toml", "TOML"),
    ("sql", "SQL"),
    ("bash", "Bash"),
    ("markdown", "Markdown"),
    ("mermaid", "Mermaid"),
    ("typst", "Typst"),
    ("diff", "Diff"),
    ("graphql", "GraphQL"),
    ("docker", "Dockerfile"),
];

/// Full Shiki-aligned language catalog with prefix-searchable aliases.
pub const CODE_LANGUAGE_CATALOG: &[CodeLanguageSpec] = &[
    CodeLanguageSpec {
        id: "",
        label: "Plain Text",
        aliases: &["plain", "plaintext", "txt", "text"],
    },
    CodeLanguageSpec {
        id: "typescript",
        label: "TypeScript",
        aliases: &["ts", "mts", "cts"],
    },
    CodeLanguageSpec {
        id: "javascript",
        label: "JavaScript",
        aliases: &["js", "mjs", "cjs"],
    },
    CodeLanguageSpec {
        id: "tsx",
        label: "TSX",
        aliases: &["typescriptreact"],
    },
    CodeLanguageSpec {
        id: "jsx",
        label: "JSX",
        aliases: &["javascriptreact"],
    },
    CodeLanguageSpec {
        id: "python",
        label: "Python",
        aliases: &["py", "py3"],
    },
    CodeLanguageSpec {
        id: "rust",
        label: "Rust",
        aliases: &["rs"],
    },
    CodeLanguageSpec {
        id: "go",
        label: "Go",
        aliases: &["golang"],
    },
    CodeLanguageSpec {
        id: "java",
        label: "Java",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "c",
        label: "C",
        aliases: &["h"],
    },
    CodeLanguageSpec {
        id: "cpp",
        label: "C++",
        aliases: &["c++", "cc", "cxx", "hpp"],
    },
    CodeLanguageSpec {
        id: "csharp",
        label: "C#",
        aliases: &["cs", "c#"],
    },
    CodeLanguageSpec {
        id: "swift",
        label: "Swift",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "kotlin",
        label: "Kotlin",
        aliases: &["kt", "kts"],
    },
    CodeLanguageSpec {
        id: "html",
        label: "HTML",
        aliases: &["htm"],
    },
    CodeLanguageSpec {
        id: "css",
        label: "CSS",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "scss",
        label: "SCSS",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "sass",
        label: "Sass",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "less",
        label: "Less",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "json",
        label: "JSON",
        aliases: &["jsonc", "json5"],
    },
    CodeLanguageSpec {
        id: "yaml",
        label: "YAML",
        aliases: &["yml"],
    },
    CodeLanguageSpec {
        id: "toml",
        label: "TOML",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "xml",
        label: "XML",
        aliases: &["svg"],
    },
    CodeLanguageSpec {
        id: "sql",
        label: "SQL",
        aliases: &["mysql", "postgres", "sqlite"],
    },
    CodeLanguageSpec {
        id: "bash",
        label: "Bash",
        aliases: &["sh", "shell", "zsh", "shellscript"],
    },
    CodeLanguageSpec {
        id: "powershell",
        label: "PowerShell",
        aliases: &["ps", "ps1", "pwsh"],
    },
    CodeLanguageSpec {
        id: "markdown",
        label: "Markdown",
        aliases: &["md"],
    },
    CodeLanguageSpec {
        id: "mdx",
        label: "MDX",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "mermaid",
        label: "Mermaid",
        aliases: &["mmd"],
    },
    CodeLanguageSpec {
        id: "typst",
        label: "Typst",
        aliases: &["typ"],
    },
    CodeLanguageSpec {
        id: "latex",
        label: "LaTeX",
        aliases: &["tex"],
    },
    CodeLanguageSpec {
        id: "diff",
        label: "Diff",
        aliases: &["patch"],
    },
    CodeLanguageSpec {
        id: "graphql",
        label: "GraphQL",
        aliases: &["gql"],
    },
    CodeLanguageSpec {
        id: "docker",
        label: "Dockerfile",
        aliases: &["dockerfile"],
    },
    CodeLanguageSpec {
        id: "makefile",
        label: "Makefile",
        aliases: &["make", "mk"],
    },
    CodeLanguageSpec {
        id: "cmake",
        label: "CMake",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "ruby",
        label: "Ruby",
        aliases: &["rb"],
    },
    CodeLanguageSpec {
        id: "php",
        label: "PHP",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "dart",
        label: "Dart",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "elixir",
        label: "Elixir",
        aliases: &["ex", "exs"],
    },
    CodeLanguageSpec {
        id: "erlang",
        label: "Erlang",
        aliases: &["erl"],
    },
    CodeLanguageSpec {
        id: "haskell",
        label: "Haskell",
        aliases: &["hs"],
    },
    CodeLanguageSpec {
        id: "scala",
        label: "Scala",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "clojure",
        label: "Clojure",
        aliases: &["clj", "cljs"],
    },
    CodeLanguageSpec {
        id: "lua",
        label: "Lua",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "perl",
        label: "Perl",
        aliases: &["pl"],
    },
    CodeLanguageSpec {
        id: "r",
        label: "R",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "julia",
        label: "Julia",
        aliases: &["jl"],
    },
    CodeLanguageSpec {
        id: "zig",
        label: "Zig",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "nix",
        label: "Nix",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "solidity",
        label: "Solidity",
        aliases: &["sol"],
    },
    CodeLanguageSpec {
        id: "proto",
        label: "Protocol Buffers",
        aliases: &["protobuf"],
    },
    CodeLanguageSpec {
        id: "prisma",
        label: "Prisma",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "terraform",
        label: "Terraform",
        aliases: &["tf", "hcl"],
    },
    CodeLanguageSpec {
        id: "nginx",
        label: "Nginx",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "ini",
        label: "INI",
        aliases: &["properties", "cfg"],
    },
    CodeLanguageSpec {
        id: "csv",
        label: "CSV",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "vue",
        label: "Vue",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "svelte",
        label: "Svelte",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "astro",
        label: "Astro",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "wgsl",
        label: "WGSL",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "glsl",
        label: "GLSL",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "objc",
        label: "Objective-C",
        aliases: &["objective-c"],
    },
    CodeLanguageSpec {
        id: "objcpp",
        label: "Objective-C++",
        aliases: &["objective-cpp"],
    },
    CodeLanguageSpec {
        id: "asm",
        label: "Assembly",
        aliases: &["nasm"],
    },
    CodeLanguageSpec {
        id: "wasm",
        label: "WebAssembly",
        aliases: &["wat"],
    },
    CodeLanguageSpec {
        id: "groovy",
        label: "Groovy",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "fsharp",
        label: "F#",
        aliases: &["fs", "f#"],
    },
    CodeLanguageSpec {
        id: "ocaml",
        label: "OCaml",
        aliases: &["ml"],
    },
    CodeLanguageSpec {
        id: "scheme",
        label: "Scheme",
        aliases: &["scm"],
    },
    CodeLanguageSpec {
        id: "lisp",
        label: "Common Lisp",
        aliases: &["cl"],
    },
    CodeLanguageSpec {
        id: "fortran",
        label: "Fortran",
        aliases: &["f90"],
    },
    CodeLanguageSpec {
        id: "pascal",
        label: "Pascal",
        aliases: &["pas"],
    },
    CodeLanguageSpec {
        id: "verilog",
        label: "Verilog",
        aliases: &["sv", "systemverilog"],
    },
    CodeLanguageSpec {
        id: "vhdl",
        label: "VHDL",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "bat",
        label: "Batch",
        aliases: &["batch", "cmd"],
    },
    CodeLanguageSpec {
        id: "fish",
        label: "Fish",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "viml",
        label: "VimL",
        aliases: &["vim", "vimscript"],
    },
    CodeLanguageSpec {
        id: "http",
        label: "HTTP",
        aliases: &[],
    },
    CodeLanguageSpec {
        id: "regex",
        label: "RegExp",
        aliases: &["regexp"],
    },
    CodeLanguageSpec {
        id: "log",
        label: "Log",
        aliases: &[],
    },
];

/// Normalize a raw `prop:language` string or alias to its canonical catalog wire id
/// (`"ts"` -> `"typescript"`, `"plain text"` -> `""`, `"dockerfile"` -> `"docker"`).
pub fn canonical_code_language(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty()
        || trimmed.eq_ignore_ascii_case("plain")
        || trimmed.eq_ignore_ascii_case("plain text")
        || trimmed.eq_ignore_ascii_case("plaintext")
    {
        return String::new();
    }
    let lower = trimmed.to_ascii_lowercase();
    for spec in CODE_LANGUAGE_CATALOG {
        if !spec.id.is_empty() && spec.id == lower {
            return spec.id.to_string();
        }
        if spec.aliases.contains(&lower.as_str()) {
            return spec.id.to_string();
        }
        if spec.label.eq_ignore_ascii_case(&lower) {
            return spec.id.to_string();
        }
    }
    lower
}

/// Format a wire `prop:language` value into its capitalized display name (`"rust"` -> `"Rust"`).
pub fn display_code_language(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "Plain Text".to_string();
    }
    let canon = canonical_code_language(trimmed);
    for spec in CODE_LANGUAGE_CATALOG {
        if spec.id == canon {
            return spec.label.to_string();
        }
    }
    let mut chars = trimmed.chars();
    match chars.next() {
        Some(first) => format!("{}{}", first.to_uppercase(), chars.as_str()),
        None => "Plain Text".to_string(),
    }
}

/// Filter [`CODE_LANGUAGE_CATALOG`] by prefix match on id/aliases (rank 0) then display label
/// (rank 1), matching JS `affine-filterable-list`.
pub fn filter_code_languages(query: &str) -> Vec<(&'static str, &'static str)> {
    filter_code_languages_ordered(query, "", &[])
}

/// Filter and rank [`CODE_LANGUAGE_CATALOG`] with active-language pinning and MRU recent history.
///
/// - When `query` is empty: the active `current_lang` is sorted first, followed by `recent_langs`
///   in most-recently-used order, then the remaining catalog entries.
/// - When `query` is non-empty: prefix matches on `id` or `aliases` rank ahead of prefix matches
///   on `label`, with active/recent order breaking ties. Returns an empty list on zero matches.
pub fn filter_code_languages_ordered(
    query: &str,
    current_lang: &str,
    recent_langs: &[String],
) -> Vec<(&'static str, &'static str)> {
    const N: usize = CODE_LANGUAGE_CATALOG.len();
    // The active language has order 0, recent languages 1..=N, and all other languages N + 1.
    const OTHER: u16 = N as u16 + 1;
    let needle = query.trim().to_ascii_lowercase();
    let active = canonical_code_language(current_lang);

    // Give each catalog entry the dense order of its first occurrence in the history.
    let mut recent_order = [OTHER; N];
    let mut next = 1;
    for recent in recent_langs {
        if let Some(idx) = CODE_LANGUAGE_CATALOG
            .iter()
            .position(|spec| spec.id == recent.as_str())
            && recent_order[idx] == OTHER
        {
            recent_order[idx] = next;
            next += 1;
        }
    }

    // Sort key: match rank, then order, then catalog index. The index makes each key unique.
    let mut keys = [0usize; N];
    let mut len = 0;
    for (idx, spec) in CODE_LANGUAGE_CATALOG.iter().enumerate() {
        let match_rank = if needle.is_empty()
            || (!spec.id.is_empty() && spec.id.starts_with(needle.as_str()))
            || spec
                .aliases
                .iter()
                .any(|alias| alias.starts_with(needle.as_str()))
        {
            0
        } else if spec
            .label
            .as_bytes()
            .get(..needle.len())
            .is_some_and(|head| head.eq_ignore_ascii_case(needle.as_bytes()))
        {
            1
        } else {
            continue;
        };
        let order = if spec.id == active {
            0
        } else {
            usize::from(recent_order[idx])
        };
        keys[len] = (match_rank * (N + 2) + order) * N + idx;
        len += 1;
    }
    let keys = &mut keys[..len];
    blocksuite_playground_doc::wasm_sort::sort_unstable(keys);
    keys.iter()
        .map(|key| {
            let spec = &CODE_LANGUAGE_CATALOG[key % N];
            (spec.id, spec.label)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn prefix_and_alias_search_matches_expected_languages() {
        let cases = [
            ("ts", "typescript", "TypeScript"),
            ("js", "javascript", "JavaScript"),
            ("py", "python", "Python"),
            ("rs", "rust", "Rust"),
            ("md", "markdown", "Markdown"),
            ("sh", "bash", "Bash"),
            ("yml", "yaml", "YAML"),
            ("gql", "graphql", "GraphQL"),
        ];
        for (query, expected_id, expected_label) in cases {
            let results = filter_code_languages(query);
            assert!(
                results.first() == Some(&(expected_id, expected_label)),
                "query {query:?} must rank ({expected_id:?}, {expected_label:?}) first, got {:?}",
                results.first()
            );
        }
        assert!(filter_code_languages("zzzz_no_lang").is_empty());
    }

    #[test]
    fn active_language_pins_first_and_recent_languages_follow() {
        let recent = vec!["python".to_string(), "go".to_string()];
        let ordered = filter_code_languages_ordered("", "rust", &recent);
        assert_eq!(ordered[0], ("rust", "Rust"));
        assert_eq!(ordered[1], ("python", "Python"));
        assert_eq!(ordered[2], ("go", "Go"));
    }

    /// The previous implementation: a stable sort of match rank, recent position and index.
    fn reference_order(
        query: &str,
        current_lang: &str,
        recent_langs: &[String],
    ) -> Vec<(&'static str, &'static str)> {
        let needle = query.trim().to_ascii_lowercase();
        let active = canonical_code_language(current_lang);

        let priority_bucket = |id: &str| -> (u8, usize) {
            if id == active {
                (0, 0)
            } else if let Some(pos) = recent_langs.iter().position(|r| r == id) {
                (1, pos)
            } else {
                (2, 0)
            }
        };

        let mut ranked: Vec<(u8, u8, usize, usize, &'static str, &'static str)> = Vec::new();
        for (idx, spec) in CODE_LANGUAGE_CATALOG.iter().enumerate() {
            let match_rank = if needle.is_empty() {
                0
            } else if (!spec.id.is_empty() && spec.id.starts_with(needle.as_str()))
                || spec
                    .aliases
                    .iter()
                    .any(|alias| alias.starts_with(needle.as_str()))
            {
                0
            } else if spec.label.to_ascii_lowercase().starts_with(needle.as_str()) {
                1
            } else {
                continue;
            };
            let (bucket, recent_pos) = priority_bucket(spec.id);
            ranked.push((match_rank, bucket, recent_pos, idx, spec.id, spec.label));
        }
        ranked.sort_by_key(|&(mr, bucket, rpos, idx, _, _)| (mr, bucket, rpos, idx));
        ranked
            .into_iter()
            .map(|(_, _, _, _, id, label)| (id, label))
            .collect()
    }

    #[test]
    fn ordered_filter_matches_the_reference_order_for_query_and_history_tables() {
        let owned = |ids: &[&str]| ids.iter().map(|id| id.to_string()).collect::<Vec<_>>();
        let mut short_queries: Vec<String> =
            ["", " ", "zzzz", "TS", " Py ", "\u{e9}", "plain text"]
                .iter()
                .map(|q| q.to_string())
                .collect();
        let mut full_queries = std::collections::BTreeSet::from(
            ["", " tS ", "\u{56fe}", "zzzz-no-match"].map(String::from),
        );
        for spec in CODE_LANGUAGE_CATALOG {
            for word in [spec.id, spec.label]
                .into_iter()
                .chain(spec.aliases.iter().copied())
            {
                for n in 1..=word.len().min(3) {
                    if word.is_char_boundary(n) {
                        short_queries.push(word[..n].to_string());
                        short_queries.push(word[..n].to_ascii_uppercase());
                    }
                }
                for (n, _) in word.char_indices() {
                    full_queries.insert(word[..n].to_string());
                }
                full_queries.insert(word.to_string());
            }
        }
        short_queries.sort();
        short_queries.dedup();
        let short_histories = [
            owned(&[]),
            owned(&["rust"]),
            owned(&["python", "rust", "python"]),
            owned(&["nope", "typescript", "", "c"]),
            CODE_LANGUAGE_CATALOG
                .iter()
                .rev()
                .take(20)
                .map(|spec| spec.id.to_string())
                .collect(),
        ];
        let full_histories = [owned(&["javascript", "go", "rust", "go"]), owned(&[])];
        let mut long_history = vec!["?".to_string(); 65_538];
        long_history[0] = "yaml".to_string();
        long_history[65_536] = "javascript".to_string();
        long_history[65_537] = "go".to_string();

        let mut cases: Vec<(&str, &str, &[String])> = Vec::new();
        for query in &short_queries {
            for current in ["", "rust", "ts", "Plain", "nope", "typescript", "c"] {
                for history in &short_histories {
                    cases.push((query.as_str(), current, history.as_slice()));
                }
            }
        }
        for query in &full_queries {
            for current in ["", "PY", "plain text", "UNKNOWN", "Rust"] {
                for history in &full_histories {
                    cases.push((query.as_str(), current, history.as_slice()));
                }
            }
        }
        for query in ["", "j", "g"] {
            cases.push((query, "", long_history.as_slice()));
        }
        for (query, current, history) in cases {
            assert_eq!(
                filter_code_languages_ordered(query, current, history),
                reference_order(query, current, history),
                "query {query:?} current {current:?} history length {}",
                history.len()
            );
        }
    }
}
