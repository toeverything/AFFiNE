//! Platforms without a native desktop window yet.

use anyhow::{Result, bail};

use crate::launch::LaunchArgs;

/// The native desktop window needs AppKit. Other platforms run the shell headless in tests.
pub fn run(_args: LaunchArgs) -> Result<()> {
    bail!("the native AFFiNE desktop window runs on macOS only")
}
