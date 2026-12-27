//! `audit-frames`: audit a JSON object of `{ name: FrameSnapshot }` and print
//! `{ name: [AuditViolation] }`. Violations are data. Only unreadable input fails.

use std::{collections::BTreeMap, error::Error, fs::File, io::BufReader, process::ExitCode};

use frame_audit::{AuditViolation, FrameSnapshot, audit_frame_snapshot};

fn main() -> ExitCode {
  let args: Vec<String> = std::env::args().skip(1).collect();
  let [flag, path] = args.as_slice() else {
    eprintln!("usage: audit-frames --frames <path>");
    return ExitCode::from(2);
  };
  if flag != "--frames" {
    eprintln!("usage: audit-frames --frames <path>");
    return ExitCode::from(2);
  }
  match audit(path) {
    Ok(json) => {
      println!("{json}");
      ExitCode::SUCCESS
    }
    Err(e) => {
      eprintln!("{path}: {e}");
      ExitCode::FAILURE
    }
  }
}

fn audit(path: &str) -> Result<String, Box<dyn Error>> {
  let frames: BTreeMap<String, FrameSnapshot> = serde_json::from_reader(BufReader::new(File::open(path)?))?;
  let report: BTreeMap<&str, Vec<AuditViolation>> = frames
    .iter()
    .map(|(name, frame)| (name.as_str(), audit_frame_snapshot(frame)))
    .collect();
  Ok(serde_json::to_string(&report)?)
}
