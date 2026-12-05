use std::cell::Cell;
use std::f64::consts::{FRAC_PI_2, PI, TAU};

use niri_ipc::PickedColor;
use pango::FontDescription;
use pangocairo::cairo::{self, ImageSurface};
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::Kind;
use smithay::output::Output;
use smithay::utils::{Logical, Physical, Point, Size, Transform};

use crate::backend::tty_renderer::TtyOffscreen;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::texture::{
    TextureBuffer, TextureRenderElement, UniversalTextureRenderElement,
};
use crate::utils::to_physical_precise_round;

const MAGNIFIER_DIAMETER: i32 = 230;
const DEFAULT_ZOOM: f64 = 10.;
const MIN_ZOOM: f64 = 2.;
const MAX_ZOOM: f64 = 60.;
const ZOOM_STEP: f64 = 1.2;
const RING_WIDTH: f64 = 6.;
const LABEL_PADDING_X: i32 = 6;
const LABEL_PADDING_Y: i32 = 2;
const LABEL_RADIUS: i32 = 6;
const FONT: &str = "monospace bold 13px";

#[allow(clippy::large_enum_variant)]
pub enum PickColorUi {
    Closed,
    Open {
        region: Option<Region>,
        magnifier: Option<Magnifier>,
        zoom: f64,
        rendered: Cell<bool>,
    },
}

pub struct Region {
    pub output: Output,
    pub scale: f64,
    pub pos: Point<f64, Logical>,
    pub output_size: Size<i32, Physical>,
    pub origin: Point<i32, Physical>,
    pub side: i32,
    pub pixels: Vec<u8>,
}

pub struct Magnifier {
    output: Output,
    location: Point<f64, Logical>,
    zoom: f64,
    buffer: TextureBuffer<TtyOffscreen>,
}

impl PickColorUi {
    pub fn new() -> Self {
        Self::Closed
    }
    pub fn is_open(&self) -> bool {
        matches!(self, Self::Open { .. })
    }
    pub fn open(&mut self) {
        *self = Self::Open {
            region: None,
            magnifier: None,
            zoom: DEFAULT_ZOOM,
            rendered: Cell::new(false),
        };
    }
    pub fn close(&mut self) -> bool {
        if !self.is_open() {
            return false;
        }
        *self = Self::Closed;
        true
    }
    pub fn color_at(&self, output: &Output, pos: Point<f64, Logical>) -> Option<PickedColor> {
        let Self::Open {
            region: Some(region),
            ..
        } = self
        else {
            return None;
        };
        if region.output != *output {
            return None;
        }
        let pos = region.pixel_pos(pos);
        let [r, g, b] = region.pixel_checked(pos.x, pos.y)?;
        Some(PickedColor {
            rgb: [r, g, b].map(|v| f64::from(v) / 255.),
        })
    }
    pub fn zoom(&mut self, steps: f64) {
        if let Self::Open { zoom, .. } = self {
            *zoom = (*zoom * ZOOM_STEP.powf(steps)).clamp(MIN_ZOOM, MAX_ZOOM);
        }
    }
    pub fn capture_half(&self, scale: f64) -> i32 {
        let zoom = match self {
            Self::Open { zoom, .. } => *zoom,
            Self::Closed => DEFAULT_ZOOM,
        };
        magnifier_half(scale, zoom)
    }
    pub fn request_capture(&self) {
        if let Self::Open { rendered, .. } = self {
            rendered.set(true);
        }
    }
    pub fn take_rendered(&self) -> bool {
        match self {
            Self::Open { rendered, .. } => rendered.replace(false),
            Self::Closed => false,
        }
    }
    pub fn clear(&mut self) -> bool {
        let Self::Open {
            region, magnifier, ..
        } = self
        else {
            return false;
        };
        *region = None;
        magnifier.take().is_some()
    }
    pub fn set_region<R: NiriRenderer>(&mut self, renderer: &mut R, new: Region) -> bool {
        let Self::Open {
            region,
            magnifier,
            zoom,
            ..
        } = self
        else {
            return false;
        };
        let unchanged = region.as_ref().is_some_and(|old| {
            old.output == new.output
                && old.pos == new.pos
                && old.origin == new.origin
                && old.side == new.side
                && old.pixels == new.pixels
        }) && magnifier.as_ref().is_some_and(|m| m.zoom == *zoom);
        if unchanged {
            return false;
        }
        match render_magnifier(renderer, &new, *zoom) {
            Ok((buffer, center)) => {
                let location = new.pos - center.to_f64().to_logical(new.scale);
                *magnifier = Some(Magnifier {
                    output: new.output.clone(),
                    location,
                    zoom: *zoom,
                    buffer,
                });
            }
            Err(err) => {
                warn!("error rendering color picker magnifier: {err:?}");
                *magnifier = None;
            }
        }
        *region = Some(new);
        true
    }
    pub fn render_output(
        &self,
        output: &Output,
        push: &mut dyn FnMut(UniversalTextureRenderElement),
    ) {
        let Self::Open {
            magnifier,
            rendered,
            ..
        } = self
        else {
            return;
        };
        rendered.set(true);
        if let Some(magnifier) = magnifier {
            if magnifier.output == *output {
                push(UniversalTextureRenderElement(
                    TextureRenderElement::from_texture_buffer(
                        magnifier.buffer.clone(),
                        magnifier.location,
                        1.,
                        None,
                        None,
                        Kind::Unspecified,
                    ),
                ));
            }
        }
    }
}
impl Default for PickColorUi {
    fn default() -> Self {
        Self::new()
    }
}

impl Region {
    fn pixel_pos(&self, pos: Point<f64, Logical>) -> Point<i32, Physical> {
        clamp_to_output(pos.to_physical_precise_floor(self.scale), self.output_size)
    }
    fn pixel_checked(&self, x: i32, y: i32) -> Option<[u8; 3]> {
        if x < 0 || y < 0 || x >= self.output_size.w || y >= self.output_size.h {
            return None;
        }
        let (x, y) = (x - self.origin.x, y - self.origin.y);
        if x < 0 || y < 0 || x >= self.side || y >= self.side {
            return None;
        }
        let idx = (y as usize * self.side as usize + x as usize) * 4;
        let px = self.pixels.get(idx..idx + 3)?;
        Some([px[0], px[1], px[2]])
    }
}
pub fn clamp_to_output(
    pos: Point<i32, Physical>,
    output_size: Size<i32, Physical>,
) -> Point<i32, Physical> {
    Point::from((
        pos.x.clamp(0, output_size.w - 1),
        pos.y.clamp(0, output_size.h - 1),
    ))
}
fn magnifier_half(scale: f64, zoom: f64) -> i32 {
    let diameter: i32 = to_physical_precise_round(scale, MAGNIFIER_DIAMETER);
    (f64::from(diameter) / 2. / zoom).ceil() as i32 + 1
}

fn render_magnifier<R: NiriRenderer>(
    renderer: &mut R,
    data: &Region,
    zoom: f64,
) -> anyhow::Result<(TextureBuffer<TtyOffscreen>, Point<i32, Physical>)> {
    let scale = data.scale;
    let center = data.pixel_pos(data.pos);
    let [r, g, b] = data.pixel_checked(center.x, center.y).unwrap_or_default();
    let (rf, gf, bf) = (
        f64::from(r) / 255.,
        f64::from(g) / 255.,
        f64::from(b) / 255.,
    );
    let hex = format!("#{r:02X}{g:02X}{b:02X}");
    let cell = zoom;
    let diameter: i32 = to_physical_precise_round(scale, MAGNIFIER_DIAMETER);
    let ring: f64 = to_physical_precise_round(scale, RING_WIDTH);
    let edge: f64 = to_physical_precise_round(scale, 1.);
    let padding_x: i32 = to_physical_precise_round(scale, LABEL_PADDING_X);
    let padding_y: i32 = to_physical_precise_round(scale, LABEL_PADDING_Y);
    let label_radius: f64 = to_physical_precise_round(scale, LABEL_RADIUS);
    let mut font = FontDescription::from_string(FONT);
    font.set_absolute_size(to_physical_precise_round(scale, font.size()));
    let margin = ring.ceil() as i32 + 1;
    let size = diameter + margin * 2;
    let surface = ImageSurface::create(cairo::Format::ARgb32, size, size)?;
    let cr = cairo::Context::new(&surface)?;
    let c = f64::from(size) / 2.;
    let radius = f64::from(diameter) / 2.;
    let half = magnifier_half(scale, zoom);
    let count = half * 2 + 1;
    let mut region = ImageSurface::create(cairo::Format::Rgb24, count, count)?;
    {
        let stride = region.stride() as usize;
        let mut buf = region.data()?;
        for y in 0..count {
            for x in 0..count {
                let [pr, pg, pb] = data
                    .pixel_checked(center.x - half + x, center.y - half + y)
                    .unwrap_or([26, 26, 26]);
                let i = y as usize * stride + x as usize * 4;
                buf[i..i + 4].copy_from_slice(&u32::from_be_bytes([0, pr, pg, pb]).to_ne_bytes());
            }
        }
    }
    let origin = c - cell / 2. - f64::from(half) * cell;
    cr.save()?;
    cr.arc(c, c, radius, 0., TAU);
    cr.clip();
    let pattern = cairo::SurfacePattern::create(&region);
    pattern.set_filter(cairo::Filter::Nearest);
    let mut matrix = cairo::Matrix::identity();
    matrix.scale(1. / cell, 1. / cell);
    matrix.translate(-origin, -origin);
    pattern.set_matrix(matrix);
    cr.set_source(&pattern)?;
    cr.paint()?;
    let luma = 0.299 * f64::from(r) + 0.587 * f64::from(g) + 0.114 * f64::from(b);
    let outline = if luma > 140. { 0. } else { 1. };
    if cell >= 4. {
        cr.set_source_rgb(outline, outline, outline);
        cr.set_line_width(edge);
        cr.rectangle(
            c - cell / 2. - edge / 2.,
            c - cell / 2. - edge / 2.,
            cell + edge,
            cell + edge,
        );
        cr.stroke()?;
    }
    let layout = pangocairo::functions::create_layout(&cr);
    layout.set_font_description(Some(&font));
    layout.set_text(&hex);
    let (text_w, text_h) = layout.pixel_size();
    let label_w = f64::from(text_w + padding_x * 2);
    let label_h = f64::from(text_h + padding_y * 2);
    let lx = c - label_w / 2.;
    let ly = c + radius * 0.6 - label_h / 2.;
    rounded_rect(&cr, lx, ly, label_w, label_h, label_radius);
    cr.set_source_rgba(0., 0., 0., 0.65);
    cr.fill()?;
    cr.move_to(lx + f64::from(padding_x), ly + f64::from(padding_y));
    cr.set_source_rgb(1., 1., 1.);
    pangocairo::functions::show_layout(&cr, &layout);
    cr.restore()?;
    cr.new_path();
    cr.set_line_width(ring + 1.);
    cr.arc(c, c, radius + (ring - 1.) / 2., 0., TAU);
    cr.set_source_rgb(rf, gf, bf);
    cr.stroke()?;
    drop(cr);
    let data = surface.take_data().unwrap();
    let buffer = TextureBuffer::from_memory(
        renderer,
        &data,
        Fourcc::Argb8888,
        (size, size),
        false,
        scale,
        Transform::Normal,
        Vec::new(),
    )?;
    let buffer = buffer.map_texture(R::wrap_texture);
    let center = c.round() as i32;
    Ok((buffer, Point::from((center, center))))
}
fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.).min(h / 2.);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -FRAC_PI_2, 0.);
    cr.arc(x + w - r, y + h - r, r, 0., FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, FRAC_PI_2, PI);
    cr.arc(x + r, y + r, r, PI, PI + FRAC_PI_2);
    cr.close_path();
}

#[cfg(test)]
mod tests {
    use super::*;

    fn region() -> Region {
        let mut pixels = Vec::new();
        for y in 0..3u8 {
            for x in 0..3u8 {
                pixels.extend_from_slice(&[x, y, 99, 255]);
            }
        }
        Region {
            output: Output::new(
                "test".into(),
                smithay::output::PhysicalProperties {
                    size: Size::from((3, 3)),
                    subpixel: smithay::output::Subpixel::Unknown,
                    make: String::new(),
                    model: String::new(),
                    serial_number: String::new(),
                },
            ),
            scale: 1.,
            pos: Point::from((1., 1.)),
            output_size: Size::from((3, 3)),
            origin: Point::from((0, 0)),
            side: 3,
            pixels,
        }
    }

    #[test]
    fn region_reads_correct_pixel_and_clamps_output_edges() {
        let region = region();
        assert_eq!(region.pixel_checked(2, 1), Some([2, 1, 99]));
        assert_eq!(
            region.pixel_pos(Point::from((-5., 2.))),
            Point::from((0, 2))
        );
        assert_eq!(region.pixel_pos(Point::from((5., 2.))), Point::from((2, 2)));
    }

    #[test]
    fn region_rejects_pixels_outside_captured_area() {
        let mut region = region();
        region.origin = Point::from((1, 1));
        region.side = 1;
        region.pixels = vec![7, 8, 9, 255];
        assert_eq!(region.pixel_checked(1, 1), Some([7, 8, 9]));
        assert_eq!(region.pixel_checked(0, 0), None);
        assert_eq!(region.pixel_checked(3, 3), None);
    }

    #[test]
    fn zoom_is_clamped_to_supported_range() {
        let mut ui = PickColorUi::new();
        ui.open();
        ui.zoom(100.);
        assert_eq!(ui.capture_half(1.), magnifier_half(1., MAX_ZOOM));
        ui.zoom(-100.);
        assert_eq!(ui.capture_half(1.), magnifier_half(1., MIN_ZOOM));
    }
}
