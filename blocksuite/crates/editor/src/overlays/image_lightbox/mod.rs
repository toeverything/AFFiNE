//! Fullscreen image preview Lightbox (`overlay.image_lightbox`) opened by double-clicking
//! an `affine:image` block, with uniform aspect-preserving zoom (`25%..400%`), viewport clipping
//! and pan, mouse-wheel zoom, modal key capture, and the AFFiNE `0.27.5` `ImagePreviewModal`
//! action bar: `‹ n/total ›` over the sibling images │ `Fit` `−` `scale%` `+` │ `Download`
//! `Copy` │ `Delete`, plus the peek view `Close` button.

use blocksuite_playground_doc::read::{BlockContent, BlockNode};

use super::*;

mod render;

/// `imagePreviewActionBarStyle`: a `36px` bar with `6px` side padding and `8px` gaps.
const ACTION_BAR_H: f32 = 36.0;
const ACTION_BTN: f32 = 24.0;
const ACTION_ICON: f32 = 20.0;
const CLOSE_BTN: f32 = 36.0;
const TOUCH_TARGET: f32 = 44.0;

/// Active fullscreen image Lightbox state.
#[derive(Clone, Debug, PartialEq)]
pub struct ImageLightboxState {
    pub block_id: String,
    pub zoom: f32,
    pub pan: (f32, f32),
    pub drag_origin: Option<(f32, f32)>,
    pub drag_last: Option<(f32, f32)>,
    pub dragged: bool,
    pub presence: Presence,
    /// The previous and the next `affine:image` sibling, read at the last render.
    pub neighbors: (Option<String>, Option<String>),
    /// The scale that fits the image to the screen, read at the last render.
    pub fit: f32,
}

/// The first node in document order (pre-order) with a direct child `block_id`.
fn parent_of<'a>(node: &'a BlockNode, block_id: &str) -> Option<&'a BlockNode> {
    if node.children.iter().any(|c| c.id == block_id) {
        return Some(node);
    }
    node.children.iter().find_map(|c| parent_of(c, block_id))
}

/// The previous and the next `affine:image` sibling of `block_id`, its position among the
/// image children of its direct parent, and their count, as AFFiNE `0.27.5` collects them
/// with `getPrevs` / `getNexts`. Images under other parents never count.
pub(super) struct SiblingImageWindow<'a> {
    pub(super) prev: Option<&'a str>,
    pub(super) next: Option<&'a str>,
    pub(super) index: usize,
    pub(super) total: usize,
}

/// Reads [`SiblingImageWindow`] in one pass over the children of the direct parent, without
/// allocation. Without a parent, `block_id` is the only image.
pub(super) fn sibling_image_window<'a>(
    root: Option<&'a BlockNode>,
    block_id: &str,
) -> SiblingImageWindow<'a> {
    let Some(parent) = root.and_then(|root| parent_of(root, block_id)) else {
        return SiblingImageWindow {
            prev: None,
            next: None,
            index: 0,
            total: 1,
        };
    };
    let mut window = SiblingImageWindow {
        prev: None,
        next: None,
        index: 0,
        total: 0,
    };
    let mut found = false;
    let mut second = None;
    for child in &parent.children {
        if !matches!(child.content, BlockContent::Image { .. }) {
            continue;
        }
        let id = child.id.as_str();
        if window.total == 1 {
            second = Some(id);
        }
        if found {
            window.next = window.next.or(Some(id));
        } else if id == block_id {
            found = true;
            window.index = window.total;
        } else {
            window.prev = Some(id);
        }
        window.total += 1;
    }
    if !found {
        // A block that is not an image child sits at position 0, as `position` falls back.
        window.prev = None;
        window.next = second;
    }
    window
}

impl Overlays {
    /// Active (non-closing) image Lightbox, if open.
    pub fn image_lightbox(&self) -> Option<&ImageLightboxState> {
        self.image_lightbox
            .as_ref()
            .filter(|lb| !lb.presence.closing)
    }

    /// Open the fullscreen image Lightbox for `block_id` at `1.0x` zoom.
    pub fn open_image_lightbox(&mut self, block_id: String, now_ms: f64) {
        self.close_slash(now_ms);
        self.close_linked_doc(now_ms);
        self.close_link_popup(now_ms);
        self.close_context_menu(now_ms);
        let presence = match self.image_lightbox.take() {
            Some(prev) => prev.presence.reopened(now_ms),
            None => Presence::opening(now_ms),
        };
        self.image_lightbox = Some(ImageLightboxState {
            block_id,
            zoom: 1.0,
            pan: (0.0, 0.0),
            drag_origin: None,
            drag_last: None,
            dragged: false,
            presence,
            neighbors: (None, None),
            fit: 1.0,
        });
    }

    /// Show the previous (`forward == false`) or the next sibling image; `false` at either end.
    pub fn step_image_lightbox(&mut self, forward: bool, now_ms: f64) -> bool {
        let target = self.image_lightbox().and_then(|lb| {
            if forward {
                lb.neighbors.1.clone()
            } else {
                lb.neighbors.0.clone()
            }
        });
        match target {
            Some(id) => {
                self.open_image_lightbox(id, now_ms);
                true
            }
            None => false,
        }
    }

    /// Before the Lightbox image `block_id` is deleted, move to the next sibling image, else the
    /// previous one, else close, as `ImagePreviewModalImpl.handleDelete` does.
    pub fn image_lightbox_after_delete(&mut self, block_id: &str, now_ms: f64) {
        let Some(lb) = self.image_lightbox().filter(|lb| lb.block_id == block_id) else {
            return;
        };
        match lb.neighbors.1.clone().or_else(|| lb.neighbors.0.clone()) {
            Some(next) => self.open_image_lightbox(next, now_ms),
            None => _ = self.close_image_lightbox(now_ms),
        }
    }

    /// Show the image at its natural size (`100%` scale) and center it.
    fn set_image_lightbox_actual_size(&mut self) -> bool {
        let Some(lb) = self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        else {
            return false;
        };
        let next = 1.0 / lb.fit;
        let changed = (next - lb.zoom).abs() > 0.001 || lb.pan != (0.0, 0.0);
        lb.zoom = next;
        lb.pan = (0.0, 0.0);
        changed
    }

    /// Adjust zoom relative to Fit, up to 400% of natural size. A zero delta restores Fit.
    pub fn set_image_lightbox_zoom(&mut self, delta: f32) -> bool {
        let Some(lb) = self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        else {
            return false;
        };
        let next = if delta == 0.0 {
            1.0
        } else {
            (lb.zoom + delta).clamp(0.25, 4.0 / lb.fit)
        };
        let reset_pan = delta == 0.0 || next <= 1.0;
        let changed = (next - lb.zoom).abs() > 0.001 || (reset_pan && lb.pan != (0.0, 0.0));
        lb.zoom = next;
        if reset_pan {
            lb.pan = (0.0, 0.0);
        }
        changed
    }

    /// Pan the zoomed Lightbox image by `(dx, dy)` in logical px.
    pub fn pan_image_lightbox(&mut self, dx: f32, dy: f32) -> bool {
        let Some(lb) = self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        else {
            return false;
        };
        if (dx.abs() + dy.abs()) < 0.01 {
            return false;
        }
        lb.pan.0 += dx;
        lb.pan.1 += dy;
        true
    }

    /// Close the image Lightbox with a fade-out transition.
    pub fn close_image_lightbox(&mut self, now_ms: f64) -> bool {
        match self
            .image_lightbox
            .as_mut()
            .filter(|lb| !lb.presence.closing)
        {
            Some(lb) => {
                lb.presence.close(now_ms);
                true
            }
            None => false,
        }
    }

    pub(super) fn handle_image_lightbox_event(
        &mut self,
        event: &OverlayEvent,
        now_ms: f64,
        effects: &mut super::OverlayEffects,
    ) -> bool {
        match event {
            OverlayEvent::OpenImageLightbox(block_id) => {
                self.open_image_lightbox(block_id.clone(), now_ms);
                effects.redraw = true;
            }
            OverlayEvent::ImageLightboxZoom(delta) => {
                effects.redraw = self.set_image_lightbox_zoom(*delta);
            }
            OverlayEvent::ImageLightboxActualSize => {
                effects.redraw = self.set_image_lightbox_actual_size();
            }
            OverlayEvent::ImageLightboxPan { dx, dy } => {
                effects.redraw = self.pan_image_lightbox(*dx, *dy);
            }
            OverlayEvent::ImageLightboxDragStart { x, y } => {
                if let Some(lb) = self
                    .image_lightbox
                    .as_mut()
                    .filter(|lb| !lb.presence.closing)
                {
                    lb.drag_origin = Some((*x, *y));
                    lb.drag_last = Some((*x, *y));
                    lb.dragged = false;
                }
            }
            OverlayEvent::ImageLightboxDragMove { x, y } => {
                let delta = self
                    .image_lightbox
                    .as_mut()
                    .filter(|lb| !lb.presence.closing)
                    .and_then(|lb| {
                        let (ox, oy) = lb.drag_origin?;
                        if !lb.dragged {
                            if lb.zoom <= 1.001 || (*x - ox).hypot(*y - oy) < 4.0 {
                                return None;
                            }
                            lb.dragged = true;
                            lb.drag_last = Some((*x, *y));
                            return Some((*x - ox, *y - oy));
                        }
                        let (lx, ly) = lb.drag_last?;
                        let (dx, dy) = (*x - lx, *y - ly);
                        if dx.hypot(dy) < 0.5 {
                            return None;
                        }
                        lb.drag_last = Some((*x, *y));
                        Some((dx, dy))
                    });
                if let Some((dx, dy)) = delta {
                    effects.redraw = self.pan_image_lightbox(dx, dy);
                }
            }
            OverlayEvent::ImageLightboxDragEnd => {
                if let Some(lb) = self.image_lightbox.as_mut() {
                    lb.drag_origin = None;
                    lb.drag_last = None;
                }
            }
            OverlayEvent::ImageLightboxBackdropClick => {
                let was_dragged = self.image_lightbox.as_mut().is_some_and(|lb| {
                    let d = lb.dragged;
                    lb.dragged = false;
                    lb.drag_origin = None;
                    lb.drag_last = None;
                    d
                });
                if !was_dragged {
                    effects.redraw = self.close_image_lightbox(now_ms);
                }
            }
            OverlayEvent::CloseImageLightbox => {
                effects.redraw = self.close_image_lightbox(now_ms);
            }
            _ => return false,
        }
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn node(id: &str, image: bool, children: Vec<BlockNode>) -> BlockNode {
        BlockNode {
            id: id.to_owned(),
            flavour: if image { "affine:image" } else { "affine:note" }.to_owned(),
            version: None,
            content: if image {
                BlockContent::Image {
                    source_id: format!("blob-{id}"),
                    width: None,
                    height: None,
                    caption: String::new(),
                    text_align: None,
                }
            } else {
                BlockContent::Divider
            },
            props: Default::default(),
            children,
        }
    }

    /// The collect-and-index form that [`sibling_image_window`] replaces.
    fn collected_window(
        root: Option<&BlockNode>,
        block_id: &str,
    ) -> (Option<String>, Option<String>, usize, usize) {
        let parent = root
            .into_iter()
            .flat_map(|root| root.walk())
            .find(|node| node.children.iter().any(|c| c.id == block_id));
        let ids: Vec<String> = parent
            .map(|p| {
                p.children
                    .iter()
                    .filter(|c| matches!(c.content, BlockContent::Image { .. }))
                    .map(|c| c.id.clone())
                    .collect()
            })
            .unwrap_or_else(|| vec![block_id.to_string()]);
        let index = ids.iter().position(|id| id == block_id).unwrap_or(0);
        (
            index.checked_sub(1).and_then(|i| ids.get(i)).cloned(),
            ids.get(index + 1).cloned(),
            index,
            ids.len(),
        )
    }

    #[test]
    fn sibling_image_window_stays_in_the_direct_parent_and_matches_the_collected_form() {
        let root = node(
            "page",
            false,
            vec![
                node(
                    "note-a",
                    false,
                    vec![
                        node("a1", true, vec![]),
                        node("a-text", false, vec![]),
                        node("a2", true, vec![node("a2-child", true, vec![])]),
                        node("a3", true, vec![]),
                    ],
                ),
                node(
                    "note-b",
                    false,
                    vec![node("b1", true, vec![]), node("b2", true, vec![])],
                ),
                node("lone", true, vec![]),
            ],
        );
        let cases: [(&str, Option<&str>, Option<&str>, usize, usize); 9] = [
            ("a1", None, Some("a2"), 0, 3),
            ("a2", Some("a1"), Some("a3"), 1, 3),
            ("a3", Some("a2"), None, 2, 3),
            ("a2-child", None, None, 0, 1),
            ("b1", None, Some("b2"), 0, 2),
            ("b2", Some("b1"), None, 1, 2),
            ("lone", None, None, 0, 1),
            ("a-text", None, Some("a2"), 0, 3),
            ("missing", None, None, 0, 1),
        ];
        for (id, prev, next, index, total) in cases {
            let window = sibling_image_window(Some(&root), id);
            let got = (window.prev, window.next, window.index, window.total);
            assert_eq!(got, (prev, next, index, total), "{id}");
            let (old_prev, old_next, old_index, old_total) = collected_window(Some(&root), id);
            assert_eq!(
                got,
                (
                    old_prev.as_deref(),
                    old_next.as_deref(),
                    old_index,
                    old_total
                ),
                "{id}"
            );
        }
        let empty = sibling_image_window(None, "a1");
        assert_eq!(
            (empty.prev, empty.next, empty.index, empty.total),
            (None, None, 0, 1)
        );
    }
}
