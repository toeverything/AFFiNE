//! Anonymous read-only public document viewer overlay.

use std::{collections::BTreeMap, sync::Arc};

use affine_client::remote::PublicDocViewMode;
use ui::{
    AnyElement, Context, FontWeight, InteractiveElement, IntoElement, ObjectFit, ParentElement,
    StatefulInteractiveElement, Styled, StyledImage, div, px,
};

use crate::{
    DesktopFlexExt, DesktopPalette, DesktopShellView,
    cloud::{
        public_reader::{
            PUBLIC_SECTION_PAGE_SIZE, PublicImageBlob, PublicParagraph, PublicReaderView,
        },
        view::action_button,
    },
};

const READER_ID: &str = "public-reader-root";
const READER_SNAPSHOT_ID: &str = "desktop.public_reader.root";

pub(crate) fn render_public_doc_reader(
    shell: &DesktopShellView,
    palette: DesktopPalette,
    cx: &mut Context<DesktopShellView>,
) -> Option<AnyElement> {
    if !shell.public_reader.is_open() {
        return None;
    }

    let host_label = shell
        .public_reader
        .address
        .as_ref()
        .map(|addr| addr.origin.to_string())
        .unwrap_or_default();

    let topbar = div()
        .id("public-reader-topbar")
        .snapshot(
            ui::snap_id!("desktop.public_reader.topbar"),
            Some(READER_SNAPSHOT_ID),
        )
        .h(px(48.0))
        .w_full()
        .flex_shrink(0.0)
        .px(px(20.0))
        .border_b_1()
        .border_color(palette.border)
        .bg(palette.bg_elevated)
        .flex()
        .items_center()
        .justify_between()
        .gap(px(12.0))
        .child(
            div()
                .flex()
                .items_center()
                .gap(px(10.0))
                .child(
                    action_button("public-reader-back", "Back", palette, false, false)
                        .snapshot(ui::snap_id!("desktop.public_reader.back"), None)
                        .on_click(cx.listener(|shell, _, _, cx| shell.close_public_doc(cx))),
                )
                .child(
                    div()
                        .px(px(8.0))
                        .py(px(3.0))
                        .rounded(px(6.0))
                        .bg(palette.bg_pill)
                        .text_size(px(11.0))
                        .font_weight(FontWeight::MEDIUM)
                        .text_color(palette.text_secondary)
                        .child("Read-only public view"),
                ),
        )
        .child(
            div()
                .text_size(px(12.0))
                .text_color(palette.text_secondary)
                .truncate()
                .child(host_label),
        );

    let body = match &shell.public_reader.view {
        PublicReaderView::Closed => return None,
        PublicReaderView::Loading => div()
            .id("public-reader-loading")
            .snapshot(
                ui::snap_id!("desktop.public_reader.loading"),
                Some(READER_SNAPSHOT_ID),
            )
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .text_size(px(14.0))
            .text_color(palette.text_secondary)
            .child("Loading published document...")
            .into_any_element(),
        PublicReaderView::Unavailable {
            not_public,
            message,
        } => div()
            .id("public-reader-unavailable")
            .snapshot(
                ui::snap_id!("desktop.public_reader.unavailable"),
                Some(READER_SNAPSHOT_ID),
            )
            .snapshot_text(message.clone())
            .flex_1()
            .w_full()
            .flex()
            .items_center()
            .justify_center()
            .p(px(24.0))
            .child(
                div()
                    .w(px(420.0))
                    .p(px(24.0))
                    .rounded(px(12.0))
                    .border_1()
                    .border_color(palette.border)
                    .bg(palette.bg_elevated)
                    .flex()
                    .flex_col()
                    .gap(px(12.0))
                    .child(
                        div()
                            .text_size(px(18.0))
                            .font_weight(FontWeight::SEMIBOLD)
                            .text_color(palette.text_primary)
                            .child(if *not_public {
                                "Page not available"
                            } else {
                                "Unable to open published page"
                            }),
                    )
                    .child(
                        div()
                            .text_size(px(13.0))
                            .text_color(palette.text_secondary)
                            .child(message.clone()),
                    )
                    .child(
                        action_button(
                            "public-reader-unavailable-back",
                            "Back",
                            palette,
                            true,
                            false,
                        )
                        .snapshot(ui::snap_id!("desktop.public_reader.unavailable_back"), None)
                        .on_click(cx.listener(|shell, _, _, cx| shell.close_public_doc(cx))),
                    ),
            )
            .into_any_element(),
        PublicReaderView::Ready(doc) => {
            let mode_badge = match doc.mode {
                PublicDocViewMode::Page => "Page",
                PublicDocViewMode::Edgeless => "Edgeless",
            };
            let total = doc.paragraphs.len();
            let page_idx = shell.public_reader.section_page;
            let total_pages = shell.public_reader.total_section_pages();
            let start = page_idx.saturating_mul(PUBLIC_SECTION_PAGE_SIZE).min(total);
            let visible = shell.public_reader.visible_paragraphs();
            let end = start + visible.len();

            let mut content = div().w(px(720.0)).flex().flex_col().gap(px(14.0)).child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap(px(12.0))
                    .child(
                        div()
                            .id("public-reader-title")
                            .snapshot(
                                ui::snap_id!("desktop.public_reader.title"),
                                Some(READER_SNAPSHOT_ID),
                            )
                            .snapshot_text(doc.title.clone())
                            .text_size(px(28.0))
                            .font_weight(FontWeight::BOLD)
                            .text_color(palette.text_primary)
                            .child(doc.title.clone()),
                    )
                    .child(
                        div()
                            .px(px(8.0))
                            .py(px(3.0))
                            .rounded(px(6.0))
                            .bg(palette.bg_pill)
                            .text_size(px(11.0))
                            .text_color(palette.text_secondary)
                            .child(mode_badge),
                    ),
            );

            if visible.is_empty() {
                content = content.child(
                    div()
                        .text_size(px(14.0))
                        .text_color(palette.text_secondary)
                        .child("This published page has no text content."),
                );
            } else {
                for (offset, para) in visible.iter().enumerate() {
                    let global_idx = start + offset;
                    content = content.child(render_public_paragraph(
                        global_idx, para, &doc.blobs, palette,
                    ));
                }
            }

            if total > PUBLIC_SECTION_PAGE_SIZE {
                let has_prev = page_idx > 0;
                let has_next = page_idx + 1 < total_pages;
                let range_label = format!("Showing {}-{} of {total} sections", start + 1, end);
                content = content.child(
                    div()
                        .id("public-reader-pagination")
                        .snapshot(
                            ui::snap_id!("desktop.public_reader.pagination"),
                            Some(READER_SNAPSHOT_ID),
                        )
                        .snapshot_text(range_label.clone())
                        .pt(px(12.0))
                        .border_t_1()
                        .border_color(palette.border)
                        .flex()
                        .items_center()
                        .justify_between()
                        .gap(px(8.0))
                        .child(
                            div()
                                .text_size(px(12.0))
                                .text_color(palette.text_secondary)
                                .child(range_label),
                        )
                        .child(
                            div()
                                .flex()
                                .items_center()
                                .gap(px(8.0))
                                .child(
                                    action_button(
                                        "public-reader-prev-section",
                                        "Previous section",
                                        palette,
                                        false,
                                        !has_prev,
                                    )
                                    .snapshot(
                                        ui::snap_id!("desktop.public_reader.prev_section"),
                                        None,
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, _, cx| shell.public_reader_prev_section(cx),
                                    )),
                                )
                                .child(
                                    action_button(
                                        "public-reader-next-section",
                                        "Next section",
                                        palette,
                                        true,
                                        !has_next,
                                    )
                                    .snapshot(
                                        ui::snap_id!("desktop.public_reader.next_section"),
                                        None,
                                    )
                                    .on_click(cx.listener(
                                        |shell, _, _, cx| shell.public_reader_next_section(cx),
                                    )),
                                ),
                        ),
                );
            }

            let mut scroller = div()
                .flex_1()
                .w_full()
                .min_h_0()
                .flex()
                .flex_col()
                .items_center()
                .p(px(32.0))
                .child(content);
            scroller.style().overflow.y = Some(ui::Overflow::Scroll);
            scroller.into_any_element()
        }
    };

    Some(
        div()
            .id(READER_ID)
            .snapshot(
                ui::snap_id!("{READER_SNAPSHOT_ID}"),
                Some("desktop.shell.root"),
            )
            .absolute()
            .inset_0()
            .occlude()
            .bg(palette.bg_canvas)
            .text_color(palette.text_primary)
            .flex()
            .flex_col()
            .child(topbar)
            .child(body)
            .into_any_element(),
    )
}

fn render_public_paragraph(
    global_idx: usize,
    para: &PublicParagraph,
    blobs: &BTreeMap<String, PublicImageBlob>,
    palette: DesktopPalette,
) -> AnyElement {
    let Some(source_id) = para.image_source_id.as_deref() else {
        return div()
            .id(("public-reader-para", global_idx))
            .snapshot(
                ui::snap_id!("desktop.public_reader.para.{global_idx}"),
                Some(READER_SNAPSHOT_ID),
            )
            .snapshot_text(para.text.clone())
            .text_size(px(15.0))
            .line_height(px(24.0))
            .text_color(palette.text_primary)
            .child(para.text.clone())
            .into_any_element();
    };

    let a11y_label = if para.text.is_empty() {
        "Image".to_owned()
    } else {
        para.text.clone()
    };
    let mut card = div()
        .id(("public-reader-para", global_idx))
        .snapshot(
            ui::snap_id!("desktop.public_reader.para.{global_idx}"),
            Some(READER_SNAPSHOT_ID),
        )
        .snapshot_text(a11y_label)
        .p(px(12.0))
        .rounded(px(8.0))
        .border_1()
        .border_color(palette.border)
        .bg(palette.bg_surface)
        .flex()
        .flex_col()
        .gap(px(8.0));

    if let Some(blob) = blobs.get(source_id) {
        if let Some(image) = blob.image() {
            card = card.child(
                ui::img(Arc::clone(image))
                    .w_full()
                    .h(px(320.0))
                    .object_fit(ObjectFit::Contain)
                    .rounded(px(6.0)),
            );
        } else {
            let summary = format!(
                "Image ({}, {} bytes)",
                blob.content_type.as_deref().unwrap_or("image"),
                blob.bytes.as_slice().len()
            );
            card = card.child(
                div()
                    .text_size(px(13.0))
                    .text_color(palette.text_secondary)
                    .child(summary),
            );
        }
    } else {
        card = card.child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child("Image unavailable."),
        );
    }

    if !para.text.is_empty() {
        card = card.child(
            div()
                .text_size(px(13.0))
                .text_color(palette.text_secondary)
                .child(para.text.clone()),
        );
    }

    card.into_any_element()
}
