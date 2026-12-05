//! `mobile-harness audit-matrix`: the frame audit, touch targets, accessibility tree, and
//! breadcrumb checks of every viewport, theme, and locale, plus the 1.35x font scale.

use std::path::Path;

use affine_client::{AccessibilityRole, DirectKind, Origin};
use affine_mobile::{
    ExperimentalFlag, MobileAppState, MobileLocale, MobileSheet, MobileTab, SettingsGroupId,
    build_accessibility_tree, seed_showcase_state, validate_accessibility_tree,
};
use anyhow::{Result, bail};
use serde_json::json;
use ui::{Direction, FrameSnapshot, audit_frame_snapshot};
use ui_kit::{BreadcrumbBarConfig, BreadcrumbItem, BreadcrumbItemKind, layout_breadcrumb_bar};
use ui_tokens::ThemeMode;

use super::{
    VIEWPORTS,
    cloud_fixtures::{
        setup_account_sheet, setup_confirm_sign_out, setup_enable_cloud, setup_multi_server_drawer,
        setup_reauth_collaborators, setup_sign_in_code, setup_sign_in_email,
    },
    open_doclink_multi, run_in_order, select_only, start_session,
};

fn check_snapshot_bounds(
    snapshot: &FrameSnapshot,
    vp_w: f32,
    vp_h: f32,
    context: &str,
) -> Vec<String> {
    let mut violations = Vec::new();
    for v in audit_frame_snapshot(snapshot) {
        violations.push(format!("{context}: frame-audit {v:?}"));
    }
    for (id, el) in &snapshot.elements {
        let b = &el.bounds;
        if b.x < -0.5 || b.y < -0.5 || b.x + b.width > vp_w + 0.5 || b.y + b.height > vp_h + 0.5 {
            violations.push(format!(
                "{context}: element {id} out of bounds ({:.1},{:.1},{:.1}x{:.1}) in {vp_w}x{vp_h}",
                b.x, b.y, b.width, b.height
            ));
        }
        let is_touch_control = id.contains(".btn")
            || id.contains("_btn")
            || id.starts_with("mobile.tab.")
            || id.starts_with("mobile.journals.day.")
            || id.starts_with("mobile.settings.row.")
            || id == "mobile.page.backlinks_pill"
            || id == "mobile.page.breadcrumb_bar";
        if is_touch_control && (b.height < 43.5 || b.width < 43.5) {
            violations.push(format!(
                "{context}: touch target {id} size {:.1}x{:.1} < 44x44pt",
                b.width, b.height
            ));
        }
    }
    violations
}

fn check_doclink_switcher(
    snap: &FrameSnapshot,
    tree: &affine_client::AccessibilityTree,
    measured_bc: Option<&ui_kit::BreadcrumbBarLayout>,
    locale: MobileLocale,
    ctx: &str,
    violations: &mut Vec<String>,
) {
    if snap
        .elements
        .contains_key("mobile.page.breadcrumb.slot.breadcrumb.ellipsis")
    {
        violations.push(format!(
            "{ctx}: doclink multi-location switcher degraded to bare ellipsis"
        ));
    }
    let ok = tree
        .nodes
        .get("app.nav.breadcrumb")
        .and_then(|nav| nav.children.first())
        .and_then(|id| tree.nodes.get(id))
        .is_some_and(|n| {
            n.id != "breadcrumb.slot.breadcrumb.ellipsis"
                && n.role == AccessibilityRole::Link
                && n.state.expanded.is_some()
        });
    if !ok {
        violations.push(format!(
            "{ctx}: expected Switcher as first breadcrumb slot in accessibility tree"
        ));
    }
    let expected_unit = match locale {
        MobileLocale::En | MobileLocale::RtlFallback => "2 places",
        MobileLocale::ZhHans => "2 处",
        MobileLocale::Ar => "2 مواقع",
    };
    match measured_bc.and_then(|bc| bc.slots.first()) {
        Some(slot) if slot.kind == ui_kit::BreadcrumbSlotKind::Switcher => {
            let text = slot
                .display_text
                .trim_matches(|c| c == ui_kit::BIDI_FSI || c == ui_kit::BIDI_PDI);
            let has_unit = text.contains(expected_unit);
            let has_owner_prefix = text.rsplit_once(" · ").is_some_and(|(prefix, _)| {
                !prefix
                    .trim_matches(|c: char| c.is_whitespace() || c == '…')
                    .is_empty()
            });
            if !has_unit || !has_owner_prefix {
                violations.push(format!(
                    "{ctx}: switcher text `{text}` must preserve owner prefix and `{expected_unit}`"
                ));
            }
        }
        _ => violations.push(format!("{ctx}: missing measured Switcher slot")),
    }
}

/// One unit of `audit-matrix`, in the order of the report.
#[derive(Clone, Copy)]
enum MatrixCase {
    /// RTL mirror symmetry of the breadcrumb bar at one viewport width.
    Mirror { vp: (u32, u32) },
    /// The thirteen routes and sheets of one viewport, theme and locale.
    Routes {
        vp: (u32, u32),
        theme: ThemeMode,
        locale: MobileLocale,
    },
    /// The 1.35x dynamic font scale on the narrowest 320x568 viewport.
    FontScale { locale: MobileLocale },
}

impl MatrixCase {
    fn tag(&self) -> String {
        match *self {
            Self::Mirror { vp: (w, h) } => format!("{w}x{h}/rtl_mirror"),
            Self::Routes {
                vp: (w, h),
                theme,
                locale,
            } => format!("{w}x{h}/{theme:?}/{}", locale.code()),
            Self::FontScale { locale } => format!("320x568@1.35x/Light/{}", locale.code()),
        }
    }
}

fn matrix_cases() -> Vec<MatrixCase> {
    let mut cases = Vec::new();
    for vp in VIEWPORTS {
        cases.push(MatrixCase::Mirror { vp });
        for theme in [ThemeMode::Light, ThemeMode::Dark] {
            for locale in MobileLocale::ALL {
                cases.push(MatrixCase::Routes { vp, theme, locale });
            }
        }
    }
    cases.extend(
        MobileLocale::ALL
            .into_iter()
            .map(|locale| MatrixCase::FontScale { locale }),
    );
    cases
}

fn write_snapshot(dir: Option<&Path>, ctx: &str, snap: &FrameSnapshot) -> Result<()> {
    if let Some(dir) = dir {
        let name: String = ctx
            .chars()
            .map(|c| {
                if c.is_ascii_alphanumeric() || c == '.' || c == '@' {
                    c
                } else {
                    '_'
                }
            })
            .collect();
        std::fs::write(
            dir.join(format!("{name}.json")),
            serde_json::to_string_pretty(snap)?,
        )?;
    }
    Ok(())
}

/// The violations and the number of audited frames of one case.
fn audit_case(case: &MatrixCase, snapshots: Option<&Path>) -> Result<(Vec<String>, usize)> {
    let mut violations = Vec::new();
    let mut frames = 0usize;
    let tag_prefix = case.tag();
    match *case {
        MatrixCase::Mirror { vp: (vp_w, vp_h) } => {
            let sample_bc_items = [
                ("f-eng", "Engineering", BreadcrumbItemKind::Segment, true),
                ("f-mob", "Mobile", BreadcrumbItemKind::Segment, true),
                ("doc-arch", "Spec", BreadcrumbItemKind::Current, false),
            ]
            .map(|(id, label, kind, clickable)| BreadcrumbItem {
                id: id.into(),
                label: label.into(),
                kind,
                clickable,
            });
            let ltr = layout_breadcrumb_bar(
                &sample_bc_items,
                &BreadcrumbBarConfig::new(vp_w as f32, Direction::Ltr),
            );
            let rtl = layout_breadcrumb_bar(
                &sample_bc_items,
                &BreadcrumbBarConfig::new(vp_w as f32, Direction::Rtl),
            );
            for (l, r) in ltr.slots.iter().zip(rtl.slots.iter()) {
                if ((r.x + r.width) - (vp_w as f32 - l.x)).abs() > 1e-3 {
                    violations.push(format!(
                        "RTL mirror violation at {vp_w}x{vp_h} for slot {}",
                        l.id
                    ));
                }
            }
        }
        MatrixCase::Routes {
            vp: (vp_w, vp_h),
            theme,
            locale,
        } => {
            let state = seed_showcase_state(locale, theme, "2026-11-25");
            let session = start_session(vp_w, vp_h, 1.0, state)?;

            let routes: [(&str, Box<dyn Fn(&mut MobileAppState)>); 20] = [
                ("home", Box::new(|s| s.switch_tab(MobileTab::Home, 0.0))),
                (
                    "explorer",
                    Box::new(|s| s.switch_tab(MobileTab::Explorer, 50.0)),
                ),
                (
                    "journals",
                    Box::new(|s| s.switch_tab(MobileTab::Journals, 75.0)),
                ),
                (
                    "page_multi",
                    Box::new(|s| {
                        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                    }),
                ),
                ("page_doclink_multi", Box::new(open_doclink_multi)),
                (
                    "page_trash",
                    Box::new(|s| {
                        s.open_doc("doc-trash", Origin::Direct(DirectKind::AllDocs));
                    }),
                ),
                (
                    "location_sheet",
                    Box::new(|s| {
                        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                        s.open_sheet(MobileSheet::LocationAndTrail, 100.0);
                        s.settle_animations(500.0);
                    }),
                ),
                (
                    "search",
                    Box::new(|s| {
                        s.close_sheet(600.0);
                        s.settle_animations(1000.0);
                        s.switch_tab(MobileTab::Search, 1000.0);
                    }),
                ),
                ("settings", Box::new(|s| s.open_settings())),
                (
                    "experimental_sheet",
                    Box::new(|s| {
                        s.activate_setting(SettingsGroupId::Experimental, 1100.0);
                        s.toggle_experimental_flag(ExperimentalFlag::MobileEdgelessEditing);
                        s.settle_animations(1600.0);
                    }),
                ),
                (
                    "doc_info_sheet",
                    Box::new(|s| {
                        s.close_sheet(1700.0);
                        s.settle_animations(2200.0);
                        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                        s.open_sheet(MobileSheet::DocInfo, 2200.0);
                        s.settle_animations(2700.0);
                    }),
                ),
                (
                    "journal_page",
                    Box::new(|s| {
                        s.close_sheet(2800.0);
                        s.settle_animations(3300.0);
                        s.open_doc("doc-journal", Origin::Journal);
                    }),
                ),
                (
                    "drawer_filter",
                    Box::new(|s| {
                        s.open_workspace_drawer(Some("mobile.page.drawer_btn"), 3300.0);
                        s.set_drawer_filter("Sync");
                        s.settle_animations(3800.0);
                    }),
                ),
                (
                    "cloud_sign_in_email",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_sign_in_email(s);
                    }),
                ),
                (
                    "cloud_sign_in_code",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_sign_in_code(s);
                    }),
                ),
                (
                    "cloud_multi_server_drawer",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_multi_server_drawer(s);
                    }),
                ),
                (
                    "cloud_account_sheet",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_account_sheet(s);
                    }),
                ),
                (
                    "cloud_confirm_sign_out",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_confirm_sign_out(s);
                    }),
                ),
                (
                    "cloud_enable_cloud",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_enable_cloud(s);
                    }),
                ),
                (
                    "cloud_reauth_collaborators",
                    Box::new(move |s| {
                        *s = seed_showcase_state(locale, theme, "2026-11-25");
                        setup_reauth_collaborators(s);
                    }),
                ),
            ];

            for (route_name, setup) in &routes {
                session.update_state(|s| setup(s))?;
                let snap = session.frame()?;
                frames += 1;
                let ctx = format!("{tag_prefix}/{route_name}");
                write_snapshot(snapshots, &ctx, &snap)?;
                violations.extend(check_snapshot_bounds(&snap, vp_w as f32, vp_h as f32, &ctx));
                let (a11y_errors, tree) = session.update_state(|s| {
                    let tree = build_accessibility_tree(s, vp_w as f32, vp_h as f32);
                    let errs = validate_accessibility_tree(&tree);
                    (errs, tree)
                })?;
                if *route_name == "page_doclink_multi" {
                    let measured_bc = session.measured_breadcrumb()?;
                    check_doclink_switcher(
                        &snap,
                        &tree,
                        measured_bc.as_ref(),
                        locale,
                        &ctx,
                        &mut violations,
                    );
                }
                for err in a11y_errors {
                    violations.push(format!("{ctx}: a11y {err}"));
                }
            }
        }
        MatrixCase::FontScale { locale } => {
            let mut state = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
            state.font_scale = 1.35;
            let session = start_session(320, 568, 1.0, state)?;
            for route_name in [
                "page_multi",
                "page_doclink_multi",
                "location_sheet",
                "cloud_sign_in_email",
                "cloud_multi_server_drawer",
                "cloud_confirm_sign_out",
                "cloud_enable_cloud",
                "cloud_reauth_collaborators",
            ] {
                session.update_state(|s| match route_name {
                    "page_doclink_multi" => open_doclink_multi(s),
                    "location_sheet" => {
                        s.open_doc("doc-arch", Origin::Direct(DirectKind::Home));
                        s.open_sheet(MobileSheet::LocationAndTrail, 100.0);
                        s.settle_animations(500.0);
                    }
                    "cloud_sign_in_email" => {
                        let mut fresh = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
                        fresh.font_scale = 1.35;
                        setup_sign_in_email(&mut fresh);
                        *s = fresh;
                    }
                    "cloud_multi_server_drawer" => {
                        let mut fresh = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
                        fresh.font_scale = 1.35;
                        setup_multi_server_drawer(&mut fresh);
                        *s = fresh;
                    }
                    "cloud_confirm_sign_out" => {
                        let mut fresh = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
                        fresh.font_scale = 1.35;
                        setup_confirm_sign_out(&mut fresh);
                        *s = fresh;
                    }
                    "cloud_enable_cloud" => {
                        let mut fresh = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
                        fresh.font_scale = 1.35;
                        setup_enable_cloud(&mut fresh);
                        *s = fresh;
                    }
                    "cloud_reauth_collaborators" => {
                        let mut fresh = seed_showcase_state(locale, ThemeMode::Light, "2026-11-25");
                        fresh.font_scale = 1.35;
                        setup_reauth_collaborators(&mut fresh);
                        *s = fresh;
                    }
                    _ => s.open_doc("doc-arch", Origin::Direct(DirectKind::Home)),
                })?;
                let snap = session.frame()?;
                frames += 1;
                let ctx = format!("{tag_prefix}/{route_name}");
                write_snapshot(snapshots, &ctx, &snap)?;
                violations.extend(check_snapshot_bounds(&snap, 320.0, 568.0, &ctx));
                if route_name == "page_doclink_multi" {
                    let tree =
                        session.update_state(|s| build_accessibility_tree(s, 320.0, 568.0))?;
                    let measured_bc = session.measured_breadcrumb()?;
                    check_doclink_switcher(
                        &snap,
                        &tree,
                        measured_bc.as_ref(),
                        locale,
                        &ctx,
                        &mut violations,
                    );
                }
            }
        }
    }
    Ok((violations, frames))
}

/// Audits every case whose tag contains `only` (all cases without it) on `jobs` threads.
/// With `snapshots`, writes the frame of each route there as JSON.
pub(super) fn run_audit_matrix(
    jobs: usize,
    only: Option<&str>,
    snapshots: Option<&Path>,
) -> Result<()> {
    let mut cases = matrix_cases();
    select_only(&mut cases, only, MatrixCase::tag)?;
    if let Some(dir) = snapshots {
        std::fs::create_dir_all(dir)?;
    }
    let mut all_violations: Vec<String> = Vec::new();
    let mut states_audited = 0usize;
    let mut frames_audited = 0usize;
    for (case, result) in cases.iter().zip(run_in_order(&cases, jobs, |case| {
        audit_case(case, snapshots)
    })) {
        let (violations, frames) = result?;
        if !matches!(case, MatrixCase::Mirror { .. }) {
            states_audited += 1;
        }
        frames_audited += frames;
        all_violations.extend(violations);
    }

    let report = json!({
        "states_audited": states_audited,
        "frames_audited": frames_audited,
        "violations": all_violations.len(),
        "details": all_violations,
    });
    println!("{}", serde_json::to_string_pretty(&report)?);
    if !all_violations.is_empty() {
        bail!(
            "audit-matrix failed with {} violations",
            all_violations.len()
        );
    }
    Ok(())
}
