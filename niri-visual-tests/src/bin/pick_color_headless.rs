//! Headless rendering regression for the live pick-color magnifier.
use std::fs::File;
use std::io::BufWriter;
use std::time::Duration;

use anyhow::Context;
use niri::animation::Clock;
use niri::layout::{ActivateWindow, AddWindowTarget, LayoutElement as _, Options, SizingMode};
use niri::render_helpers::blend::FrameBlendState;
use niri::render_helpers::{
    copy_framebuffer, create_texture, resources, shaders, RenderCtx, RenderTarget,
};
use niri_config::{OutputName, PresetSize};
use niri_visual_tests::test_window::TestWindow;
use smithay::backend::egl::ffi::make_sure_egl_is_loaded;
use smithay::backend::egl::native::EGLSurfacelessDisplay;
use smithay::backend::egl::{EGLContext, EGLDisplay};
use smithay::backend::renderer::element::RenderElement;
use smithay::backend::renderer::gles::GlesRenderer;
use smithay::backend::renderer::{Bind, Color32F, ExportMem, Frame, Renderer};
use smithay::output::{Mode, Output, PhysicalProperties, Subpixel};
use smithay::reexports::gbm::Format as Fourcc;
use smithay::utils::user_data::UserDataMap;
use smithay::utils::{Logical, Physical, Rectangle, Scale, Size, Transform};

fn save_png(path: &str, size: Size<i32, Physical>, bytes: &[u8]) -> anyhow::Result<()> {
    let mut rgba = Vec::with_capacity(bytes.len());
    for px in bytes.chunks_exact(4) {
        rgba.extend_from_slice(&[px[2], px[1], px[0], 255]);
    }
    let mut encoder = png::Encoder::new(
        BufWriter::new(File::create(path)?),
        size.w as u32,
        size.h as u32,
    );
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    encoder.write_header()?.write_image_data(&rgba)?;
    Ok(())
}

fn main() -> anyhow::Result<()> {
    make_sure_egl_is_loaded().context("loading EGL")?;
    let display =
        unsafe { EGLDisplay::new(EGLSurfacelessDisplay) }.context("creating EGL display")?;
    let context = EGLContext::new(&display).context("creating EGL context")?;
    unsafe { context.make_current() }.context("making EGL context current")?;
    let mut renderer = unsafe { GlesRenderer::new(context) }.context("creating renderer")?;
    FrameBlendState::init(&mut renderer);
    resources::init(&mut renderer);
    shaders::init(&mut renderer);

    let logical: Size<i32, Logical> = Size::from((1280, 720));
    let physical = logical.to_physical(1);
    let output = Output::new(
        String::from("headless"),
        PhysicalProperties {
            size: Size::from((physical.w, physical.h)),
            subpixel: Subpixel::Unknown,
            make: String::new(),
            model: String::new(),
            serial_number: String::new(),
        },
    );
    output.change_current_state(
        Some(Mode {
            size: physical,
            refresh: 60000,
        }),
        None,
        None,
        None,
    );
    output.user_data().insert_if_missing(|| OutputName {
        connector: String::new(),
        make: None,
        model: None,
        serial: None,
    });

    let mut clock = Clock::with_time(Duration::ZERO);
    let options = Options {
        ..Default::default()
    };
    let mut layout = niri::layout::Layout::<TestWindow>::with_options(clock.clone(), options);
    layout.add_output(output.clone(), None);
    let mut window = TestWindow::freeform(0);
    window.set_color([0.88, 0.11, 0.14, 1.]);
    window.request_size(Size::from((640, 480)), SizingMode::Normal, false, None);
    window.communicate();
    layout.add_window(
        window.clone(),
        AddWindowTarget::Auto,
        Some(PresetSize::Proportion(0.6)),
        None,
        false,
        false,
        ActivateWindow::default(),
    );

    let out_dir = std::env::args()
        .nth(1)
        .unwrap_or_else(|| String::from("/tmp/pick-color-visual"));
    std::fs::create_dir_all(&out_dir)?;
    for (name, t) in [("01_before", 100), ("02_pointer", 200), ("03_zoom", 300)] {
        clock.set_unadjusted(Duration::from_millis(t));
        layout.advance_animations();
        layout.update_render_elements(Some(&output));
        let ctx = RenderCtx {
            renderer: &mut renderer,
            target: RenderTarget::Output,
            xray: None,
        };
        let mut elements = Vec::new();
        layout
            .monitor_for_output(&output)
            .unwrap()
            .render_workspaces(ctx, true, &mut |e| {
                elements.push(Box::new(e) as Box<dyn RenderElement<GlesRenderer>>)
            });
        let size = physical;
        let mut texture = create_texture(&mut renderer, size, Fourcc::Xrgb8888)?;
        let mut target = renderer.bind(&mut texture)?;
        let mut frame = renderer.render(&mut target, size, Transform::Normal)?;
        let rect: Rectangle<i32, Physical> = Rectangle::from_size(size);
        frame.clear(Color32F::from([0.12, 0.12, 0.12, 1.]), &[rect])?;
        for element in elements.iter().rev() {
            let src = element.src();
            let dst = element.geometry(Scale::from(1.));
            if let Some(mut damage) = rect.intersection(dst) {
                damage.loc -= dst.loc;
                let cache = UserDataMap::new();
                if element.is_framebuffer_effect() {
                    element.capture_framebuffer(&mut frame, src, dst, &cache)?;
                }
                element.draw(&mut frame, src, dst, &[damage], &[], Some(&cache))?;
            }
        }
        let _ = frame.finish()?;
        let mapping = copy_framebuffer(&mut renderer, &target, Fourcc::Xrgb8888)?;
        let bytes = renderer.map_texture(&mapping)?;
        save_png(&format!("{out_dir}/{name}.png"), size, &bytes)?;
    }
    eprintln!("wrote pick-color source frames to {out_dir}");
    Ok(())
}
