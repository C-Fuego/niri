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
