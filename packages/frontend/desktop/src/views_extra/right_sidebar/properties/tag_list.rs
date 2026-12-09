//! The attached tags of the `Tags` row. The `Info` tab and the `Page information` dialog show
//! them as the page header does, in one `TagsInlineEditor` style: 22 px pills that wrap.

use affine_i18n::Key;
use ui::{
    App, Div, Entity, InteractiveElement, ParentElement, StatefulInteractiveElement, Styled,
    Window, div, prelude::FluentBuilder as _, px, svg,
};
use ui_tokens::icons;

use crate::DesktopFlexExt;

use super::{
    Properties, PropertiesScrollState, TagEdit, Tags, apply_tag_edit, keyed_id, resolve_tag_color,
};

const TAG_HEIGHT: f32 = 22.0;
const TAG_MAX_WIDTH: f32 = 128.0;
const TAG_REMOVE_SIZE: f32 = 20.0;
const TAG_GAP: f32 = 6.0;

impl Properties {
    pub(super) fn tag_list(
        &self,
        picker: &Entity<Tags>,
        scroll: &Entity<PropertiesScrollState>,
        writable: bool,
        window: &Window,
        app: &App,
    ) -> Div {
        let palette = self.palette;
        let prefix = self.location.snapshot_prefix();
        let parent_snapshot = Some(self.location.parent_snapshot());
        let shell = self.shell.read(app);
        let (store, theme) = (&shell.state.store, shell.state.theme);
        let tokens = crate::theme_tokens_for(theme);
        let icon_primary =
            crate::theme_color(tokens, "--affine-v2-icon-primary", tokens.text_primary);
        let mut tags = div().flex().flex_wrap().items_center().gap(px(TAG_GAP));
        let Some(entry) = store.get_doc(&self.doc) else {
            return tags;
        };
        let focused_tag = picker
            .read(app)
            .input
            .as_ref()
            .and_then(|input| input.read(app).focused_tag(window));
        for (index, tag) in entry.meta.tags.iter().enumerate() {
            let focused = focused_tag == Some(index);
            let color = resolve_tag_color(tag, store, theme) & 0x00ff_ffff;
            let mut pill = div()
                .snapshot(ui::snap_id!("{prefix}.tag.attached.{tag}"), parent_snapshot)
                .snapshot_focused(focused)
                .flex()
                .flex_shrink(0.0)
                .items_center()
                .gap(px(4.0))
                .h(px(TAG_HEIGHT))
                .pl(px(8.0))
                .pr(px(if writable { 0.0 } else { 8.0 }))
                .rounded(px(10.0))
                .border_1()
                .border_color(palette.border)
                .bg(if focused {
                    palette.accent_soft
                } else {
                    palette.bg_canvas
                })
                .text_color(palette.text_primary)
                .child(
                    div()
                        .size(px(8.0))
                        .flex_shrink(0.0)
                        .rounded(px(4.0))
                        .bg(ui::rgb(color)),
                )
                .child(div().min_w_0().truncate().child(store.tag_label(tag)));
            let remove_width = if writable { TAG_REMOVE_SIZE } else { 0.0 };
            pill.style().max_size.width = Some(px(TAG_MAX_WIDTH + remove_width).into());
            let pill = pill.when(writable, |pill| {
                let (sh, pk) = (self.shell.clone(), picker.downgrade());
                let (doc, ws, t) = (self.doc.clone(), self.workspace.clone(), tag.clone());
                pill.child(
                    div()
                        .id(keyed_id("inspector-tag-remove", &t))
                        .size(px(TAG_REMOVE_SIZE))
                        .flex_shrink(0.0)
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded(px(TAG_REMOVE_SIZE / 2.0))
                        .cursor_pointer()
                        .hover(move |style| style.bg(palette.hover_color))
                        .child(
                            svg()
                                .data(icons::CLOSE.svg.as_bytes())
                                .size(px(12.0))
                                .text_color(icon_primary),
                        )
                        .on_click(move |_, _, app| {
                            let e = TagEdit::Remove(t.clone());
                            sh.update(app, |s, cx| apply_tag_edit(s, &pk, &doc, &ws, e, cx));
                        }),
                )
            });
            tags = tags.child(pill);
        }
        if writable {
            tags.child(self.add_tag_button(picker, scroll, window, app))
        } else if entry.meta.tags.is_empty() {
            let empty = Key::DocPageHeaderEmpty.t(shell.state.locale());
            tags.child(
                div()
                    .snapshot(ui::snap_id!("{prefix}.tag.empty"), parent_snapshot)
                    .snapshot_text(empty)
                    .text_color(palette.text_muted)
                    .child(empty),
            )
        } else {
            tags
        }
    }
}

#[cfg(test)]
mod tests {
    use ui::{point, px};
    use ui_tokens::ThemeMode;

    use super::{TAG_GAP, TAG_HEIGHT, TAG_REMOVE_SIZE};
    use crate::{DesktopAppState, DocInspectorTab, editor_host::tests::open_test_shell};

    #[test]
    fn info_tab_and_page_information_show_header_dates_and_wrapped_tag_pills() {
        const DOC: &str = "doc-sync";
        // Noon UTC stays on the same calendar day in every zone from UTC-11 to UTC+11.
        const UPDATED_MS: i64 = 1_764_331_200_000;
        for prefix in ["desktop.inspector", "desktop.header.info"] {
            let mut state = DesktopAppState::seed_showcase(ThemeMode::Light, "2026-12-02");
            state.display_language = "en".into();
            state.open_doc_in_active_pane(DOC);
            state.inspector_tab = Some(DocInspectorTab::Info);
            let meta = &mut state.store.docs.get_mut(DOC).unwrap().meta;
            meta.tags = vec![
                "x".into(),
                "y".into(),
                "architecture-notes".into(),
                "design-system-tokens".into(),
            ];
            meta.updated_at_ms = UPDATED_MS;
            let (_, app, handle, window) = open_test_shell(state, 1280, 800);
            window.request_frame();
            let element = |id: &str| {
                app.update(|app| {
                    handle
                        .update(app, |_, window, _| {
                            let element = &window.frame_snapshot().elements[id];
                            (element.bounds, element.text.clone())
                        })
                        .unwrap()
                })
            };
            if prefix == "desktop.header.info" {
                for id in ["desktop.topbar.more", "desktop.header.menu.doc_info"] {
                    let (b, _) = element(id);
                    window.simulate_click(point(px(b.x + b.width / 2.0), px(b.y + b.height / 2.0)));
                    window.request_frame();
                }
            }
            let (_, updated) = element(&format!("{prefix}.value.updatedAt"));
            assert_eq!(updated.as_deref(), Some("Nov 28, 2025"), "{prefix}");
            let (_, created) = element(&format!("{prefix}.value.createdAt"));
            let created = created.unwrap_or_default();
            assert!(
                !created.contains('/') && !created.contains(':'),
                "{prefix}: {created}"
            );
            let (x, _) = element(&format!("{prefix}.tag.attached.x"));
            let (y, _) = element(&format!("{prefix}.tag.attached.y"));
            let (last, _) = element(&format!("{prefix}.tag.attached.design-system-tokens"));
            assert_eq!((x.height, y.height), (TAG_HEIGHT, TAG_HEIGHT), "{prefix}");
            assert!(
                TAG_REMOVE_SIZE <= TAG_HEIGHT,
                "{prefix}: remove button size {TAG_REMOVE_SIZE} must not overflow {TAG_HEIGHT}"
            );
            assert_eq!(x.y, y.y, "{prefix}: short tags share one line");
            assert!(y.x >= x.x + x.width + TAG_GAP, "{prefix}");
            assert!(
                last.y >= x.y + TAG_HEIGHT + TAG_GAP - 0.5,
                "{prefix}: narrow column must wrap overflowing tags onto a second line (x.y={}, last.y={})",
                x.y,
                last.y
            );
        }
    }
}
