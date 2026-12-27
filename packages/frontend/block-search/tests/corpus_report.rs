//! Size and time of the block index over text of this repository: the product strings of five
//! locales and the Markdown documents. Run it for a report:
//!
//! ```sh
//! cargo test --locked --release -p affine-block-search --features index --test corpus_report \
//!     -- --ignored --nocapture
//! ```

use std::{
    fs,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use affine_block_search::{BlockIndex, BlockIndexOptions};

/// The product strings of one document.
const STRINGS_PER_DOC: usize = 50;
const LOCALES: [&str; 5] = ["en", "zh-Hans", "zh-Hant", "ja", "ko"];
const REPLACE_RUNS: usize = 200;

type Doc = (String, Vec<(String, String)>);

fn strings(value: &serde_json::Value, out: &mut Vec<String>) {
    match value {
        serde_json::Value::String(text) if !text.trim().is_empty() => out.push(text.clone()),
        serde_json::Value::Object(map) => map.values().for_each(|value| strings(value, out)),
        _ => {}
    }
}

fn markdown_files(dir: &Path, out: &mut Vec<PathBuf>) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    for path in paths {
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("");
        if path.is_dir() {
            if !matches!(name, "node_modules" | "target" | ".git" | "dist") {
                markdown_files(&path, out);
            }
        } else if name.ends_with(".md") {
            out.push(path);
        }
    }
}

fn blocks(texts: impl IntoIterator<Item = String>) -> Vec<(String, String)> {
    texts
        .into_iter()
        .enumerate()
        .map(|(at, text)| (format!("b{at}"), text))
        .collect()
}

fn corpus() -> Vec<Doc> {
    let frontend = Path::new(env!("CARGO_MANIFEST_DIR")).join("..");
    let mut docs = Vec::new();
    for locale in LOCALES {
        let path = frontend.join(format!("i18n/src/resources/{locale}.json"));
        let json: serde_json::Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
        let mut texts = Vec::new();
        strings(&json, &mut texts);
        for (at, chunk) in texts.chunks(STRINGS_PER_DOC).enumerate() {
            docs.push((format!("{locale}-{at}"), blocks(chunk.to_vec())));
        }
    }
    let mut files = Vec::new();
    for dir in [
        "../../docs",
        "../../packages",
        "../../blocksuite",
        "../../tools",
    ] {
        markdown_files(&frontend.join("..").join(dir), &mut files);
    }
    for (at, file) in files.iter().enumerate() {
        let Ok(text) = fs::read_to_string(file) else {
            continue;
        };
        let lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
        docs.push((format!("md-{at}"), blocks(lines.map(str::to_owned))));
    }
    docs
}

fn ms(duration: Duration) -> f64 {
    duration.as_secs_f64() * 1_000.0
}

fn median(mut runs: Vec<Duration>) -> Duration {
    runs.sort();
    runs[runs.len() / 2]
}

#[test]
#[ignore = "a report, run it by name"]
fn report_index_size_and_time_with_and_without_pinyin() {
    let docs = corpus();
    let block_count: usize = docs.iter().map(|(_, blocks)| blocks.len()).sum();
    let text_bytes: usize = docs
        .iter()
        .flat_map(|(_, blocks)| blocks)
        .map(|(_, text)| text.len())
        .sum();
    let largest = docs
        .iter()
        .max_by_key(|(_, blocks)| blocks.iter().map(|(_, text)| text.len()).sum::<usize>())
        .unwrap();
    println!(
        "corpus: {} docs, {block_count} blocks, {:.1} KB of text; largest doc: {} blocks, {:.1} KB",
        docs.len(),
        text_bytes as f64 / 1024.0,
        largest.1.len(),
        largest.1.iter().map(|(_, text)| text.len()).sum::<usize>() as f64 / 1024.0,
    );
    println!(
        "| pinyin | memory_usage_bytes | .memidx | full build | checkpoint | cold restore | largest doc replace median | P95 | search `doc` | search `wendang` |"
    );
    println!("|---|---|---|---|---|---|---|---|---|---|");
    for pinyin in [true, false] {
        let options = BlockIndexOptions {
            pinyin,
            ..BlockIndexOptions::default()
        };
        let build = || {
            let started = Instant::now();
            let mut index = BlockIndex::new(options).unwrap();
            for (at, (doc_id, blocks)) in docs.iter().enumerate() {
                index
                    .replace_doc(doc_id, at as i64, blocks.clone())
                    .unwrap();
            }
            (index, started.elapsed())
        };
        let mut builds = Vec::new();
        let mut index = build().0;
        for _ in 0..3 {
            let (built, took) = build();
            index = built;
            builds.push(took);
        }
        assert_eq!(index.block_count(), block_count);
        let memory = index.memory_usage_bytes();

        let started = Instant::now();
        let (_, bytes) = index.checkpoint().unwrap();
        let checkpoint = started.elapsed();
        let restores: Vec<_> = (0..5)
            .map(|_| {
                let started = Instant::now();
                let restored = BlockIndex::from_checkpoint(options, &bytes).unwrap();
                let took = started.elapsed();
                assert_eq!(restored.stamps().len(), docs.len());
                took
            })
            .collect();

        let mut replaces: Vec<_> = (0..REPLACE_RUNS)
            .map(|run| {
                let blocks = largest.1.clone();
                let started = Instant::now();
                index
                    .replace_doc(&largest.0, -(run as i64) - 1, blocks)
                    .unwrap();
                started.elapsed()
            })
            .collect();
        replaces.sort();
        let p95 = replaces[REPLACE_RUNS * 95 / 100];

        // One large page: every Simplified Chinese product string.
        let large: Vec<_> = docs
            .iter()
            .filter(|(doc_id, _)| doc_id.starts_with("zh-Hans-"))
            .flat_map(|(_, blocks)| blocks.iter().map(|(_, text)| text.clone()))
            .collect();
        let large = blocks(large);
        let mut large_replaces: Vec<_> = (0..40)
            .map(|run| {
                let blocks = large.clone();
                let started = Instant::now();
                index.replace_doc("large", run, blocks).unwrap();
                started.elapsed()
            })
            .collect();
        large_replaces.sort();
        println!(
            "pinyin {pinyin}: one page of {} blocks, replace median {:.1} ms, P95 {:.1} ms",
            large.len(),
            ms(large_replaces[20]),
            ms(large_replaces[38]),
        );
        index.remove_doc("large").unwrap();

        let search = |query: &str| {
            let runs: Vec<_> = (0..20)
                .map(|_| {
                    let started = Instant::now();
                    let hits = index.search(query, 120).unwrap();
                    (started.elapsed(), hits.len())
                })
                .collect();
            let hits = runs[0].1;
            (median(runs.into_iter().map(|run| run.0).collect()), hits)
        };
        let (latin, latin_hits) = search("doc");
        let (pinyin_query, pinyin_hits) = search("wendang");
        assert!(latin_hits > 0);
        println!(
            "| {pinyin} | {memory} ({:.2} MB) | {} ({:.2} MB) | {:.1} ms | {:.1} ms | {:.1} ms | {:.3} ms | {:.3} ms | {:.3} ms ({latin_hits} hits) | {:.3} ms ({pinyin_hits} hits) |",
            memory as f64 / 1_048_576.0,
            bytes.len(),
            bytes.len() as f64 / 1_048_576.0,
            ms(median(builds)),
            ms(checkpoint),
            ms(median(restores)),
            ms(replaces[REPLACE_RUNS / 2]),
            ms(p95),
            ms(latin),
            ms(pinyin_query),
        );
    }
}
