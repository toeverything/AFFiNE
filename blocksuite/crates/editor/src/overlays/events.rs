use blocksuite_playground_doc::read::TextAlign as BlockAlign;
use ui::SharedString;
use y_octo::{Any, SessionValue};

use super::{
    ActiveSelection, AttachmentToolbarAction, BlockToolbarSubmenu, BookmarkToolbarAction,
    CalloutAction, CodeMoreActionKind, ContextMenuAction, EmbedToolbarAction, EquationTarget,
    FormatAction, FormatMoreAction, HighlightColor, HostActionRequest, ImageResizeSide,
    ImageToolbarAction, InlineAnchor, KeyboardToolbarAction, LinkEditField, LinkPopupAction,
    LinkedDocSource, Overlays, PdfViewerEvent, SlashCommand, SlashEmbedKind, ToolbarTooltip,
};

/// Actions available for the selected content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SelectionFormatKind {
    Text,
    TextBlocks,
    Blocks,
    /// Text inside one table cell: inline marks, links, and highlight colors only.
    TableCellText,
}

/// Copy, duplicate, or delete a block from a toolbar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BlockMenuAction {
    Duplicate,
    Copy,
    Delete,
}

/// A document edit an overlay asks the view for. The view carries each out through the
/// editor's document session as one undo step.
#[derive(Clone, Debug, PartialEq)]
pub enum DocEdit {
    SetCardAlias {
        block_id: String,
        title: Option<String>,
        description: Option<String>,
    },
    SetProp {
        block_id: String,
        key: &'static str,
        value: Any,
    },
    /// Reorder one or more blocks as one atomic undo step before `insert_index` in `parent_id`.
    ReorderMany {
        parent_id: String,
        child_ids: Vec<String>,
        insert_index: usize,
    },
    /// Insert an empty sibling paragraph below `block_id` (after a collapsed heading section).
    InsertParagraphBelow { block_id: String },
    Slash {
        block_id: String,
        command: SlashCommand,
        /// Whether the command was typed into the block after a `/`, which goes first.
        typed: bool,
    },
    /// Toggle an inline mark over the text selection.
    Mark(&'static str),
    /// Convert the selected block(s) via desktop `FormatToolbar`'s `Turn into ▾` dropdown.
    TurnInto(SlashCommand),
    /// Set or clear a rich-text `color` or `background` highlight mark over the selection.
    ColorMark {
        key: &'static str,
        value: Option<&'static str>,
    },
    /// Align the selected blocks.
    Align(BlockAlign),
    /// Link the text selection to a URL, or clear its link, optionally updating display text.
    Link {
        url: Option<String>,
        /// When editing an existing uniform link, preserves peer edits outside sub-ranges still
        /// matching `expected_prev_url`.
        expected_prev_url: Option<String>,
        /// Original selected text when the dual-field `Text` + `Link` editor opened, used to
        /// abort stale display-text replacement if a peer modified or partially unlinked the span.
        expected_prev_text: Option<String>,
        /// Optional updated display text from the dual-field `Text` + `Link` editor.
        /// Exact link ranges originally selected in a table cell.
        expected_prev_links: Option<super::SelectionLinkSpans>,
        /// The Page text under the new-link field when it opened; the link is written only
        /// while the live selection still reads the same text and links.
        expected_page_text: Option<Vec<super::SelectedBlockText>>,
        display_text: Option<String>,
    },
    /// Convert the current text selection into an inline LaTeX equation and open `EquationEditor`.
    InlineEquationFromSelection,
    /// Ask for the title of a new linked document for the selected blocks.
    CreateLinkedDocFromSelection,
    /// Move `source` into a new linked document titled `title` and put a card in its place.
    CreateLinkedDoc {
        source: LinkedDocSource,
        title: String,
    },
    /// Create a simple `affine:table` block from the current selection.
    CreateTableFromSelection,
    /// Execute a command from the desktop formatting toolbar's `More (...)` dropdown.
    FormatMore(FormatMoreAction),
    /// Commit a LaTeX equation string to a block or inline target.
    Equation {
        target: EquationTarget,
        latex: String,
    },
    /// Insert a validated `affine:bookmark` block below `block_id`.
    Bookmark {
        block_id: String,
        url: String,
        remove_empty_block: bool,
    },
    /// Set or clear the Callout's BlockSuite `IconData`.
    SetCalloutIcon {
        block_id: String,
        value: SessionValue,
    },
    /// Update custom alias (`reference.title`) on an inline `@reference` chip as one undo step.
    SetReferenceAlias {
        anchor: InlineAnchor,
        alias: Option<String>,
    },
}

/// Per-block UI flags for embedded audio hit targets and the rate menu.
#[derive(Clone, Debug, PartialEq)]
pub struct AudioOverlayUiState {
    pub rate: f32,
    pub is_ready: bool,
    /// Error text of a player that can load again. The Reload button follows it.
    pub reload_error: Option<SharedString>,
}

/// Actions for embedded audio controls.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum AudioOverlayAction {
    TogglePlay,
    SeekStart(f32),
    SetRate(f32),
    Reload,
}

/// Something that happened to the overlays: input routed by the view, or a call of the
/// public API (`PlaygroundView::dispatch_overlay`). Pointer positions are in window space.
#[derive(Clone, Debug, PartialEq)]
pub enum OverlayEvent {
    PointerMoved {
        x: f32,
        y: f32,
        /// Whether the primary button is held.
        pressed: bool,
    },
    PointerUp,
    /// Open the slash menu for a block with a filter of its own, anchored live to the caret of
    /// `utf16_offset`.
    OpenSlashMenu {
        block_id: String,
        utf16_offset: usize,
    },
    /// Replace the slash menu's filter. `in_document` says the filter is text typed into
    /// the block after its `/`.
    SetSlashQuery {
        query: String,
        in_document: bool,
    },
    CloseSlashMenu,
    SlashHover(usize),
    SlashExecute(usize),
    SlashSubmenuHover(usize),
    SlashSubmenuExecute(usize),
    SlashScroll(f32),
    /// Scroll the formatting toolbar `Highlight` dropdown by a wheel delta (logical px).
    HighlightMenuScroll(f32),
    /// Scroll the formatting toolbar More menu.
    FormatMoreMenuScroll(f32),
    /// Scroll the active formatting toolbar submenu (`Turn into` / `Align`) by a wheel delta.
    FormatSubmenuScroll(f32),
    /// Set or clear the editor's text selection.
    SetSelection(Option<ActiveSelection>),
    Format(FormatAction),
    CreateComment,
    /// Run the host action at this index of the formatting toolbar.
    HostAction(usize),
    /// A leading action on the keyboard toolbar.
    KeyboardToolbarHostAction(&'static str),
    /// Run the host action at `index` of the desktop `affine:code` hover toolbar.
    CodeToolbarHostAction {
        block_id: String,
        index: usize,
    },
    /// Run the host action at `index` of `overlay.image_toolbar`.
    ImageToolbarHostAction {
        block_id: String,
        index: usize,
    },
    /// Execute a block conversion from desktop `FormatToolbar`'s `Turn into ▾` dropdown.
    FormatTurnInto(SlashCommand),
    /// Apply or clear a foreground text color from desktop `FormatToolbar`'s `Highlight` palette.
    FormatTextColor(HighlightColor),
    /// Apply or clear a background highlight color from desktop `FormatToolbar`'s `Highlight` palette.
    FormatBgColor(HighlightColor),
    /// Execute a command from desktop `FormatToolbar`'s `More (...)` dropdown.
    FormatMore(FormatMoreAction),
    /// Focus either the `Text` or `Url` input inside the dual-field `LinkBar`.
    FocusLinkField(LinkEditField),
    /// Focus a link field and place its caret at a UTF-16 offset.
    LinkFieldClick {
        field: LinkEditField,
        offset: usize,
        extend: bool,
    },
    LinkApply,
    LinkRemove,
    /// Text pasted into the link field.
    Paste(String),
    ToggleChecked(String),
    ToggleCollapsed(String),
    CopyCode(String),
    /// Toggle `prop:wrap` on an `affine:code` block as one undo step.
    ToggleCodeWrap(String),
    /// Cycle or update `prop:language` on an `affine:code` block as one undo step.
    SetCodeLanguage {
        block_id: String,
        language: String,
    },
    /// Open or toggle the searchable code-block language picker.
    OpenCodeLangPicker(String),
    /// Scroll the searchable code-block language picker list by `delta_y` logical pixels.
    /// `pointer_y` is the resting pointer below the top of the list, when it is over the list.
    CodeLangPickerScroll {
        delta_y: f32,
        pointer_y: Option<f32>,
    },
    /// Synchronize the focused row index of the code-block language picker on pointer hover.
    CodeLangPickerHover(usize),
    /// Set the horizontal scroll offset of a wide code, table, or database block.
    SetBlockScrollX {
        block_id: String,
        scroll_x: f32,
    },
    /// Start dragging a wide block's horizontal scrollbar thumb (or track jump + drag).
    StartBlockHScrollDrag {
        block_id: String,
        pointer_x: f32,
        scroll_x: f32,
        track_travel: f32,
        max_scroll_x: f32,
    },
    /// Dismiss the searchable code-block language picker.
    CloseCodeLangPicker,
    /// Toggle `prop:lineNumber` on an `affine:code` block as one undo step.
    ToggleCodeLineNumber(String),
    /// Toggle `prop:collapsed` (8-line fold) on an `affine:code` block as one undo step.
    ToggleCodeCollapsed(String),
    /// Select a single block into `block_selection` (e.g., first click on block LaTeX / Bookmark / Callout).
    SelectBlock(String),
    /// Open the fullscreen image Lightbox for `block_id`.
    OpenImageLightbox(String),
    /// Adjust image Lightbox zoom (`0.0` fits the image to the screen again).
    ImageLightboxZoom(f32),
    /// Show the Lightbox image at its natural size (`Reset scale`, the `100%` button).
    ImageLightboxActualSize,
    /// Pan the zoomed image inside the open Lightbox by `(dx, dy)` logical px.
    ImageLightboxPan {
        dx: f32,
        dy: f32,
    },
    /// Begin pointer drag-pan inside the open Lightbox at window-space `(x, y)`.
    ImageLightboxDragStart {
        x: f32,
        y: f32,
    },
    /// Continue pointer drag-pan inside the open Lightbox at window-space `(x, y)`.
    ImageLightboxDragMove {
        x: f32,
        y: f32,
    },
    /// Finish pointer drag-pan inside the open Lightbox.
    ImageLightboxDragEnd,
    /// Click on the Lightbox backdrop (closes unless suppressed by an active drag).
    ImageLightboxBackdropClick,
    /// Scroll the touch bottom context bar (`image_toolbar` / `bookmark_toolbar` / `callout_toolbar`).
    TouchContextBarScroll(f32),
    /// Close the fullscreen image Lightbox.
    CloseImageLightbox,
    /// Open a Bookmark block's external URL.
    OpenBookmarkUrl(String),
    /// Execute a command from `overlay.bookmark_toolbar`.
    BookmarkToolbarAction {
        block_id: String,
        action: BookmarkToolbarAction,
    },
    /// Execute a command from `overlay.callout_toolbar` or `overlay.callout_icon_picker`.
    CalloutAction {
        block_id: String,
        action: CalloutAction,
    },
    /// Dismiss the Callout emoji/icon picker.
    CloseCalloutIconPicker,
    /// Toggle transient visual preview mode on a `mermaid`, `typst`, or `html` code block.
    ToggleCodePreview(String),
    /// Click or activate an external embed card (`Idle` -> `Selected` -> `Active`).
    ExternalEmbedInteract {
        block_id: String,
        activate: bool,
    },
    DragStart(String),
    /// Pointer press on the gutter drag handle: drag after the threshold, or select on click.
    DragHandlePress {
        block_id: String,
        anchor: (f32, f32),
    },
    /// Click on the `+` quick-insert button beside the drag handle.
    AddBlockBelow(String),
    /// Begin a Page-margin marquee selection (`PageDraggingArea`) at window coordinates `(x, y)`.
    MarqueeStart {
        x: f32,
        y: f32,
    },
    /// Scroll the rows of an `Open ▾` menu that a short window clips by a wheel delta.
    OpenDocMenuScroll {
        delta: f32,
    },
    /// Open the `@` linked-document picker with an initial query.
    OpenLinkedDocMenu {
        block_id: String,
        query: String,
    },
    /// Update the open `@` linked-document picker query.
    SetLinkedDocQuery(String),
    /// Hover a row in the open `@` linked-document picker (`0..items.len()` or `items.len()` for Create).
    LinkedDocHover(usize),
    /// Select a row in the open `@` linked-document picker (`0..items.len()` inserts existing doc chip;
    /// `items.len()` creates a new linked doc and inserts its chip).
    LinkedDocSelect(usize),
    LinkedDocClick(String),
    /// Scroll the `@` linked-document picker list vertically by `delta` px.
    LinkedDocScroll(f32),
    /// Expand the `@` linked-document picker to load/show all remaining documents.
    LinkedDocExpandMore,
    /// Dismiss the `@` linked-document picker.
    CloseLinkedDocMenu,
    /// Step, toggle month/year view, or reset the `@` journal date picker popover.
    LinkedDocDatePickerAction(super::LinkedDocDatePickerAction),
    /// Pick a specific civil day index in the `@` journal date picker and insert its chip.
    LinkedDocPickDate(i64),
    /// Dismiss the `@` journal date picker without modifying the document.
    CloseLinkedDocDatePicker,
    /// Dismiss the lightweight link / `@reference` capsule.
    CloseLinkPopup,
    /// Execute an action from the lightweight link / `@reference` capsule.
    LinkPopupAction(LinkPopupAction),
    /// Create a linked document (or convert a line to a linked doc) through the host directory
    /// and insert its `LinkedPage` inline reference chip into `block_id` as one undo step.
    CreateLinkedDoc {
        block_id: String,
        title: String,
        mode: crate::directory::EditorDocMode,
        intent_id: Option<String>,
    },
    /// Open the equation editor for a block or inline latex target.
    OpenEquationEditor {
        target: EquationTarget,
        initial: String,
    },
    /// Commit the equation editor's current LaTeX string.
    EquationApply,
    /// Click inside the multiline equation editor at window coordinates `(x, y)`.
    EquationClick {
        x: f32,
        y: f32,
        shift: bool,
    },
    /// Dismiss the equation editor without committing.
    CloseEquationEditor,
    /// Dismiss the inline link edit bar without changing the document or selection.
    CloseLinkField,
    /// Open the bookmark URL prompt anchored to `block_id`.
    OpenBookmarkPrompt {
        block_id: String,
    },
    /// Toggle the code block `⋮` More menu for `block_id` (anchored dynamically each frame).
    ToggleCodeMoreMenu(String),
    /// Dismiss the code block `⋮` More menu.
    CloseCodeMoreMenu,
    /// Execute an action from the code block `⋮` More menu.
    CodeMoreAction {
        block_id: String,
        action: CodeMoreActionKind,
    },
    /// Focus the in-place caption editor for `block_id` (toolbar Caption button).
    EditCaption {
        block_id: String,
    },
    /// Pointer press inside a block's in-place caption slot.
    CaptionMouseDown {
        block_id: String,
        screen_pos: (f32, f32),
        click_count: usize,
        shift: bool,
    },
    /// Commit the bookmark URL prompt (no-op if empty/invalid or unchanged).
    BookmarkApply,
    CardAliasClick {
        field: super::CardAliasField,
        offset: usize,
        shift: bool,
    },
    /// Extend multiline card description selection while dragging the pointer.
    CardAliasDragMove {
        x: f32,
        y: f32,
    },
    /// Finish pointer drag selection inside the card description field.
    CardAliasDragEnd,
    /// Scroll the multiline card description box vertically without moving its caret.
    CardAliasScroll(f32),
    CardAliasReset,
    /// Dismiss the bookmark URL prompt without mutating the document.
    CloseBookmarkPrompt,
    /// A press on the mask of the new-link popover: close it and clear the selection.
    DismissLinkCreate,
    /// Select an `affine:image` block in Page mode.
    SelectImageBlock(String),
    /// Begin dragging an `affine:image` corner resize handle at window x `start_x`.
    ImageResizeStart {
        block_id: String,
        side: ImageResizeSide,
        start_x: f32,
    },
    /// Execute a command from the floating `overlay.image_toolbar`.
    ImageToolbarAction {
        block_id: String,
        action: ImageToolbarAction,
    },
    /// Insert a decoded image blob chosen from the host file picker as an `affine:image` block.
    InsertImageBytes {
        bytes: Vec<u8>,
        caption: String,
    },
    /// Insert an arbitrary attachment file blob under its content-addressed `sourceId`.
    InsertAttachmentBytes {
        name: String,
        mime_type: String,
        bytes: Vec<u8>,
    },
    /// Scroll the horizontal mobile keyboard toolbar strip by `delta_x` px.
    KeyboardToolbarScroll(f32),
    /// Scroll the active mobile keyboard tool panel (`+`, `Turn into`, or `Highlight`) by `delta_y` px.
    KeyboardToolbarPanelScroll(f32),
    /// Trigger one action button on the mobile bottom keyboard toolbar.
    KeyboardToolbar(KeyboardToolbarAction),
    /// Focus an `affine:table` cell in place for live `Y.Text` CRDT editing.
    FocusTableCell {
        block_id: String,
        row_id: String,
        column_id: String,
        screen_pos: Option<(f32, f32)>,
    },
    /// Pointer press on an `affine:table` cell (supports click, double/triple click, Shift+click, drag).
    TableCellMouseDown {
        block_id: String,
        row_id: String,
        column_id: String,
        screen_pos: (f32, f32),
        click_count: usize,
        shift: bool,
    },
    /// Trigger an action on an embedded audio attachment block.
    Audio {
        block_id: String,
        action: AudioOverlayAction,
    },
    AttachmentPdfPage {
        block_id: String,
        delta: i32,
    },
    SelectAttachmentBlock(String),
    AttachmentToolbarAction {
        block_id: String,
        action: AttachmentToolbarAction,
    },
    PdfViewer(PdfViewerEvent),
    /// Open the target document of an `affine:embed-linked-doc` or `affine:embed-synced-doc` card.
    OpenEmbedDoc {
        page_id: String,
    },
    /// Switch to Edgeless mode and fit the camera to the `Frame` / `Group` referenced by an
    /// `affine:surface-ref` card.
    JumpToSurfaceRef {
        reference: String,
    },
    /// Touch long-press at window coordinates `(x, y)` to select the ICU word under the finger.
    LongPressWord {
        x: f32,
        y: f32,
    },
    /// Open the desktop right-click context menu at window coordinates `(x, y)`.
    OpenContextMenu {
        x: f32,
        y: f32,
    },
    /// Dismiss the desktop right-click context menu.
    CloseContextMenu,
    /// Execute a command from the desktop right-click context menu.
    ContextMenuAction(ContextMenuAction),
    /// Update or clear the active hover tooltip for a toolbar button.
    SetToolbarTooltip(Option<ToolbarTooltip>),
    /// Toggle a dropdown submenu on a block or inline toolbar.
    ToggleBlockSubmenu(BlockToolbarSubmenu),
    /// Close the open block or inline toolbar submenu after a press outside it.
    CloseBlockSubmenu,
    /// Execute a command from `overlay.embed_toolbar`.
    EmbedToolbarAction {
        block_id: String,
        action: EmbedToolbarAction,
    },
}

impl OverlayEvent {
    /// Whether this event ends the open toolbar submenu: a toolbar action, a press outside the
    /// submenu, the link popup closing, or a new selection.
    pub fn closes_block_submenu(&self) -> bool {
        matches!(
            self,
            Self::CloseBlockSubmenu
                | Self::Audio { .. }
                | Self::EmbedToolbarAction { .. }
                | Self::BookmarkToolbarAction { .. }
                | Self::ImageToolbarAction { .. }
                | Self::ImageToolbarHostAction { .. }
                | Self::CalloutAction { .. }
                | Self::LinkPopupAction(_)
                | Self::CloseLinkPopup
                | Self::SelectBlock(_)
                | Self::SetSelection(_)
        )
    }
}

/// What the view has to do after an [`OverlayEvent`] or a key.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct OverlayEffects {
    /// Edits to carry out, in order.
    pub edits: Vec<DocEdit>,
    /// Text to put on the clipboard.
    pub clipboard: Option<String>,
    /// Start a [`COPIED_MS`] timer on the scheduler clock and report its end with
    /// [`Overlays::copied_expired`] and this generation.
    pub copied_timer: Option<u64>,
    /// Read the clipboard into the link field.
    pub paste: bool,
    /// Desktop context-menu command triggered via keyboard (`Enter`).
    pub context_menu_action: Option<ContextMenuAction>,
    /// Select the block under a clicked drag handle.
    pub select_block: Option<String>,
    /// Replace `block_selection` live during Page-margin marquee selection (`PageDraggingArea`).
    pub set_block_selection: Option<Vec<String>>,
    /// Local-only collapse toggle for non-heading `Paragraph`/`Quote` blocks (zero CRDT write).
    pub toggle_local_collapse: Option<String>,
    /// External embed insertion requested by the single-line URL prompt:
    /// `(block_id, kind, url, remove_empty_block)`.
    pub embed_insert: Option<(String, SlashEmbedKind, String, bool)>,
    /// Schedule a one-shot 800 ms wakeup so the Slash preview card opens without extra pointer moves.
    pub slash_preview_timer: bool,
    /// Restore keyboard focus to the playground editor after an overlay commits or closes.
    pub restore_editor_focus: bool,
    /// Clear the editor's selection, as the new-link popover does when it is cancelled.
    pub clear_selection: bool,
    /// A host action that the user started.
    pub host_action: Option<HostActionRequest>,
    pub redraw: bool,
    /// Whether a key was consumed.
    pub handled: bool,
}

impl Overlays {
    /// Close the topmost transient overlay for a platform Back action.
    /// Returns `Some(true)` when text-input focus changed, `Some(false)` when a non-input
    /// overlay closed, or `None` when no transient overlay was open.
    pub fn dismiss_transient_for_back(&mut self, now_ms: f64) -> Option<bool> {
        if self.close_image_lightbox(now_ms) || self.close_callout_icon_picker() {
            return Some(false);
        }
        if self.close_code_lang_picker(now_ms) {
            return Some(true);
        }
        if self.bookmark_prompt().is_some() {
            self.close_bookmark_prompt_at(now_ms);
            return Some(true);
        }
        if self.link_field().is_some() {
            self.close_link_field();
            return Some(true);
        }
        if self.close_toolbar_submenu() || self.close_link_popup(now_ms) {
            return Some(false);
        }
        if self.keyboard_toolbar_active_panel().is_some() {
            self.close_keyboard_toolbar_panel();
            return Some(false);
        }
        if self.close_linked_doc_date_picker(now_ms) {
            return Some(false);
        }
        if self.close_slash(now_ms)
            | self.close_linked_doc(now_ms)
            | self.close_context_menu(now_ms)
        {
            return Some(false);
        }
        None
    }
}
