//! The host clock that moves the date of today across local midnight.

use std::{rc::Rc, time::Duration};

use super::DesktopShellView;

impl DesktopShellView {
    /// Poll `now_ms` every 60 seconds on the scheduler clock and move the date of today when
    /// the local date changes. Without a clock the shell keeps the date that it started with.
    /// Calling this again replaces and cancels the previous timer task.
    pub fn set_clock(&mut self, now_ms: Rc<dyn Fn() -> i64>, cx: &mut ui::Context<Self>) {
        let current = self.state.set_wall_clock(Rc::clone(&now_ms));
        if !self.public_reader.is_open()
            && self
                .state
                .follow_local_date(current, &|ms| self.local_zone.offset_minutes(ms))
        {
            cx.notify();
        }
        let clock = self.cloud_clock.0.clone();
        let task = cx.spawn(async move |shell, cx| {
            loop {
                clock.timer(Duration::from_secs(60)).await;
                let alive = shell.update(cx, |shell, cx| {
                    if !shell.public_reader.is_open()
                        && shell
                            .state
                            .follow_local_date(now_ms(), &|ms| shell.local_zone.offset_minutes(ms))
                    {
                        cx.notify();
                    }
                });
                if alive.is_err() {
                    break;
                }
            }
        });
        self.calendar_clock = Some(task);
    }
}

#[cfg(test)]
mod tests {
    use std::{cell::Cell, rc::Rc, time::Duration};

    use blocksuite_editor::{block_flow::civil_from_days, database::days_from_civil};
    use ui_tokens::ThemeMode;

    use crate::{DesktopAppState, editor_host::tests::open_test_shell, views_extra::LocalZone};

    const DAY_MS: i64 = 86_400_000;

    fn local_date_string(ms: i64, zone: &LocalZone) -> String {
        let day = (ms + i64::from(zone.offset_minutes(ms)) * 60_000).div_euclid(DAY_MS);
        let (year, month, day) = civil_from_days(day);
        format!("{year:04}-{month:02}-{day:02}")
    }

    #[cfg(not(target_family = "wasm"))]
    #[test]
    fn calendar_clock_seeds_on_attach_waits_60s_for_midnight_and_cancels_on_replace() {
        let zone = LocalZone::system();
        let day0_ms = days_from_civil(2026, 12, 7) * DAY_MS + 12 * 3_600_000;
        let day1_ms = day0_ms + DAY_MS;
        let day2_ms = day1_ms + DAY_MS;
        let today = local_date_string(day0_ms, &zone);
        let tomorrow = local_date_string(day1_ms, &zone);
        let day_after = local_date_string(day2_ms, &zone);

        let state = DesktopAppState::seed_showcase(ThemeMode::Light, &today);
        let (platform, app, handle, window) = open_test_shell(state, 1280, 800);

        let calls_a = Rc::new(Cell::new(0usize));
        let now_a = Rc::new(Cell::new(day0_ms));
        let clock_a: Rc<dyn Fn() -> i64> = {
            let calls = Rc::clone(&calls_a);
            let now = Rc::clone(&now_a);
            Rc::new(move || {
                calls.set(calls.get() + 1);
                now.get()
            })
        };

        app.update(|app| {
            handle
                .update(app, |shell, _, cx| shell.set_clock(clock_a, cx))
                .expect("set clock A");
        });
        assert_eq!(calls_a.get(), 1, "set_clock samples once on attach");

        for _ in 0..3 {
            window.request_frame();
            platform.run_until_parked();
        }
        assert_eq!(calls_a.get(), 1, "renders must never sample the clock");

        platform.advance_clock(Duration::from_secs(59));
        platform.run_until_parked();
        window.request_frame();
        assert_eq!(calls_a.get(), 1, "clock must not fire before 60 seconds");

        now_a.set(day1_ms);
        platform.advance_clock(Duration::from_secs(1));
        platform.run_until_parked();
        assert_eq!(calls_a.get(), 2);
        app.update(|app| {
            handle
                .update(app, |shell, _, _| {
                    assert_eq!(shell.state.today_date, tomorrow);
                })
                .expect("read today_date");
        });

        let calls_b = Rc::new(Cell::new(0usize));
        let now_b = Rc::new(Cell::new(day1_ms));
        let clock_b: Rc<dyn Fn() -> i64> = {
            let calls = Rc::clone(&calls_b);
            let now = Rc::clone(&now_b);
            Rc::new(move || {
                calls.set(calls.get() + 1);
                now.get()
            })
        };
        app.update(|app| {
            handle
                .update(app, |shell, _, cx| shell.set_clock(clock_b, cx))
                .expect("replace clock with B");
        });
        assert_eq!(calls_b.get(), 1);

        now_b.set(day2_ms);
        platform.advance_clock(Duration::from_secs(60));
        platform.run_until_parked();
        assert_eq!(calls_a.get(), 2, "replaced clock task must be cancelled");
        assert_eq!(calls_b.get(), 2);
        app.update(|app| {
            handle
                .update(app, |shell, _, _| {
                    assert_eq!(shell.state.today_date, day_after);
                })
                .expect("read updated today_date");
        });
    }
}
