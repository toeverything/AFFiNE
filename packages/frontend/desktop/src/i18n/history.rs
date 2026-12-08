//! Copy for the native-only snapshot and diff controls.

pub(crate) const CHANGES: &str = "Changes";
pub(crate) const COLLABORATOR: &str = "Collaborator";
pub(crate) const CLOSE: &str = "Close";
pub(crate) const LOADING: &str = "Loading...";
pub(crate) const LOADING_LIST: &str = "Loading version history...";
pub(crate) const LOADING_SNAPSHOT: &str = "Loading version snapshot...";
pub(crate) const EMPTY_LIST: &str = "No historical versions recorded yet.";
pub(crate) const READ_ONLY: &str = "Read-only snapshot";
pub(crate) const SELECT_PREVIEW: &str = "Select a version from the timeline to preview.";
pub(crate) const SELECT_CHANGES: &str =
    "Select a version to inspect changes against the live page.";
pub(crate) const RESTORE_PROMPT: &str =
    "Restore this version? Your current page state will be archived first.";
pub(crate) const CONFIRM_RESTORE: &str = "Confirm restore";
pub(crate) const RESTORING: &str = "Restoring...";
pub(crate) const EMPTY_SNAPSHOT: &str = "This snapshot has no text blocks.";
pub(crate) const TITLE_CHANGE: &str = "Title change";
pub(crate) const NO_BLOCK_CHANGES: &str =
    "No block differences between the live page and this version.";
pub(crate) const PREVIOUS_PROPERTIES: &str = "Previous properties";
pub(crate) const RESTORED_PROPERTIES: &str = "Restored properties";
pub(crate) const ADDED: &str = "Added";
pub(crate) const REMOVED: &str = "Removed";
pub(crate) const MODIFIED: &str = "Modified";

pub(crate) fn omitted_preview_blocks(shown: usize, omitted: usize) -> String {
    format!("Showing first {shown} blocks ({omitted} more omitted).")
}

pub(crate) fn omitted_diff_blocks(shown: usize, omitted: usize) -> String {
    format!("Showing first {shown} changed blocks ({omitted} more omitted).")
}

pub(crate) fn omitted_diff_lines(omitted: usize) -> String {
    format!("{omitted} more lines omitted.")
}
