use blocksuite_playground_doc::{
    read::BlockContent,
    schema::{ConnectorEndpointSpec, map_array_any},
    session::PageDocSession,
};
use ui::Context;
use y_octo::{Any, SessionValue};

use crate::{
    PlaygroundView,
    edgeless::{
        DragItemInitial, EMBED_SYNCED_HEADER_HEIGHT, HandleKind, NOTE_MIN_WIDTH, SpatialItemKind,
        WorldRect, embed_synced_pre_fold_height, prop_f32, resized_rect_constrained,
    },
};

impl PlaygroundView {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn commit_edgeless_resize(
        &mut self,
        handle: HandleKind,
        start_world: (f32, f32),
        current_world: (f32, f32),
        initial_box: WorldRect,
        initial: Vec<DragItemInitial>,
        shift: bool,
        rotate_deg: f32,
        now_ms: u64,
        cx: &mut Context<Self>,
    ) {
        let min_w = if initial.len() == 1 && initial[0].kind == SpatialItemKind::Note {
            NOTE_MIN_WIDTH
        } else {
            24.0
        };
        let lock_ratio = shift
            || initial
                .iter()
                .any(|it| it.kind.locks_ratio_on_handle(handle));
        let new_box = resized_rect_constrained(
            initial_box,
            handle,
            start_world,
            current_world,
            min_w,
            24.0,
            lock_ratio,
            rotate_deg,
        );
        if (new_box.x - initial_box.x).abs() < 0.5
            && (new_box.y - initial_box.y).abs() < 0.5
            && (new_box.w - initial_box.w).abs() < 0.5
            && (new_box.h - initial_box.h).abs() < 0.5
        {
            cx.notify();
            return;
        }
        let sx = (new_box.w / initial_box.w.max(1.0)) as f64;
        let sy = (new_box.h / initial_box.h.max(1.0)) as f64;
        let horizontal_resize = matches!(
            handle,
            HandleKind::E
                | HandleKind::W
                | HandleKind::NE
                | HandleKind::NW
                | HandleKind::SE
                | HandleKind::SW
        );
        let single_rotated = initial.len() == 1 && rotate_deg.abs() > 1e-3;
        let snapshot = self.snapshot.clone();
        let commit = self.page_mut().ok().and_then(|page| {
            page.structural_edit(now_ms, move |page| {
                for item in &initial {
                    let (nx, ny, nw, nh) = if single_rotated {
                        (
                            new_box.x as f64,
                            new_box.y as f64,
                            new_box.w as f64,
                            new_box.h as f64,
                        )
                    } else {
                        let nx = new_box.x as f64 + (item.rect.x - initial_box.x) as f64 * sx;
                        let ny = new_box.y as f64 + (item.rect.y - initial_box.y) as f64 * sy;
                        let item_min_w = if item.kind == SpatialItemKind::Note {
                            NOTE_MIN_WIDTH as f64
                        } else {
                            16.0
                        };
                        let nw = (item.rect.w as f64 * sx).max(item_min_w);
                        let nh = (item.rect.h as f64 * sy).max(16.0);
                        (nx, ny, nw, nh)
                    };
                    if item.kind.is_block() {
                        let (mut ny, mut nh) = (ny, nh);
                        if item.kind == SpatialItemKind::SurfaceBlock
                            && let Some(node) =
                                snapshot.as_deref().and_then(|snap| snap.block(&item.id))
                            && matches!(node.content, BlockContent::EmbedSyncedDoc { .. })
                        {
                            let scale = prop_f32(node, "prop:scale", 1.0).clamp(0.1, 10.0);
                            let header_h = f64::from(EMBED_SYNCED_HEADER_HEIGHT * scale);
                            if nh < header_h {
                                if matches!(handle, HandleKind::N | HandleKind::NE | HandleKind::NW)
                                {
                                    ny -= header_h - nh;
                                }
                                nh = header_h;
                            }
                            let was_folded = embed_synced_pre_fold_height(node).is_some();
                            let folded = nh <= header_h;
                            if folded != was_folded {
                                let saved = if folded { f64::from(item.rect.h) } else { 0.0 };
                                page.set_block_prop(
                                    &item.id,
                                    "prop:preFoldHeight",
                                    SessionValue::Any(Any::Float64(saved.into())),
                                    now_ms,
                                )?;
                            }
                        }
                        page.set_block_xywh(&item.id, [nx, ny, nw, nh], now_ms)?;
                        if item.kind == SpatialItemKind::EdgelessText && horizontal_resize {
                            page.set_block_prop(
                                &item.id,
                                "prop:hasMaxWidth",
                                SessionValue::Any(Any::True),
                                now_ms,
                            )?;
                        }
                    } else if item.kind == SpatialItemKind::Connector {
                        if let Some(surface_id) = &item.surface_id {
                            if let Some((None, Some([px_0, py_0]))) = &item.connector_source {
                                let ex = new_box.x as f64 + (px_0 - initial_box.x as f64) * sx;
                                let ey = new_box.y as f64 + (py_0 - initial_box.y as f64) * sy;
                                page.set_surface_element_field(
                                    surface_id,
                                    &item.id,
                                    "source",
                                    SessionValue::Any(
                                        ConnectorEndpointSpec::point(ex, ey).to_any(),
                                    ),
                                    now_ms,
                                )?;
                            }
                            if let Some((None, Some([px_0, py_0]))) = &item.connector_target {
                                let ex = new_box.x as f64 + (px_0 - initial_box.x as f64) * sx;
                                let ey = new_box.y as f64 + (py_0 - initial_box.y as f64) * sy;
                                page.set_surface_element_field(
                                    surface_id,
                                    &item.id,
                                    "target",
                                    SessionValue::Any(
                                        ConnectorEndpointSpec::point(ex, ey).to_any(),
                                    ),
                                    now_ms,
                                )?;
                            }
                        }
                    } else if item.kind == SpatialItemKind::Group {
                        // Groups derive bounds from their children; never write synthetic xywh.
                    } else if let Some(surface_id) = &item.surface_id {
                        page.set_surface_element_field(
                            surface_id,
                            &item.id,
                            "xywh",
                            SessionValue::Any(Any::String(PageDocSession::format_xywh([
                                nx, ny, nw, nh,
                            ]))),
                            now_ms,
                        )?;
                        if let Some(points) = &item.points {
                            let scaled: Vec<Any> = points
                                .iter()
                                .map(|p| {
                                    if p.len() >= 3 {
                                        Any::Array(vec![
                                            Any::Float64((p[0] * sx).into()),
                                            Any::Float64((p[1] * sy).into()),
                                            Any::Float64(p[2].into()),
                                        ])
                                    } else {
                                        Any::Array(vec![
                                            Any::Float64((p[0] * sx).into()),
                                            Any::Float64((p[1] * sy).into()),
                                        ])
                                    }
                                })
                                .collect();
                            page.set_surface_element_field(
                                surface_id,
                                &item.id,
                                "points",
                                SessionValue::Any(map_array_any(scaled)),
                                now_ms,
                            )?;
                        }
                    }
                }
                Ok(())
            })
            .ok()
            .flatten()
        });
        if let Some(commit) = commit {
            self.did_edgeless_doc_commit(commit, cx);
        }
    }
}
