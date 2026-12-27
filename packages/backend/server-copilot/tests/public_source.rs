use std::{fs, path::Path};

#[test]
fn production_sources_exclude_commercial_symbols() {
  let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
  let symbols = [
    "doc_extractor",
    "COPILOT_PROMPT_KID",
    "tiktoken",
    "AFFINE_COPILOT_MANAGED_API_KEY",
    "AFFINE_COPILOT_API_KEY",
    "ExternalPromptBundle",
    "ExternalPromptConfig",
    "affine_commercial",
  ];
  let mut dirs = vec![source];
  while let Some(dir) = dirs.pop() {
    for entry in fs::read_dir(dir).unwrap() {
      let path = entry.unwrap().path();
      if path.is_dir() {
        dirs.push(path);
      } else if path.extension().is_some_and(|ext| ext == "rs") {
        let source = fs::read_to_string(&path).unwrap();
        for symbol in symbols {
          assert!(!source.contains(symbol), "{} contains {symbol}", path.display());
        }
      }
    }
  }
}
