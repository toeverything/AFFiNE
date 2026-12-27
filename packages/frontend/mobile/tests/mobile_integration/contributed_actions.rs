//! A contributed `DocActions` row lists before `Export`, publishes an accessibility node, and
//! runs on the page after the sheet closes. A row without the `contrib.` prefix is not added,
//! and a shell without contributions lists none.

use std::{cell::RefCell, rc::Rc};

use affine_client::{DirectKind, Origin};
use affine_mobile::{
    ContextAction, DocScope, Locale, MobileA11yAction, MobileSheet, MobileShellView,
    WindowContributions, register_mobile_fonts, seed_showcase_state, state::DocAction,
};
use ui::{
    Application, Bounds, HeadlessPlatform, WindowBounds, WindowOptions, point, prelude::*, px, size,
};
use ui_tokens::{ThemeMode, icons};

const DOC: &str = "doc-arch";

thread_local! {
    static RAN: RefCell<Vec<DocScope>> = const { RefCell::new(Vec::new()) };
}

fn action(id: &'static str) -> ContextAction {
    ContextAction {
        id,
        label: "Sample action",
        label_in: None,
        icon: icons::INFORMATION,
        visible: None,
        run: Rc::new(|scope, _| RAN.with(|ran| ran.borrow_mut().push(scope.clone()))),
    }
}

fn configure(slots: &mut WindowContributions<'_>) {
    slots.add_context_action(action("contrib.sample"));
    slots.add_context_action(action("unprefixed.action"));
}

#[test]
fn contributed_doc_actions_need_the_prefix_list_before_export_and_run_after_the_sheet_closes() {
    for contributed in [false, true] {
        let platform = HeadlessPlatform::new(390, 844, 1.0);
        let handle = Rc::new(RefCell::new(None));
        let handle_out = handle.clone();
        let app = Application::with_platform(platform.clone()).run_embedded(move |cx| {
            register_mobile_fonts(cx).expect("fonts");
            let mut state = seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25");
            state.open_doc(DOC, Origin::Direct(DirectKind::Home));
            state.open_sheet_from(MobileSheet::DocActions, Some("mobile.page.more_btn"), 0.0);
            let bounds = Bounds::new(point(px(0.0), px(0.0)), size(px(390.0), px(844.0)));
            let options = WindowOptions {
                window_bounds: Some(WindowBounds::Windowed(bounds)),
                ..WindowOptions::default()
            };
            let window = cx.open_window(options, |_, cx| {
                cx.new(|cx| {
                    let mut shell = MobileShellView::new(state, cx);
                    shell.enable_native_export(false);
                    if contributed {
                        shell.configure(configure);
                    }
                    shell
                })
            });
            *handle_out.borrow_mut() = Some(window.expect("window"));
        });
        let handle = handle.borrow_mut().take().unwrap();
        let window = platform.windows().into_iter().next().unwrap();
        window.request_frame();
        platform.run_until_parked();
        window.request_frame();

        let row = DocAction::Contributed {
            id: "contrib.sample",
            label: "Sample action",
            icon: icons::INFORMATION,
        };
        let activated = app.update(|cx| {
            handle
                .update(cx, |shell, window, cx| {
                    let rows = shell.state.doc_actions(DOC);
                    let at = |action| rows.iter().position(|row| *row == action);
                    let export = at(DocAction::Export).unwrap();
                    let listed = (
                        at(row).map(|index| index + 1 == export),
                        window
                            .frame_snapshot()
                            .elements
                            .contains_key("contrib.sample"),
                        shell
                            .published_a11y_tree
                            .nodes
                            .contains_key("contrib.sample"),
                    );
                    let expected = (contributed.then_some(true), contributed, contributed);
                    assert_eq!(listed, expected, "contributed: {contributed}");
                    let unprefixed = rows.iter().any(|row| row.a11y_id() == "unprefixed.action");
                    assert!(!unprefixed, "contributed: {contributed}");
                    let activated =
                        shell.perform_a11y_action("contrib.sample", MobileA11yAction::Activate, cx);
                    let open = shell.state.active_sheet == MobileSheet::DocActions;
                    assert_eq!(open, !contributed, "contributed: {contributed}");
                    activated
                })
                .unwrap()
        });
        assert_eq!(activated, contributed);
    }
    let expected = DocScope {
        account: None,
        workspace_id: seed_showcase_state(Locale::En, ThemeMode::Light, "2026-11-25")
            .active_workspace_id()
            .to_owned(),
        doc_id: DOC.to_owned(),
    };
    assert_eq!(RAN.with(|ran| ran.borrow().clone()), [expected]);
}
