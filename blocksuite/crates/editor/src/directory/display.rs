//! The icon of a document link, as `0.27.5` `DocDisplayMetaService.icon$` picks it for
//! inline `@reference` chips and `affine:embed-linked-doc` cards.

use ui_tokens::icons::{
    ALIAS, BLOCK_LINK, IconDef, LINKED_EDGELESS, LINKED_PAGE, TODAY, TOMORROW, YESTERDAY,
};

use super::EditorDocMode;

/// Where a journal document's date falls relative to the host's local today.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum JournalDay {
    Past,
    Today,
    Future,
}

/// What the host knows about a linked document for its link icon.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct EditorDocDisplay {
    /// The primary mode of the document.
    pub mode: EditorDocMode,
    /// Set when the document is a journal.
    pub journal: Option<JournalDay>,
}

/// The icon in front of a link to a document.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum DocLinkIcon {
    #[default]
    LinkedPage,
    LinkedEdgeless,
    Alias,
    BlockLink,
    Journal(JournalDay),
}

impl DocLinkIcon {
    /// Picks the icon in the order of `icon$`: a title alias, a journal, a link to a block or
    /// an element, and then the primary mode of the document.
    pub fn resolve(alias: bool, links_to_node: bool, display: EditorDocDisplay) -> Self {
        match (alias, display.journal, links_to_node, display.mode) {
            (true, ..) => Self::Alias,
            (false, Some(day), ..) => Self::Journal(day),
            (false, None, true, _) => Self::BlockLink,
            (false, None, false, EditorDocMode::Page) => Self::LinkedPage,
            (false, None, false, EditorDocMode::Edgeless) => Self::LinkedEdgeless,
        }
    }

    pub fn def(self) -> &'static IconDef {
        match self {
            Self::LinkedPage => &LINKED_PAGE,
            Self::LinkedEdgeless => &LINKED_EDGELESS,
            Self::Alias => &ALIAS,
            Self::BlockLink => &BLOCK_LINK,
            Self::Journal(JournalDay::Past) => &YESTERDAY,
            Self::Journal(JournalDay::Today) => &TODAY,
            Self::Journal(JournalDay::Future) => &TOMORROW,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doc_link_icon_follows_the_web_priority_order() {
        let display = |mode, journal| EditorDocDisplay { mode, journal };
        let (page, edgeless) = (EditorDocMode::Page, EditorDocMode::Edgeless);
        let today = Some(JournalDay::Today);
        // Rows: alias, link to a node, display, icon name.
        for (alias, node, display, name) in [
            (false, false, display(page, None), "LinkedPageIcon"),
            (false, false, display(edgeless, None), "LinkedEdgelessIcon"),
            (false, true, display(edgeless, None), "BlockLinkIcon"),
            (false, true, display(page, today), "TodayIcon"),
            (
                false,
                false,
                display(page, Some(JournalDay::Past)),
                "YesterdayIcon",
            ),
            (
                false,
                false,
                display(page, Some(JournalDay::Future)),
                "TomorrowIcon",
            ),
            (true, true, display(edgeless, today), "AliasIcon"),
        ] {
            let icon = DocLinkIcon::resolve(alias, node, display);
            assert_eq!(icon.def().name, name, "{alias} {node} {display:?}");
        }
    }
}
