//! Overlay chips (close buttons and pick labels) drawn on top of the grid overview.
//!
//! Chips are rendered into a single cairo image and turned into one cached texture element, so
//! adding them needs no per-cell render element plumbing.

use std::cell::RefCell;
use std::collections::HashMap;
use std::hash::{Hash, Hasher};

use pangocairo::cairo::{self, ImageSurface};
use pangocairo::pango::FontDescription;
use smithay::backend::renderer::element::Kind;
use smithay::output::{Output, WeakOutput};
use smithay::reexports::gbm::Format as Fourcc;
use smithay::utils::{Logical, Point, Transform};

use crate::backend::tty_renderer::TtyOffscreen;
use crate::layout::grid_overview::{GridOverlayChip, GridOverlayChipKind};
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::texture::{
    TextureBuffer, TextureRenderElement, UniversalTextureRenderElement,
};
use crate::utils::to_physical_precise_round;

pub struct GridOverlayUi {
    cache: RefCell<HashMap<WeakOutput, Cached>>,
}

struct Cached {
    sig: u64,
    buffer: Option<TextureBuffer<TtyOffscreen>>,
    location: Point<f64, Logical>,
}

impl GridOverlayUi {
    pub fn new() -> Self {
        Self {
            cache: RefCell::new(HashMap::new()),
        }
    }

    pub fn render<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        output: &Output,
        chips: &[GridOverlayChip],
    ) -> Option<UniversalTextureRenderElement> {
        if chips.is_empty() {
            return None;
        }

        let scale = output.current_scale().fractional_scale();
        let sig = signature(chips, scale);

        {
            let mut cache = self.cache.borrow_mut();
            cache.retain(|o, _| o.is_alive());
            if let Some(cached) = cache.get(&output.downgrade()) {
                if cached.sig == sig {
                    if let Some(buffer) = &cached.buffer {
                        let elem = TextureRenderElement::from_texture_buffer(
                            buffer.clone(),
                            cached.location,
                            1.0,
                            None,
                            None,
                            Kind::Unspecified,
                        );
                        return Some(UniversalTextureRenderElement(elem));
                    }
                }
            }
        }

        let (buffer, location) = match render_chips(renderer, chips, scale) {
            Ok(v) => v,
            Err(err) => {
                tracing::warn!("failed to render grid overlay: {err:?}");
                return None;
            }
        };

        {
            let mut cache = self.cache.borrow_mut();
            cache.insert(
                output.downgrade(),
                Cached {
                    sig,
                    buffer: Some(buffer.clone()),
                    location,
                },
            );
        }

        let elem = TextureRenderElement::from_texture_buffer(
            buffer,
            location,
            1.0,
            None,
            None,
            Kind::Unspecified,
        );
        Some(UniversalTextureRenderElement(elem))
    }
}

fn hash_color(h: &mut impl Hasher, col: niri_config::Color) {
    let [r, g, b, a] = col.to_array_unpremul();
    [r.to_bits(), g.to_bits(), b.to_bits(), a.to_bits()].hash(h);
}

fn signature(chips: &[GridOverlayChip], scale: f64) -> u64 {
    let mut h = std::collections::hash_map::DefaultHasher::new();
    scale.to_bits().hash(&mut h);
    chips.len().hash(&mut h);
    let q = |v: f64| (v * 16.).round() as i64;
    for c in chips {
        q(c.rect.loc.x).hash(&mut h);
        q(c.rect.loc.y).hash(&mut h);
        q(c.rect.size.w).hash(&mut h);
        q(c.rect.size.h).hash(&mut h);
        match &c.kind {
            GridOverlayChipKind::CloseButton {
                hovered,
                color,
                hover_color,
                glyph_color,
            } => {
                0u8.hash(&mut h);
                hovered.hash(&mut h);
                hash_color(&mut h, *color);
                hash_color(&mut h, *hover_color);
                hash_color(&mut h, *glyph_color);
            }
            GridOverlayChipKind::PickLabel {
                text,
                bg,
                fg,
                font_size,
            } => {
                1u8.hash(&mut h);
                text.hash(&mut h);
                hash_color(&mut h, *bg);
                hash_color(&mut h, *fg);
                font_size.to_bits().hash(&mut h);
            }
            GridOverlayChipKind::WorkspaceCard {
                bg,
                active,
                hovered,
                empty,
                drop_target,
                drop_aspect,
                drop_dim,
            } => {
                3u8.hash(&mut h);
                drop_dim.to_bits().hash(&mut h);
                hash_color(&mut h, *bg);
                active.hash(&mut h);
                hovered.hash(&mut h);
                empty.hash(&mut h);
                drop_target.hash(&mut h);
                drop_aspect.map(f64::to_bits).hash(&mut h);
            }
            GridOverlayChipKind::SearchBar {
                text,
                count,
                placeholder,
            } => {
                4u8.hash(&mut h);
                text.hash(&mut h);
                count.hash(&mut h);
                placeholder.hash(&mut h);
            }
            GridOverlayChipKind::FocusOutline { color, thickness } => {
                5u8.hash(&mut h);
                hash_color(&mut h, *color);
                thickness.to_bits().hash(&mut h);
            }
            GridOverlayChipKind::FocusTitle {
                text,
                color,
                font_size,
            } => {
                6u8.hash(&mut h);
                text.hash(&mut h);
                hash_color(&mut h, *color);
                font_size.to_bits().hash(&mut h);
            }
        }
    }
    h.finish()
}

fn rounded_rect(cr: &cairo::Context, x: f64, y: f64, w: f64, h: f64, r: f64) {
    let r = r.min(w / 2.).min(h / 2.).max(0.);
    cr.new_sub_path();
    cr.arc(x + w - r, y + r, r, -std::f64::consts::FRAC_PI_2, 0.);
    cr.arc(x + w - r, y + h - r, r, 0., std::f64::consts::FRAC_PI_2);
    cr.arc(x + r, y + h - r, r, std::f64::consts::FRAC_PI_2, std::f64::consts::PI);
    cr.arc(x + r, y + r, r, std::f64::consts::PI, 3. * std::f64::consts::FRAC_PI_2);
    cr.close_path();
}

fn render_chips<R: NiriRenderer>(
    renderer: &mut R,
    chips: &[GridOverlayChip],
    scale: f64,
) -> anyhow::Result<(TextureBuffer<TtyOffscreen>, Point<f64, Logical>)> {
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for c in chips {
        min_x = min_x.min(c.rect.loc.x);
        min_y = min_y.min(c.rect.loc.y);
        max_x = max_x.max(c.rect.loc.x + c.rect.size.w);
        max_y = max_y.max(c.rect.loc.y + c.rect.size.h);
    }
    // 1px margin for antialiasing.
    min_x -= 1.;
    min_y -= 1.;
    max_x += 1.;
    max_y += 1.;

    let px0 = (min_x * scale).floor() as i32;
    let py0 = (min_y * scale).floor() as i32;
    let px1 = (max_x * scale).ceil() as i32;
    let py1 = (max_y * scale).ceil() as i32;
    let width = (px1 - px0).max(1);
    let height = (py1 - py0).max(1);

    let surface = ImageSurface::create(cairo::Format::ARgb32, width, height)?;
    let cr = cairo::Context::new(&surface)?;
    cr.set_antialias(cairo::Antialias::Best);

    for c in chips {
        match &c.kind {
            GridOverlayChipKind::CloseButton {
                hovered,
                color,
                hover_color,
                glyph_color,
            } => {
                let cx = (c.rect.loc.x + c.rect.size.w / 2.) * scale - f64::from(px0);
                let cy = (c.rect.loc.y + c.rect.size.h / 2.) * scale - f64::from(py0);
                let r = c.rect.size.w * scale / 2.;

                let fill = if *hovered { *hover_color } else { *color };
                let [fr, fg, fb, fa] = fill.to_array_unpremul();
                cr.set_source_rgba(fr as f64, fg as f64, fb as f64, fa as f64);
                cr.new_sub_path();
                cr.arc(cx, cy, r, 0., 2. * std::f64::consts::PI);
                cr.fill()?;

                let [gr, gg, gb, ga] = glyph_color.to_array_unpremul();
                cr.set_source_rgba(gr as f64, gg as f64, gb as f64, ga as f64);
                cr.set_line_width((c.rect.size.w * scale * 0.085).max(1.));
                cr.set_line_cap(cairo::LineCap::Round);
                let d = r * 0.32;
                cr.move_to(cx - d, cy - d);
                cr.line_to(cx + d, cy + d);
                cr.stroke()?;
                cr.move_to(cx + d, cy - d);
                cr.line_to(cx - d, cy + d);
                cr.stroke()?;
            }
            GridOverlayChipKind::PickLabel {
                text,
                bg,
                fg,
                font_size,
            } => {
                let x = c.rect.loc.x * scale - f64::from(px0);
                let y = c.rect.loc.y * scale - f64::from(py0);
                let w = c.rect.size.w * scale;
                let h = c.rect.size.h * scale;

                rounded_rect(&cr, x, y, w, h, h * 0.28);
                let [br, bgc, bb, ba] = bg.to_array_unpremul();
                cr.set_source_rgba(br as f64, bgc as f64, bb as f64, ba as f64);
                cr.fill()?;

                let mut font = FontDescription::from_string(&format!("sans {font_size}px"));
                font.set_absolute_size(to_physical_precise_round::<f64>(scale, font.size()));
                let layout = pangocairo::functions::create_layout(&cr);
                layout.context().set_round_glyph_positions(false);
                layout.set_font_description(Some(&font));
                layout.set_text(text);
                let (tw, th) = layout.pixel_size();

                let [fr, fgc, fb, fa] = fg.to_array_unpremul();
                cr.set_source_rgba(fr as f64, fgc as f64, fb as f64, fa as f64);
                cr.move_to(x + (w - f64::from(tw)) / 2., y + (h - f64::from(th)) / 2.);
                pangocairo::functions::show_layout(&cr, &layout);
            }
            GridOverlayChipKind::WorkspaceCard {
                bg,
                active,
                hovered,
                empty,
                drop_target,
                drop_aspect,
                drop_dim,
            } => {
                let x = c.rect.loc.x * scale - f64::from(px0);
                let y = c.rect.loc.y * scale - f64::from(py0);
                let w = c.rect.size.w * scale;
                let h = c.rect.size.h * scale;

                // Square cards like hymission: no border, just a state tint over the thumbnail.
                let [br, bgc, bb, ba] = bg.to_array_unpremul();
                cr.set_source_rgba(br as f64, bgc as f64, bb as f64, ba as f64);
                cr.rectangle(x, y, w, h);
                cr.fill()?;

                // Dragging a preview over this card: dim it like hymission's drag dim and
                // outline it so the drop target is obvious.
                if *drop_target {
                    cr.set_source_rgba(0., 0., 0., 0.28 * drop_dim.clamp(0., 1.));
                    cr.rectangle(x, y, w, h);
                    cr.fill()?;
                    cr.set_source_rgba(1., 1., 1., 0.85);
                    cr.set_line_width((2. * scale).max(1.));
                    cr.rectangle(
                        x + scale,
                        y + scale,
                        (w - 2. * scale).max(0.),
                        (h - 2. * scale).max(0.),
                    );
                    cr.stroke()?;

                    // Drop preview: the dragged window's shape at the card's 80% width.
                    if let Some(aspect) = drop_aspect {
                        let aspect = aspect.clamp(0.1, 10.);
                        let mut iw = w * 0.8;
                        let mut ih = iw / aspect;
                        if ih > h * 0.8 {
                            ih = h * 0.8;
                            iw = ih * aspect;
                        }
                        let ix = x + (w - iw) / 2.;
                        let iy = y + (h - ih) / 2.;
                        cr.set_source_rgba(1., 1., 1., 0.22);
                        cr.rectangle(ix, iy, iw, ih);
                        cr.fill()?;
                        cr.set_source_rgba(1., 1., 1., 0.75);
                        cr.set_line_width(scale.max(1.));
                        cr.rectangle(ix, iy, iw, ih);
                        cr.stroke()?;
                    }
                }
            }
            GridOverlayChipKind::SearchBar {
                text,
                count,
                placeholder,
            } => {
                let x = c.rect.loc.x * scale - f64::from(px0);
                let y = c.rect.loc.y * scale - f64::from(py0);
                let w = c.rect.size.w * scale;
                let h = c.rect.size.h * scale;
                let radius = (h * 0.24).min(14. * scale);

                rounded_rect(&cr, x, y, w, h, radius);
                cr.set_source_rgba(0.07, 0.08, 0.10, 0.92);
                cr.fill_preserve()?;
                cr.set_source_rgba(1., 1., 1., 0.14);
                cr.set_line_width((1.0 * scale).max(1.0));
                cr.stroke()?;

                let font_size = (h * 0.36).clamp(11. * scale, 20. * scale);
                let mut font = FontDescription::from_string(&format!("sans {font_size:.1}px"));
                font.set_absolute_size(font_size * 1024.);

                let pad = 14. * scale;
                let layout = pangocairo::functions::create_layout(&cr);
                layout.context().set_round_glyph_positions(false);
                layout.set_font_description(Some(&font));
                let shown = if *placeholder {
                    "Search windows"
                } else {
                    text.as_str()
                };
                layout.set_text(shown);
                let (_tw, th) = layout.pixel_size();
                if *placeholder {
                    cr.set_source_rgba(0.75, 0.78, 0.82, 0.55);
                } else {
                    cr.set_source_rgba(0.95, 0.96, 0.98, 0.95);
                }
                cr.move_to(x + pad, y + (h - f64::from(th)) / 2.);
                pangocairo::functions::show_layout(&cr, &layout);

                let count_layout = pangocairo::functions::create_layout(&cr);
                count_layout.context().set_round_glyph_positions(false);
                count_layout.set_font_description(Some(&font));
                count_layout.set_text(count);
                let (cw, ch) = count_layout.pixel_size();
                cr.set_source_rgba(0.75, 0.78, 0.82, 0.55);
                cr.move_to(x + w - pad - f64::from(cw), y + (h - f64::from(ch)) / 2.);
                pangocairo::functions::show_layout(&cr, &count_layout);
            }
            GridOverlayChipKind::FocusOutline { color, thickness } => {
                let t = (*thickness * scale).max(1.);
                let x = c.rect.loc.x * scale - f64::from(px0);
                let y = c.rect.loc.y * scale - f64::from(py0);
                let w = c.rect.size.w * scale;
                let h = c.rect.size.h * scale;
                // The chip rect is the preview expanded by the border thickness; stroke inside it
                // so the outline sits just outside the preview, like hymission's renderBorder.
                let radius = (8. * scale).min((w - t) / 2.).min((h - t) / 2.).max(0.);
                rounded_rect(
                    &cr,
                    x + t / 2.,
                    y + t / 2.,
                    (w - t).max(0.),
                    (h - t).max(0.),
                    radius,
                );
                let [r, g, b, a] = color.to_array_unpremul();
                cr.set_source_rgba(r as f64, g as f64, b as f64, a as f64);
                cr.set_line_width(t);
                cr.stroke()?;
            }
            GridOverlayChipKind::FocusTitle {
                text,
                color,
                font_size,
            } => {
                let x = c.rect.loc.x * scale - f64::from(px0);
                let y = c.rect.loc.y * scale - f64::from(py0);
                let w = c.rect.size.w * scale;
                let h = c.rect.size.h * scale;
                let mut font = FontDescription::from_string(&format!("sans {font_size}px"));
                font.set_absolute_size(to_physical_precise_round::<f64>(scale, font.size()));
                let layout = pangocairo::functions::create_layout(&cr);
                layout.context().set_round_glyph_positions(false);
                layout.set_font_description(Some(&font));
                layout.set_width((w * f64::from(pangocairo::pango::SCALE)) as i32);
                layout.set_ellipsize(pangocairo::pango::EllipsizeMode::End);
                layout.set_alignment(pangocairo::pango::Alignment::Center);
                layout.set_text(text);
                let (_tw, th) = layout.pixel_size();
                let [r, g, b, a] = color.to_array_unpremul();
                cr.set_source_rgba(r as f64, g as f64, b as f64, a as f64);
                cr.move_to(x, y + (h - f64::from(th)) / 2.);
                pangocairo::functions::show_layout(&cr, &layout);
            }
        }
    }

    drop(cr);
    let data = surface.take_data()?;
    let buffer = TextureBuffer::from_memory(
        renderer,
        &data,
        Fourcc::Argb8888,
        (width, height),
        false,
        scale,
        Transform::Normal,
        Vec::new(),
    )?;
    let buffer = buffer.map_texture(R::wrap_texture);
    let location = Point::from((f64::from(px0) / scale, f64::from(py0) / scale));
    Ok((buffer, location))
}
