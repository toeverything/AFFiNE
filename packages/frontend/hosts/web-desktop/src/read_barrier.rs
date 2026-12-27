//! The replica waits for all required reads and for foreground pages to open.

pub(crate) fn blocks(
    outstanding: bool,
    foreground: bool,
    needs_page_hydration: impl FnOnce() -> bool,
) -> bool {
    outstanding || foreground && needs_page_hydration()
}

#[cfg(test)]
mod tests {
    use super::blocks;

    #[test]
    fn web_a_recovered_pending_page_blocks_only_when_it_needs_to_open() {
        for count in [1, 17] {
            for index in 0..count {
                let outstanding = index >= 16;
                assert!(blocks(true, false, || true));
                assert_eq!(blocks(outstanding, false, || true), outstanding);
                assert!(blocks(outstanding, true, || true));
                assert!(!blocks(false, true, || false));
            }
        }
        // The root and tables are stored in the directory. None needs a page to open.
        assert!(blocks(true, true, || false));
        assert!(!blocks(false, true, || false));
    }
}
