//! Tests for the suspend-state transitions of minimized windows (stage 3 P2).
//!
//! Our fork arbitrates the xdg-toplevel suspended hint centrally in
//! `Niri::refresh_window_states` (lock, DPMS and screencasts), while the workspace lifts the
//! hint when the grid overview shows live previews and marks a hidden minimized window settled
//! (via `Workspace::suspend_minimized_hidden`) on the client's catching-up commit. These tests
//! pin the transitions across those two mechanisms, so the arbiter neither re-suspends a window
//! that is showing in the grid nor leaves a settled hidden window running.

use smithay::desktop::Window;
use smithay::reexports::wayland_protocols::xdg::shell::client::xdg_toplevel;
use wayland_client::protocol::wl_surface::WlSurface as ClientWlSurface;

use super::*;
use crate::tests::client::ClientId;

fn map_window(f: &mut Fixture, id: ClientId) -> (Window, ClientWlSurface) {
    let window = f.client(id).create_window();
    let surface = window.surface.clone();
    window.commit();
    f.roundtrip(id);

    let window = f.client(id).window(&surface);
    window.attach_new_buffer();
    window.set_size(100, 100);
    window.ack_last_and_commit();
    f.double_roundtrip(id);

    let state = f.niri_state();
    let handle = state
        .niri
        .layout
        .windows()
        .map(|(_, m)| m.window.clone())
        .collect::<Vec<_>>()
        .pop()
        .unwrap();

    (handle, surface)
}

fn is_suspended(f: &mut Fixture, window: &Window) -> bool {
    let state = f.niri_state();
    state
        .niri
        .layout
        .windows()
        .find(|(_, m)| &m.window == window)
        .map(|(_, m)| m.is_suspended())
        .expect("window must still be in the layout")
}

/// Tracks how many configures the test client has already seen, so we only ack fresh ones
/// (re-acking an old serial is a protocol error).
#[derive(Default)]
struct ClientSync {
    seen_configures: usize,
}

impl ClientSync {
    /// Lets the client catch up: resizes its viewport to the latest configure's size (like a real
    /// client would), acks it and commits. Without a fresh configure it just commits.
    fn sync(&mut self, f: &mut Fixture, id: ClientId, surface: &ClientWlSurface) {
        // A single roundtrip is sometimes not enough for the configure to reach the client when
        // tests run in parallel (see Fixture::double_roundtrip).
        f.double_roundtrip(id);

        let has_new_configure = {
            let wc = f.client(id).window(surface);
            wc.configures_received.len() > self.seen_configures
        };

        if has_new_configure {
            let wc = f.client(id).window(surface);
            let (w, h) = wc.configures_received.last().unwrap().1.size;
            wc.set_size(u16::try_from(w).unwrap(), u16::try_from(h).unwrap());
            wc.ack_last_and_commit();
        } else {
            // Nothing new to ack; a bare commit still lets a caught-up commit suspend us.
            let wc = f.client(id).window(surface);
            wc.commit();
        }

        self.seen_configures = f.client(id).window(surface).configures_received.len();
        f.double_roundtrip(id);
    }
}

fn minimize(f: &mut Fixture, window: &Window) {
    f.niri_state().minimize_window(window);
}

/// Minimize, then let the client commit the minimize resize, so the workspace marks it settled
/// and suspended.
fn minimize_and_settle(
    f: &mut Fixture,
    sync: &mut ClientSync,
    id: ClientId,
    window: &Window,
    surface: &ClientWlSurface,
) {
    minimize(f, window);
    sync.sync(f, id, surface);

    assert!(
        is_suspended(f, window),
        "a settled hidden minimized window must be suspended"
    );
}

#[test]
fn minimized_window_is_not_suspended_before_its_settling_commit() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let (window, surface) = map_window(&mut f, id);
    let mut sync = ClientSync::default();
    assert!(!is_suspended(&mut f, &window));

    // Minimizing resizes the window (fill to full height for a solo window). Until the client
    // acks and commits that resize, it must not be suspended: callback-paced clients like
    // Chromium stop rendering once suspended, which would leave the resize un-acked forever.
    minimize(&mut f, &window);
    f.roundtrip(id);

    assert!(
        !is_suspended(&mut f, &window),
        "a minimized window must not be suspended before it commits the minimize resize"
    );

    // The settling commit suspends it.
    sync.sync(&mut f, id, &surface);

    assert!(
        is_suspended(&mut f, &window),
        "the settling commit must suspend the hidden minimized window"
    );

    // The hint must reach the wire.
    let window_client = f.client(id).window(&surface);
    let configure = window_client
        .recent_configures()
        .last()
        .expect("expected a configure carrying the suspended state");
    assert!(
        configure.states.contains(&xdg_toplevel::State::Suspended),
        "the suspended hint must be sent to the client, got {configure}"
    );
}

#[test]
fn grid_open_lifts_suspension_from_minimized_windows() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let (window, surface) = map_window(&mut f, id);
    let mut sync = ClientSync::default();
    minimize_and_settle(&mut f, &mut sync, id, &window, &surface);

    // Opening the grid overview shows the minimized window's live preview, so it must get its
    // suspended hint lifted right away (and not be re-suspended by refresh_window_states).
    assert!(f.niri().layout.open_grid_overview());
    f.double_roundtrip(id);

    assert!(
        !is_suspended(&mut f, &window),
        "a minimized window visible in the open grid overview must not be suspended"
    );
    let window_client = f.client(id).window(&surface);
    let configure = window_client
        .recent_configures()
        .last()
        .expect("expected a configure lifting the suspended state");
    assert!(
        !configure.states.contains(&xdg_toplevel::State::Suspended),
        "the suspended hint must be lifted on the wire, got {configure}"
    );

    // Closing the grid hides the cell again; the next commit re-suspends it.
    assert!(f.niri().layout.close_grid_overview());
    sync.sync(&mut f, id, &surface);

    assert!(
        is_suspended(&mut f, &window),
        "a hidden minimized window must be suspended again after the grid closes"
    );
}

#[test]
fn restore_then_minimize_again_does_not_inherit_suspension() {
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let id = f.add_client();
    let (window, surface) = map_window(&mut f, id);
    let mut sync = ClientSync::default();
    minimize_and_settle(&mut f, &mut sync, id, &window, &surface);

    // Restore without activating; the suspended hint must be lifted right away.
    f.niri_state().unminimize_window(&window, false);
    sync.sync(&mut f, id, &surface);
    assert!(
        !is_suspended(&mut f, &window),
        "a restored window must not be suspended"
    );

    // Minimizing again must clear the readiness: the window is resized anew and must not be
    // considered settled until it commits that resize.
    minimize(&mut f, &window);
    f.roundtrip(id);
    assert!(
        !is_suspended(&mut f, &window),
        "re-minimizing must not inherit the previous suspension state"
    );

    // And the settling commit suspends it again.
    sync.sync(&mut f, id, &surface);
    assert!(
        is_suspended(&mut f, &window),
        "the second minimize must suspend after its settling commit"
    );
}

#[test]
fn minimized_windows_stay_suspended_when_monitors_power_back_on() {
    // Lock uses the same `suspend_all` branch of refresh_window_states as DPMS; the fixture has
    // no ext-session-lock client, so this exercises the combination through DPMS.
    let mut f = Fixture::new();
    f.add_output(1, (1920, 1080));
    let visible_id = f.add_client();
    let (visible_window, _) = map_window(&mut f, visible_id);

    let minimized_id = f.add_client();
    let (minimized_window, minimized_surface) = map_window(&mut f, minimized_id);
    let mut sync = ClientSync::default();
    minimize_and_settle(&mut f, &mut sync, minimized_id, &minimized_window, &minimized_surface);

    let power_off = |f: &mut Fixture| {
        let crate::niri::State { backend, niri } = f.niri_state();
        niri.deactivate_monitors(backend);
    };
    let power_on = |f: &mut Fixture| {
        let crate::niri::State { backend, niri } = f.niri_state();
        niri.activate_monitors(backend);
    };

    power_off(&mut f);
    f.double_roundtrip(visible_id);
    f.double_roundtrip(minimized_id);

    assert!(is_suspended(&mut f, &visible_window));
    assert!(is_suspended(&mut f, &minimized_window));

    // Powering back on unsuspends visible windows, but the hidden minimized window stays
    // suspended: it is not on screen and its next commit would suspend it again anyway.
    power_on(&mut f);
    f.double_roundtrip(visible_id);
    f.double_roundtrip(minimized_id);

    assert!(
        !is_suspended(&mut f, &visible_window),
        "a visible window must be unsuspended when monitors power back on"
    );
    assert!(
        is_suspended(&mut f, &minimized_window),
        "a hidden minimized window must stay suspended when monitors power back on"
    );
}
