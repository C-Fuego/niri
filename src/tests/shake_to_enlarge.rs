use niri_config::Config;

use super::Fixture;

#[test]
fn relative_and_absolute_motion_trigger_cursor_enlargement() {
    for absolute in [false, true] {
        let mut f = Fixture::with_config(
            Config::parse_mem("cursor { shake-to-enlarge { threshold 50; }; }").unwrap(),
        );
        f.add_output(1, (1280, 720));
        let id = f.add_client();
        let pointer = f.client(id).state.virtual_pointer();
        for (x, dx) in [(100, 100.), (200, 100.), (100, -100.)] {
            if absolute {
                pointer.motion_absolute(0, x, 200, 1280, 720);
            } else {
                pointer.motion(0, dx, 0.);
            }
            pointer.frame();
        }
        f.roundtrip(id);
        assert!(f.niri().pointer_grow_zoom > 1.);
        assert!(f.niri().pointer_enlarged_until.is_some());

        let disabled = Config::parse_mem("cursor { shake-to-enlarge { off; }; }").unwrap();
        f.niri_state().reload_config(Ok(disabled));
        assert!(f.niri().pointer_enlarged_until.is_none());
        assert!(f.niri().pointer_scale_animation.is_none());
        assert_eq!(f.niri().pointer_grow_zoom, 1.);
    }
}

#[test]
fn continuing_shake_grows_to_hard_cap() {
    let config = Config::parse_mem("cursor { shake-to-enlarge { threshold 1; zoom-factor 2; hold-duration-ms 5000; grow; grow-speed 1; }; }").unwrap();
    let mut f = Fixture::with_config(config);
    f.add_output(1, (1280, 720));
    let id = f.add_client();
    let pointer = f.client(id).state.virtual_pointer();
    for _ in 0..40 {
        pointer.motion(0, 100., 0.);
        pointer.frame();
    }
    f.roundtrip(id);
    assert_eq!(f.niri().pointer_grow_zoom, 30.);
    assert!(f.niri().pointer_enlarged_until.is_some());
}

// Scheduling tests. Shake energy and the hold run on real monotonic `Instant`s, injected here via
// `pointer_motion_absolute_shake_at`; the animation clock is moved independently (and may be
// frozen, slowed down or rewound) to show the hold does not depend on it. Except for the
// `dispatches_*` test, the hold wakeup is invoked by hand (its real registration is removed
// first), so nothing depends on wall-clock time.
mod scheduling {
    use std::time::{Duration, Instant};

    use niri_config::Config;
    use smithay::reexports::calloop::timer::TimeoutAction;
    use smithay::utils::Point;

    use super::Fixture;
    use crate::niri::Niri;

    const HOLD: Duration = Duration::from_millis(5000);

    fn fixture(extra: &str) -> Fixture {
        fixture_with_hold(5000, extra)
    }

    fn fixture_with_hold(hold_ms: u32, extra: &str) -> Fixture {
        let config = format!(
            "cursor {{ shake-to-enlarge {{ threshold 50; zoom-factor 2; hold-duration-ms {hold_ms}; {extra} }}; }}"
        );
        let mut f = Fixture::with_config(Config::parse_mem(&config).unwrap());
        f.add_output(1, (1280, 720));
        f
    }

    /// Sets the (animation) clock's unadjusted time; unrelated to the hold's real time.
    fn set_clock(niri: &mut Niri, t: Duration) {
        niri.clock.set_unadjusted(t);
    }

    /// Two fast samples 10 ms apart starting at `t`; returns the time of the second.
    fn shake(niri: &mut Niri, t: Instant, from_x: f64) -> Instant {
        niri.pointer_motion_absolute_shake_at(Point::from((from_x, 100.)), t);
        let t = t + Duration::from_millis(10);
        niri.pointer_motion_absolute_shake_at(Point::from((from_x + 800., 100.)), t);
        t
    }

    /// Fires the hold wakeup as the event loop would, minus the real registration.
    fn fire_hold_timer(f: &mut Fixture, now: Instant) -> TimeoutAction {
        let niri = f.niri();
        if let Some(token) = niri.pointer_hold_timer.take() {
            niri.event_loop.remove(token);
        }
        // Pretend it is the registration that is firing.
        let action = niri.pointer_hold_timer_fired(now);
        niri.pointer_hold_timer = None;
        action
    }

    /// Pretends every queued redraw was rendered (without touching the clock).
    fn drain_redraws(f: &mut Fixture) {
        let niri = f.niri();
        for state in niri.output_state.values_mut() {
            state.redraw_state = crate::niri::RedrawState::Idle;
        }
        for output in niri.queued_outputs() {
            assert!(!niri.is_queued(&output));
        }
    }

    #[test]
    fn retreats_without_any_further_input() {
        let mut f = fixture("");
        let base = Instant::now();
        set_clock(f.niri(), Duration::from_secs(100));
        let t1 = shake(f.niri(), base, 100.);
        let niri = f.niri();
        assert_eq!(niri.pointer_enlarged_until, Some(t1 + HOLD));
        assert!(niri.pointer_hold_timer.is_some());
        assert_eq!(niri.pointer_scale_animation.as_ref().unwrap().to(), 2.);

        drain_redraws(&mut f);

        // Deadline passes with no input at all: only the wakeup runs. The enlargement has long
        // finished on the animation clock, so the retreat starts from 2.
        set_clock(f.niri(), Duration::from_secs(110));
        assert!(matches!(
            fire_hold_timer(&mut f, t1 + HOLD),
            TimeoutAction::Drop
        ));
        let niri = f.niri();
        assert!(niri.pointer_enlarged_until.is_none());
        assert_eq!(niri.pointer_grow_zoom, 1.);
        let anim = niri.pointer_scale_animation.as_ref().unwrap();
        assert_eq!((anim.from(), anim.to()), (2., 1.));
        assert!(niri.pointer_scale_animation_ongoing());
        // The retreat must get a frame even though nothing else asked for one.
        let output = niri.output_state.keys().next().unwrap().clone();
        assert!(niri.is_queued(&output));
    }

    #[test]
    fn hold_not_expired_is_not_cut_short_by_early_wakeup() {
        let mut f = fixture("");
        let base = Instant::now();
        let t1 = shake(f.niri(), base, 100.);
        // Keep shaking later in the hold: the deadline moves, the single timer stays.
        let token = f.niri().pointer_hold_timer;
        let t2 = shake(f.niri(), t1 + Duration::from_millis(3000), 100.);
        let niri = f.niri();
        assert_eq!(niri.pointer_hold_timer, token);
        assert_eq!(niri.pointer_enlarged_until, Some(t2 + HOLD));

        // The original deadline fires: must re-arm at the new absolute deadline, not retreat.
        let action = niri.pointer_hold_timer_fired(t1 + HOLD);
        assert!(matches!(action, TimeoutAction::ToInstant(at) if at == t2 + HOLD));
        assert!(niri.pointer_enlarged_until.is_some());
        assert_eq!(niri.pointer_scale_animation.as_ref().unwrap().to(), 2.);
        assert!(niri.pointer_hold_timer.is_some());
    }

    #[test]
    fn one_hold_timer_regardless_of_event_count() {
        let mut f = fixture("");
        let base = Instant::now();
        let mut t = shake(f.niri(), base, 100.);
        let token = f.niri().pointer_hold_timer;
        assert!(token.is_some());
        for i in 0..50 {
            t = shake(
                f.niri(),
                t + Duration::from_millis(5),
                if i % 2 == 0 { 100. } else { 900. },
            );
            assert_eq!(f.niri().pointer_hold_timer, token);
        }
    }

    #[test]
    fn hold_ignores_animation_clock() {
        let mut f = fixture("");
        let base = Instant::now();
        let niri = f.niri();
        niri.clock.set_rate(0.);
        set_clock(niri, Duration::from_secs(1000));
        let t1 = shake(niri, base, 100.);
        // Rewinding the clock does not extend the hold...
        set_clock(niri, Duration::from_secs(10));
        assert_eq!(niri.pointer_enlarged_until, Some(t1 + HOLD));
        // ...and a frozen / stopped one does not stop its expiry.
        set_clock(niri, Duration::from_secs(1000));
        assert!(matches!(
            fire_hold_timer(&mut f, t1 + HOLD),
            TimeoutAction::Drop
        ));
        let niri = f.niri();
        assert!(niri.pointer_enlarged_until.is_none());
        assert_eq!(niri.pointer_scale_animation.as_ref().unwrap().to(), 1.);
    }

    #[test]
    fn shake_energy_ignores_animation_clock() {
        let mut f = fixture("");
        let base = Instant::now();
        let niri = f.niri();
        // A slowed-down clock must not stretch the 3/s energy decay.
        niri.clock.set_rate(0.01);
        set_clock(niri, Duration::from_secs(1000));
        niri.pointer_motion_absolute_shake_at(Point::from((0., 100.)), base);
        niri.pointer_motion_absolute_shake_at(Point::from((800., 100.)), base);
        assert!(niri.pointer_shake_energy > 790.);
        set_clock(niri, Duration::from_secs(1000));
        niri.pointer_motion_absolute_shake_at(
            Point::from((800., 100.)),
            base + Duration::from_secs(2),
        );
        assert!(niri.pointer_shake_energy < 10.);
    }

    #[test]
    fn redraw_keeps_in_progress_enlargement() {
        let mut f = fixture("");
        let base = Instant::now();
        let t1 = shake(f.niri(), base, 100.);
        let output = f.niri_output(1);
        let niri = f.niri();
        let before = niri.pointer_scale_animation.as_ref().unwrap().clone();
        assert_eq!(before.to(), 2.);

        // A redraw mid-animation with the hold still active must not replace the animation.
        let ongoing =
            niri.prepare_pointer_scale_for_redraw(&output, t1 + Duration::from_millis(20));
        let after = niri.pointer_scale_animation.as_ref().unwrap();
        assert_eq!(after.to(), 2.);
        assert_eq!(after.from(), before.from());
        assert!(ongoing);
    }

    #[test]
    fn redraw_presentation_time_cannot_expire_the_hold_early() {
        let mut f = fixture("");
        let base = Instant::now();
        let niri = f.niri();
        set_clock(niri, Duration::from_secs(100));
        let t1 = shake(niri, base, 100.);
        let output = f.niri_output(1);
        // The redraw freezes the animation clock at a far-future presentation time, as
        // `Niri::redraw` does; the real time is still well inside the hold.
        let niri = f.niri();
        set_clock(niri, Duration::from_secs(100) + HOLD * 2);
        niri.prepare_pointer_scale_for_redraw(&output, t1 + Duration::from_millis(100));
        assert_eq!(niri.pointer_enlarged_until, Some(t1 + HOLD));
        assert!(niri.pointer_hold_timer.is_some());
        assert_eq!(niri.pointer_scale_animation.as_ref().unwrap().to(), 2.);
    }

    #[test]
    fn redraw_after_hold_expiry_retreats_from_current_value() {
        let mut f = fixture("");
        let base = Instant::now();
        set_clock(f.niri(), Duration::from_secs(100));
        let t1 = shake(f.niri(), base, 100.);
        let output = f.niri_output(1);
        // Animation completed, hold running: redraw spins no more frames.
        set_clock(f.niri(), Duration::from_secs(104));
        assert!(!f
            .niri()
            .prepare_pointer_scale_for_redraw(&output, t1 + Duration::from_millis(4000)));
        assert_eq!(f.niri().pointer_scale_animation.as_ref().unwrap().to(), 2.);

        // A redraw (not the timer) is the first to see the expiry.
        assert!(f
            .niri()
            .prepare_pointer_scale_for_redraw(&output, t1 + HOLD + Duration::from_millis(1)));
        let niri = f.niri();
        assert!(niri.pointer_enlarged_until.is_none());
        assert!(niri.pointer_hold_timer.is_none());
        let anim = niri.pointer_scale_animation.as_ref().unwrap();
        assert_eq!(anim.to(), 1.);
        assert_eq!(anim.from(), 2.);

        // Once the retreat is done, nothing is left running.
        set_clock(niri, Duration::from_secs(120));
        assert!(
            !niri.prepare_pointer_scale_for_redraw(&output, t1 + HOLD + Duration::from_secs(10))
        );
        assert!(niri.pointer_scale_animation.is_none());
    }

    #[test]
    fn grow_continues_during_hold_and_resets_after_expiry() {
        let mut f = fixture("grow; grow-speed 1;");
        let base = Instant::now();
        let t1 = shake(f.niri(), base, 100.);
        let zoom = f.niri().pointer_grow_zoom;
        assert!(zoom >= 2.);
        let t2 = shake(f.niri(), t1 + Duration::from_millis(50), 100.);
        assert!(f.niri().pointer_grow_zoom > zoom);

        // After the hold expired, a new shake starts over at the base zoom.
        fire_hold_timer(&mut f, t2 + HOLD + Duration::from_millis(1));
        let t3 = t2 + HOLD + Duration::from_secs(1);
        f.niri()
            .pointer_motion_absolute_shake_at(Point::from((100., 100.)), t3);
        assert_eq!(f.niri().pointer_grow_zoom, 2.);
    }

    #[test]
    fn disabling_clears_timer_and_state() {
        let mut f = fixture("");
        let base = Instant::now();
        shake(f.niri(), base, 100.);
        assert!(f.niri().pointer_hold_timer.is_some());
        let disabled = Config::parse_mem("cursor { shake-to-enlarge { off; }; }").unwrap();
        f.niri_state().reload_config(Ok(disabled));
        let niri = f.niri();
        assert!(niri.pointer_hold_timer.is_none());
        assert!(niri.pointer_enlarged_until.is_none());
        assert!(niri.pointer_scale_animation.is_none());
        assert_eq!(niri.pointer_grow_zoom, 1.);
        assert!(niri.pointer_last_position.is_none());
    }

    #[test]
    fn inactive_monitors_do_not_queue_redraws_until_reactivated() {
        let mut f = fixture("");
        let base = Instant::now();
        set_clock(f.niri(), Duration::from_secs(100));
        let t1 = shake(f.niri(), base, 100.);
        set_clock(f.niri(), Duration::from_secs(110));
        drain_redraws(&mut f);
        f.niri().monitors_active = false;

        fire_hold_timer(&mut f, t1 + HOLD);
        let niri = f.niri();
        // State is settled (hold cleared) even though nothing is rendered...
        assert!(niri.pointer_enlarged_until.is_none());
        let output = niri.output_state.keys().next().unwrap().clone();
        // ...and no redraw was queued for a switched-off monitor.
        assert!(!niri.is_queued(&output));

        // Redraw on wake-up (queue_redraw_all in activate_monitors) renders the retreat.
        niri.monitors_active = true;
        niri.queue_redraw_all();
        assert!(niri.is_queued(&output));
        assert!(niri.prepare_pointer_scale_for_redraw(&output, t1 + HOLD));
    }

    #[test]
    fn removed_output_and_multiple_outputs() {
        let mut f = fixture("");
        f.add_output(2, (1280, 720));
        let base = Instant::now();
        set_clock(f.niri(), Duration::from_secs(100));
        let t1 = shake(f.niri(), base, 100.);
        set_clock(f.niri(), Duration::from_secs(110));
        drain_redraws(&mut f);

        // Removing one output mid-hold leaves the shared state and timer intact.
        let out2 = f.niri_output(2);
        f.niri().remove_output(&out2);
        assert!(f.niri().pointer_hold_timer.is_some());
        assert!(f.niri().pointer_enlarged_until.is_some());

        // Re-adding it gets the live state; the expiry then redraws every present output.
        f.add_output(2, (1280, 720));
        drain_redraws(&mut f);
        assert!(matches!(
            fire_hold_timer(&mut f, t1 + HOLD),
            TimeoutAction::Drop
        ));
        let niri = f.niri();
        for output in niri.queued_outputs() {
            assert!(niri.is_queued(&output));
        }
        // The redraw of one output sees the already-started retreat; the animation is shared.
        let out1 = f.niri_output(1);
        assert!(f.niri().prepare_pointer_scale_for_redraw(&out1, t1 + HOLD));
        assert_eq!(f.niri().pointer_scale_animation.as_ref().unwrap().to(), 1.);
    }

    /// Real calloop dispatch: no input after the shake, the registered absolute-deadline timer
    /// itself must end the hold. The loop blocks in `dispatch` until the timer is due, bounded
    /// by an overall limit so a regression fails instead of hanging.
    #[test]
    fn dispatches_expiry_through_the_event_loop_without_input() {
        let mut f = fixture_with_hold(40, "");

        let start = Instant::now();
        let t0 = crate::utils::get_monotonic_time();
        set_clock(f.niri(), t0);
        shake(f.niri(), start, 100.);
        assert!(f.niri().pointer_hold_timer.is_some());
        // The enlargement is finished on the animation clock, and the clock stays at this lazy
        // sample (as within one event loop iteration) while the timer callback runs.
        set_clock(f.niri(), t0 + Duration::from_secs(10));
        drain_redraws(&mut f);

        // Only the event loop is dispatched (not `refresh_and_flush_clients`, which would render
        // the queued redraw), so the state the timer callback left behind can be checked.
        let limit = start + Duration::from_secs(10);
        let server = &mut f.state.server;
        while server.state.niri.pointer_enlarged_until.is_some() {
            let now = Instant::now();
            assert!(now < limit, "hold timer never fired in the event loop");
            server
                .event_loop
                .dispatch(Some(limit - now), &mut server.state)
                .unwrap();
        }

        // It was not cut short, and the wakeup is gone with the expiry.
        assert!(start.elapsed() >= Duration::from_millis(40));
        let niri = f.niri();
        assert!(niri.pointer_hold_timer.is_none());
        assert_eq!(niri.pointer_grow_zoom, 1.);
        let anim = niri.pointer_scale_animation.as_ref().unwrap();
        assert_eq!((anim.from(), anim.to()), (2., 1.));
        let output = niri.output_state.keys().next().unwrap().clone();
        assert!(niri.is_queued(&output));
    }
}
