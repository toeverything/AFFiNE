use ui::{App, ClickEvent, Entity, IntoElement, Window, div, prelude::*, px};

use super::{GAP, Key, LinkBar, OverlayHost, PICKER_ID, PickerPanel, PickerState, TYPOGRAPHY};

impl<V: OverlayHost> PickerPanel<V> {
    pub(super) fn header(
        &self,
        state: &Entity<PickerState>,
        show_icons: bool,
        on_remove: impl Fn(&ClickEvent, &mut Window, &mut App) + 'static,
    ) -> impl IntoElement {
        let palette = self.palette;
        let hover = palette.hover;
        let tabs = [
            (false, "Emoji", Key::EditorCalloutIconPickerEmoji),
            (true, "Icons", Key::EditorCalloutIconPickerIcons),
        ]
        .map(|(icons, id, label)| {
            let label = label.t(self.locale);
            let state = state.clone();
            let selected = icons == show_icons;
            div()
                .id(id)
                .h(px(self.field_height))
                .px(px(8.0))
                .flex()
                .items_center()
                .rounded(px(4.0))
                .cursor_pointer()
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .text_color(if selected {
                    palette.brand
                } else {
                    palette.text_secondary
                })
                .hover(move |style| style.bg(hover))
                .on_click(move |_, window, cx| {
                    state.update(cx, |state, cx| {
                        if state.show_icons != icons {
                            state.show_icons = icons;
                            state.field = LinkBar::default();
                            state.search_hit_test = None;
                            state.changed(cx);
                            window.notify_text_input_changed(&state.focus);
                        }
                    });
                })
                .snapshot(
                    ui::snap_id!("overlay.callout_icon_picker.tab.{id}"),
                    Some(ui::snap_id!("{PICKER_ID}")),
                )
                .snapshot_focused(selected)
                .snapshot_text(label)
                .child(label)
        });
        let remove = {
            div()
                .id("callout-remove-icon")
                .h(px(self.field_height))
                .px(px(8.0))
                .rounded(px(4.0))
                .flex()
                .items_center()
                .cursor_pointer()
                .hover(move |style| style.bg(hover))
                .text_size(px(TYPOGRAPHY.font_xs_px))
                .text_color(palette.text_secondary)
                .on_click(on_remove)
                .snapshot(
                    ui::snap_id!("overlay.callout_icon_picker.remove"),
                    Some(ui::snap_id!("{PICKER_ID}")),
                )
                .snapshot_text(Key::EditorCommonRemove.t(self.locale))
                .child(Key::EditorCommonRemove.t(self.locale))
        };
        div()
            .flex()
            .flex_none()
            .items_center()
            .gap(px(GAP))
            .children(tabs)
            .child(div().flex_1())
            .child(remove)
    }
}
