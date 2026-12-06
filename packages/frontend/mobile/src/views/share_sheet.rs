//! `Share` sheet: `Publish to web`, the public view mode, and the public link.

use affine_client::remote::PublicDocViewMode;
use ui::{Context, Direction, IntoElement, ParentElement, Styled, div, px};

use crate::{state::MobileAppState, strings::MobileStrings};

use super::{
    A11yBoundsMap, MobileFlexExt, MobilePalette, MobileShellView,
    collab_widgets::{
        ButtonKind, Segment, button, card, column, heading, message_line, note, segmented, tappable,
    },
    experimental_sheet::switch,
    row_dir,
};

pub(super) fn render_share_content(
    state: &MobileAppState,
    accepts_input: bool,
    palette: MobilePalette,
    dir: Direction,
    strings: &'static MobileStrings,
    a11y_bounds: &A11yBoundsMap,
    cx: &mut Context<MobileShellView>,
) -> ui::AnyElement {
    let c = strings.collab;
    let Some(panel) = &state.collab.share else {
        return column().into_any_element();
    };
    let mut body = column();
    let Some(share) = &panel.share else {
        if panel.message.is_none() {
            body = body.child(note(c.reader_loading, palette, dir));
        }
        if let Some(message) = &panel.message {
            body = body.child(message_line(
                "mobile.sheet.share.message",
                message,
                palette,
                dir,
                a11y_bounds,
            ));
        }
        return body.into_any_element();
    };
    let can_toggle = if share.public {
        share.can_unpublish
    } else {
        share.can_publish
    };
    let toggle = row_dir(dir)
        .w_full()
        .min_h(px(64.0))
        .px(px(14.0))
        .py(px(10.0))
        .gap(px(12.0))
        .justify_between()
        .child(
            div()
                .flex_1()
                .min_w(px(0.0))
                .flex()
                .flex_col()
                .gap(px(2.0))
                .child(
                    div()
                        .text_size(px(15.0))
                        .text_color(palette.text_primary)
                        .align_start_for(dir)
                        .child(c.publish_heading),
                )
                .child(
                    div()
                        .text_size(px(12.0))
                        .text_color(palette.text_secondary)
                        .align_start_for(dir)
                        .child(c.publish_body),
                ),
        )
        .child(switch(share.public, palette, dir));
    body = body.child(card(palette).child(tappable(
        toggle,
        "mobile.sheet.share.publish_toggle".to_string(),
        accepts_input && can_toggle && !state.collab.is_busy(),
        a11y_bounds,
        cx,
    )));
    if !can_toggle {
        body = body.child(note(c.publish_no_permission, palette, dir));
    }
    let segments = [
        (PublicDocViewMode::Page, strings.mode_page, "page"),
        (
            PublicDocViewMode::Edgeless,
            strings.mode_edgeless,
            "edgeless",
        ),
    ]
    .into_iter()
    .map(|(mode, label, key)| Segment {
        id: format!("mobile.sheet.share.mode.{key}"),
        label,
        selected: share.mode == mode,
    })
    .collect();
    body = body
        .child(heading(c.publish_mode, palette, dir))
        .child(segmented(
            segments,
            accepts_input && share.can_publish && !state.collab.is_busy(),
            palette,
            dir,
            a11y_bounds,
            cx,
        ));
    if share.public
        && let Some(url) = panel.address().to_share_url()
    {
        body = body.child(
            card(palette).p(px(12.0)).gap(px(10.0)).child(
                div()
                    .relative()
                    .w_full()
                    .truncate()
                    .text_size(px(13.0))
                    .text_color(palette.text_primary)
                    .align_start_for(dir)
                    .child(super::a11y_bounds_probe(
                        "mobile.sheet.share.link".to_string(),
                        a11y_bounds.clone(),
                    ))
                    .child(url),
            ),
        );
        body = body.child(button(
            "mobile.sheet.share.copy_link".to_string(),
            c.copy_link,
            ButtonKind::Primary,
            false,
            accepts_input,
            palette,
            a11y_bounds,
            cx,
        ));
    }
    if let Some(message) = &panel.message {
        body = body.child(message_line(
            "mobile.sheet.share.message",
            message,
            palette,
            dir,
            a11y_bounds,
        ));
    }
    body.into_any_element()
}
