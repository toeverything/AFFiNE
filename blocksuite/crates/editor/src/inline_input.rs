//! UTF-16 input buffer of `ui_kit` with CRDT anchors, for inline editors over shared text.

use y_octo::RelativePosition;

pub use ui_kit::inline_input::*;

/// [`Utf16ImeBuffer`] paired with CRDT `RelativePosition` anchors for both selection and
/// active IME preedit replacement range. Shared by `EdgelessLabelEditor` and `InlineTableCell`.
#[derive(Clone, Debug)]
pub struct AnchoredInlineInput {
    pub input: Utf16ImeBuffer,
    pub anchors: Option<(RelativePosition, RelativePosition)>,
    pub preedit_anchors: Option<(RelativePosition, RelativePosition)>,
}

impl AnchoredInlineInput {
    pub fn new(initial: String, multiline: bool) -> Self {
        Self {
            input: Utf16ImeBuffer::new(initial, multiline),
            anchors: None,
            preedit_anchors: None,
        }
    }

    pub fn clear_preedit_anchors(&mut self) {
        self.preedit_anchors = None;
    }

    /// Re-encode selection and active preedit replacement anchors via `encode`.
    pub fn update_anchors(&mut self, encode: impl Fn(usize) -> Option<RelativePosition>) {
        let sel = self.input.selection.clone();
        self.anchors = encode(sel.start).zip(encode(sel.end));
        self.preedit_anchors = self
            .input
            .preedit
            .as_ref()
            .and_then(|p| encode(p.replacement.start).zip(encode(p.replacement.end)));
    }

    /// Reconcile committed text, selection, and active preedit replacement range after a
    /// remote update or Undo/Redo using `resolve`, then clamp to UTF-16 length.
    pub fn reconcile_from_text(
        &mut self,
        latest: String,
        resolve: impl Fn(&RelativePosition) -> Option<usize>,
    ) {
        let resolve_pair = |pair: &Option<(RelativePosition, RelativePosition)>| {
            let (a, b) = pair.as_ref()?;
            let s = resolve(a)?;
            let e = resolve(b)?;
            Some(s.min(e)..s.max(e))
        };
        let resolved_sel = resolve_pair(&self.anchors);
        let resolved_pre = resolve_pair(&self.preedit_anchors);
        self.input.text = latest;
        let len = utf16_len(&self.input.text);
        self.input.selection = match resolved_sel {
            Some(r) => r.start.min(len)..r.end.min(len),
            None => self.input.selection.start.min(len)..self.input.selection.end.min(len),
        };
        if let Some(pre) = &mut self.input.preedit {
            pre.replacement = match resolved_pre {
                Some(r) => r.start.min(len)..r.end.min(len),
                None => pre.replacement.start.min(len)..pre.replacement.end.min(len),
            };
        }
    }
}
