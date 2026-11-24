//! Platforms without a native desktop window yet.

use anyhow::{Result, bail};

use affine_desktop::ShellConfigure;

use crate::launch::LaunchArgs;

/// The native desktop window needs AppKit. Other platforms run the shell headless in tests.
pub fn run(_args: LaunchArgs, _configure: Option<ShellConfigure>) -> Result<()> {
    bail!("the native AFFiNE desktop window runs on macOS only")
}
