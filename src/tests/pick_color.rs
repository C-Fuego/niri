use smithay::backend::input::{InputEvent, InputTime, KeyState};
use wayland_client::protocol::wl_pointer;

use super::*;
use crate::tests::test_input_backend::{TestInputBackend, TestKeyboardKeyEvent};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;

fn open_picker(f: &mut Fixture) -> async_channel::Receiver<Option<niri_ipc::PickedColor>> {
    f.add_output(1, (1280, 720));
    f.niri_state().backend.headless().add_renderer().unwrap();
    let (tx, rx) = async_channel::bounded(1);
    f.niri_state().handle_pick_color(tx, false);
    assert!(f.niri().pick_color_ui.is_open());
    rx
}

#[test]
fn pick_color_left_click_finishes_and_pairs_release() {
    let mut f = Fixture::new();
    let rx = open_picker(&mut f);
    let id = f.add_client();
    let pointer = f.client(id).state.virtual_pointer();
    pointer.motion(0, 10., 10.);
    pointer.frame();
    f.roundtrip(id);
    assert!(f.niri().pick_color_ui.is_open());
    pointer.button(0, BTN_LEFT, wl_pointer::ButtonState::Pressed);
    pointer.frame();
    f.roundtrip(id);
    assert!(rx.try_recv().unwrap().is_some());
    assert!(!f.niri().pick_color_ui.is_open());
    assert!(f.niri().seat.get_pointer().unwrap().is_grabbed());
    pointer.button(0, BTN_LEFT, wl_pointer::ButtonState::Released);
    pointer.frame();
    f.roundtrip(id);
    assert!(!f.niri().seat.get_pointer().unwrap().is_grabbed());
}

#[test]
fn pick_color_right_click_cancels() {
    let mut f = Fixture::new();
    let rx = open_picker(&mut f);
    let id = f.add_client();
    let pointer = f.client(id).state.virtual_pointer();
    pointer.button(0, BTN_RIGHT, wl_pointer::ButtonState::Pressed);
    pointer.frame();
    f.roundtrip(id);
    assert!(rx.try_recv().unwrap().is_none());
    assert!(!f.niri().pick_color_ui.is_open());
    pointer.button(0, BTN_RIGHT, wl_pointer::ButtonState::Released);
    pointer.frame();
    f.roundtrip(id);
    assert!(!f.niri().seat.get_pointer().unwrap().is_grabbed());
}

#[test]
fn pick_color_escape_cancels() {
    let mut f = Fixture::new();
    let rx = open_picker(&mut f);
    f.niri_state()
        .process_input_event(InputEvent::<TestInputBackend>::Keyboard {
            event: TestKeyboardKeyEvent {
                time: InputTime::from_millis(1),
                code: 9u8.into(),
                state: KeyState::Pressed,
                count: 1,
            },
        });
    assert!(rx.try_recv().unwrap().is_none());
    assert!(!f.niri().pick_color_ui.is_open());
    assert!(!f.niri().seat.get_pointer().unwrap().is_grabbed());
}
