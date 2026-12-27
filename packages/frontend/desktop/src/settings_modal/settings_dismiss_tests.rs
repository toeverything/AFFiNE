//! A running account deletion keeps its confirmation, which is a `persistent` layer of the
//! dismiss stack, and the settings dialog under it.

use affine_client::remote::RemoteError;

use super::{
    Page,
    settings_cloud_ui_tests::{
        click_in_settings, has, scroll_to_end, signed_in_session, type_text,
    },
    settings_controls_tests::MockState,
};

#[test]
fn a_running_account_deletion_keeps_its_confirmation_and_the_settings_from_every_focus() {
    let (session, shared) = signed_in_session(MockState::default());
    shared.borrow_mut().settings.delete_error = Some(RemoteError::OwnsTeamWorkspace);
    session.click(Page::Account.id());
    session.run_until_parked();
    scroll_to_end(&session);
    click_in_settings(&session, "desktop.settings.account.delete");
    session.run_until_parked();
    type_text(&session, "lin@example.com");
    session.press_key("enter");
    // The request is out until the executor runs: `Escape` twice and a press beside the card
    // keep the confirmation and the settings, wherever the focus is.
    for focus in ["confirmation", "shell root", "nothing"] {
        session.shell(|view, window, cx| match focus {
            "shell root" => window.focus(&view.focus_handle, cx),
            "nothing" => window.blur(cx),
            _ => {}
        });
        session.press_key("escape");
        session.press_key("escape");
        session.click_point(ui::point(ui::px(6.0), ui::px(400.0)));
        assert!(
            has(&session, "desktop.settings.account.delete_confirm"),
            "{focus}: the confirmation stays"
        );
        assert!(
            has(&session, "desktop.settings.modal"),
            "{focus}: the settings stay"
        );
    }
    // Once the answer is in, the first `Escape` closes only the confirmation.
    session.run_until_parked();
    assert_eq!(shared.borrow().settings.delete_calls, 1);
    session.press_key("escape");
    assert!(!has(&session, "desktop.settings.account.delete_confirm"));
    assert!(has(&session, "desktop.settings.modal"));
}
