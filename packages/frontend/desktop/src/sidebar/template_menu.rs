use affine_store::directory::DocMode;
use ui::{
    AnyElement, Context, Div, ElementId, FocusHandle, InteractiveElement, IntoElement,
    ParentElement, SharedString, SnapshotId, Stateful, Styled, div, px, svg,
};
use ui_tokens::icons;

use crate::{
    DesktopFlexExt, DesktopPalette,
    doc_store::{DesktopDocMeta, DesktopDocStore},
    motion::anchored_overlay::TriggerBounds,
    workbench::{DesktopShellView, page_header::doc_icon::doc_icon_or_palette},
};

#[derive(Clone, Debug)]
pub(crate) struct TemplatePopup {
    pub(crate) focus: FocusHandle,
    pub(crate) bounds: TriggerBounds,
}

pub(crate) fn template_doc_icon(
    store: &DesktopDocStore,
    doc: &DesktopDocMeta,
    palette: DesktopPalette,
) -> AnyElement {
    let fallback = if doc.journal_date.is_some() {
        crate::JOURNAL_ICON_SVG
    } else if doc.default_mode == DocMode::Edgeless {
        crate::EDGELESS_ICON_SVG
    } else {
        crate::DOC_ICON_SVG
    };
    doc_icon_or_palette(
        store.doc_icon(&doc.id).as_ref(),
        fallback,
        16.0,
        16.0,
        palette,
    )
}

pub(crate) fn template_row(
    id: ElementId,
    snapshot: SnapshotId,
    title: SharedString,
    palette: DesktopPalette,
    icon: Option<AnyElement>,
) -> Stateful<Div> {
    div()
        .id(id)
        .snapshot(snapshot, None)
        .snapshot_text(title.clone())
        .h(px(28.0))
        .flex_shrink(0.0)
        .px(px(8.0))
        .flex()
        .items_center()
        .gap(px(6.0))
        .rounded(px(6.0))
        .cursor_pointer()
        .text_size(px(13.0))
        .text_color(palette.text_primary)
        .hover(move |s| s.bg(palette.hover_overlay))
        .child(icon.unwrap_or_else(|| {
            svg()
                .data(icons::TEMPLATE.svg.as_bytes())
                .size(px(16.0))
                .flex_shrink(0.0)
                .text_color(palette.text_secondary)
                .into_any_element()
        }))
        .child(div().min_w_0().truncate().child(title))
}

pub(crate) fn create_template(shell: &mut DesktopShellView, cx: &mut Context<DesktopShellView>) {
    if shell.is_workspace_readonly() {
        return;
    }
    shell.sync_editors(cx);
    let Ok(client) = blocksuite_playground_doc::try_random_client_id() else {
        return;
    };
    let now = shell.state.next_timestamp_ms();
    let id = shell.state.store.create_linked_doc(
        String::new(),
        DocMode::Page,
        now,
        &format!("template-{client:x}"),
    );
    if !id.is_empty() && shell.state.store.set_doc_is_template(&id, true) {
        shell.state.open_doc_in_active_pane(&id);
    } else if !id.is_empty() {
        shell.state.trash_doc(&id);
    }
    shell.flush_persistence();
    cx.notify();
}
