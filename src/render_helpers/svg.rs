use resvg::tiny_skia::{Pixmap, Transform};
use usvg::{ImageHrefResolver, Options, Tree};

// Raster budgets for SVG cursors.
//
// A cursor is re-rasterized for every integer output scale and for every shake-to-enlarge
// multiplier, so the final pixel size is `nominal * output_scale * multiplier` and can only be
// bounded by looking at the *actual* result. A "30x" multiplier does not imply that the image is
// at most 1024 px: a 24 px cursor on a 2x output is 1440 px at 30x, and an SVG with an unusual
// `width`/`height` can be anything. Everything below is therefore enforced on the final, ceiled
// pixel dimensions, and an over-budget request is rendered at a proportionally smaller scale
// (keeping the aspect ratio and the hotspot position) instead of being rejected.

/// Largest allowed width or height of one rasterized frame, in physical pixels.
pub const MAX_FRAME_EDGE: u32 = 1024;
/// Largest allowed pixel count of one rasterized frame (2 MiB of RGBA).
///
/// This is a bit above 720x720, so a 24 px cursor enlarged 30x on a 1x output is still rendered at
/// its full size, while a 1024x1024 frame (4 MiB) is not allowed.
pub const MAX_FRAME_PIXELS: u64 = 512 * 1024;
/// Largest allowed total RGBA size of all frames of one animated cursor.
pub const MAX_ANIMATION_BYTES: u64 = 32 * 1024 * 1024;
/// Largest allowed number of frames of one animated cursor.
pub const MAX_ANIMATION_FRAMES: usize = 128;

/// The ceiled pixel size of an SVG of `width`x`height` rendered at `scale`.
fn raster_dims(width: f64, height: f64, scale: f64) -> (f64, f64) {
    (
        (width * scale).ceil().max(1.),
        (height * scale).ceil().max(1.),
    )
}

/// Computes the factor (at most 1) to multiply every scale of an animation by to fit the budgets.
///
/// `frames` holds `(svg_width, svg_height, requested_scale)` for each frame. Returns `None` when
/// the request is malformed or the animation has too many frames. The returned factor is applied
/// uniformly so that all frames of an animation keep their relative sizes.
pub fn fit_scale_factor(frames: &[(f64, f64, f64)]) -> Option<f64> {
    if frames.is_empty() || frames.len() > MAX_ANIMATION_FRAMES {
        return None;
    }

    for &(w, h, s) in frames {
        let finite = w.is_finite() && h.is_finite() && s.is_finite();
        if !finite || w <= 0. || h <= 0. || s <= 0. || !(w * s).is_finite() || !(h * s).is_finite()
        {
            return None;
        }
    }

    let edge = f64::from(MAX_FRAME_EDGE);
    let max_pixels = MAX_FRAME_PIXELS as f64;
    let max_bytes = MAX_ANIMATION_BYTES as f64;

    let mut k = 1.;
    // Ceiling makes the size slightly non-linear in `k`, so iterate; this converges in a couple of
    // rounds since every round shrinks by the exact analytic factor.
    for _ in 0..32 {
        let mut factor: f64 = 1.;
        let mut total_bytes = 0.;
        for &(w, h, s) in frames {
            let (pw, ph) = raster_dims(w, h, s * k);
            total_bytes += pw * ph * 4.;
            factor = factor
                .min(edge / pw)
                .min(edge / ph)
                .min((max_pixels / (pw * ph)).sqrt());
        }
        factor = factor.min((max_bytes / total_bytes).sqrt());

        if factor >= 1. {
            return Some(k);
        }

        k *= factor * 0.999;
        if k < 1e-12 {
            return None;
        }
    }

    None
}

/// A parsed SVG cursor image, ready to be rasterized at one or more scales.
pub struct ParsedSvg {
    tree: Tree,
}

impl ParsedSvg {
    pub fn parse(svg_data: &str) -> Option<Self> {
        // Cursor SVGs are self-contained. usvg's default resolver reads external image paths
        // without a byte limit, bypassing the cursor loader's input budget.
        let options = Options {
            image_href_resolver: ImageHrefResolver {
                resolve_string: Box::new(|_, _| None),
                ..Default::default()
            },
            ..Default::default()
        };
        let tree = Tree::from_str(svg_data, &options).ok()?;
        Some(Self { tree })
    }

    /// The intrinsic size of the SVG in SVG units.
    pub fn size(&self) -> (f64, f64) {
        let size = self.tree.size();
        (f64::from(size.width()), f64::from(size.height()))
    }

    /// Rasterizes at `scale`, reduced if needed to fit the per-frame budget.
    ///
    /// The scale is reduced if the result would exceed [`MAX_FRAME_EDGE`] or
    /// [`MAX_FRAME_PIXELS`]; the returned hotspot is always in the coordinates of the returned
    /// image. The caller must not rely on the image being `size * scale` large: compare the
    /// returned dimensions.
    ///
    /// Returns `(width, height, pixels_rgba, xhot, yhot)`.
    pub fn render(&self, scale: f64, hotspot: (f64, f64)) -> Option<(u32, u32, Vec<u8>, u32, u32)> {
        let (width, height) = self.size();
        let scale = scale * fit_scale_factor(&[(width, height, scale)])?;
        self.render_at_scale(scale, hotspot, MAX_ANIMATION_BYTES)
    }

    /// Rasterizes at exactly the planned scale, rejecting excess pixels before allocating them.
    pub fn render_at_scale(
        &self,
        scale: f64,
        hotspot: (f64, f64),
        bytes_left: u64,
    ) -> Option<(u32, u32, Vec<u8>, u32, u32)> {
        if !scale.is_finite() || scale <= 0. {
            return None;
        }

        let (svg_width, svg_height) = self.size();
        let (width, height) = raster_dims(svg_width, svg_height, scale);
        if width > f64::from(MAX_FRAME_EDGE) || height > f64::from(MAX_FRAME_EDGE) {
            return None;
        }
        let (width, height) = (width as u32, height as u32);
        let pixels = u64::from(width) * u64::from(height);
        if pixels > MAX_FRAME_PIXELS || pixels * 4 > bytes_left {
            return None;
        }

        let mut pixmap = Pixmap::new(width, height)?;

        let transform = Transform::from_scale(scale as f32, scale as f32);
        resvg::render(&self.tree, transform, &mut pixmap.as_mut());

        // Take ownership of the pixmap buffer instead of copying it, so that only one raster
        // exists at a time.
        let mut pixels_rgba = pixmap.take();
        // tiny-skia gives premultiplied RGBA, while XCursor/ARGB8888 memory is BGRA
        // on little-endian systems. Match the byte order used by parsed XCursor files.
        for pixel in pixels_rgba.chunks_exact_mut(4) {
            pixel.swap(0, 2);
        }

        // The hotspot must be a pixel inside the image.
        let (xhot, yhot) = hotspot;
        let xhot = (xhot * scale).round().clamp(0., (width - 1) as f64) as u32;
        let yhot = (yhot * scale).round().clamp(0., (height - 1) as f64) as u32;

        debug!("rendered SVG cursor: {width}x{height} (scale {scale}), hotspot ({xhot}, {yhot})");

        Some((width, height, pixels_rgba, xhot, yhot))
    }
}

/// Renders an SVG cursor at the requested scale, within the raster budget.
///
/// See [`ParsedSvg::render`]. Without an explicit `hotspot`, it is read from the SVG comments.
///
/// Returns `(width, height, pixels_rgba, xhot, yhot)`.
pub fn render_cursor(
    svg_data: &str,
    scale: f64,
    hotspot: Option<(f64, f64)>,
) -> Option<(u32, u32, Vec<u8>, u32, u32)> {
    let svg = ParsedSvg::parse(svg_data)?;
    svg.render(scale, hotspot.unwrap_or_else(|| parse_hotspot(svg_data)))
}

/// Renders an SVG cursor so that it fits in a `target_size` square, within the raster budget.
pub fn render_cursor_to_size(
    svg_data: &str,
    target_size: u32,
) -> Option<(u32, u32, Vec<u8>, u32, u32)> {
    let svg = ParsedSvg::parse(svg_data)?;
    let (width, height) = svg.size();
    let scale = f64::from(target_size) / width.max(height);
    svg.render(scale, parse_hotspot(svg_data))
}

fn parse_hotspot(svg_data: &str) -> (f64, f64) {
    for line in svg_data.lines() {
        if let Some(pos) = line.find("Hotspot:") {
            let rest = &line[pos + 8..].trim();
            if let Some((x_str, y_str)) = rest.split_once(',') {
                let x: f64 = x_str.trim().parse().ok().unwrap_or(0.);
                let y: f64 = y_str.trim().parse().ok().unwrap_or(0.);
                return (x, y);
            }
        }
    }
    (1., 1.)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn svg(width: f64, height: f64) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
<rect width="{width}" height="{height}" fill="#f00"/></svg>"##
        )
    }

    #[test]
    fn normal_request_is_untouched() {
        assert_eq!(fit_scale_factor(&[(24., 24., 2.)]), Some(1.));
        let (w, h, pixels, xhot, yhot) = render_cursor(&svg(24., 24.), 2., Some((3., 4.))).unwrap();
        assert_eq!((w, h), (48, 48));
        assert_eq!(pixels.len(), 48 * 48 * 4);
        assert_eq!((xhot, yhot), (6, 8));
    }

    #[test]
    fn max_multiplier_does_not_imply_1024() {
        // 24 px at 1x output, 30x enlargement: 720 px, which fits in the budget as is.
        let (w, h, ..) = render_cursor(&svg(24., 24.), 30., None).unwrap();
        assert_eq!((w, h), (720, 720));

        // 2x output: 1440 px was requested, which must not be honored.
        let (w, h, pixels, ..) = render_cursor(&svg(24., 24.), 60., None).unwrap();
        assert!(w <= MAX_FRAME_EDGE && h <= MAX_FRAME_EDGE);
        assert!(u64::from(w) * u64::from(h) <= MAX_FRAME_PIXELS);
        assert_eq!(pixels.len(), (w * h * 4) as usize);
        // Still close to the budget, i.e. not needlessly blurry.
        assert!(w >= 700, "{w}");

        // A big cursor theme: 128 px at 2x output and 30x.
        let (w, h, ..) = render_cursor(&svg(128., 128.), 60., None).unwrap();
        assert!(u64::from(w) * u64::from(h) <= MAX_FRAME_PIXELS);
        assert!(w.abs_diff(h) <= 1);
    }

    #[test]
    fn hotspot_follows_the_reduced_scale() {
        let (w, _, _, xhot, yhot) =
            render_cursor(&svg(100., 100.), 100., Some((50., 25.))).unwrap();
        assert!(w < 10_000);
        // Still on the same point of the artwork.
        assert!(xhot.abs_diff(w / 2) <= 1, "{xhot} of {w}");
        assert!(yhot.abs_diff(w / 4) <= 1, "{yhot} of {w}");

        // A hotspot on the far edge stays inside of the image.
        let (w, h, _, xhot, yhot) = render_cursor(&svg(10., 10.), 1., Some((10., 10.))).unwrap();
        assert!(xhot < w && yhot < h);
    }

    #[test]
    fn extreme_aspect_ratios_are_bounded() {
        for (sw, sh) in [(1., 4000.), (4000., 1.), (0.01, 500.), (100_000., 10.)] {
            let Some((w, h, pixels, xhot, yhot)) = render_cursor(&svg(sw, sh), 3., None) else {
                continue;
            };
            assert!(w >= 1 && h >= 1);
            assert!(
                w <= MAX_FRAME_EDGE && h <= MAX_FRAME_EDGE,
                "{sw}x{sh} -> {w}x{h}"
            );
            assert_eq!(pixels.len(), (w * h * 4) as usize);
            assert!(xhot < w.max(1) && yhot < h.max(1));
        }
    }

    #[test]
    fn huge_svg_size_is_bounded() {
        let (w, h, ..) = render_cursor(&svg(1_000_000., 1_000_000.), 1., None).unwrap();
        assert!(w <= MAX_FRAME_EDGE && h <= MAX_FRAME_EDGE);
        let (w, h, ..) = render_cursor_to_size(&svg(48., 48.), 100_000).unwrap();
        assert!(u64::from(w) * u64::from(h) <= MAX_FRAME_PIXELS);
    }

    #[test]
    fn malformed_requests_are_rejected() {
        for scale in [0., -1., f64::NAN, f64::INFINITY] {
            assert!(render_cursor(&svg(24., 24.), scale, None).is_none());
        }
        assert!(render_cursor("not svg", 1., None).is_none());
        assert!(fit_scale_factor(&[]).is_none());
        assert!(fit_scale_factor(&[(f64::NAN, 1., 1.)]).is_none());
        assert!(fit_scale_factor(&[(0., 1., 1.)]).is_none());
        assert!(fit_scale_factor(&[(1., 1., f64::MAX)]).is_none());
        let too_many = vec![(1., 1., 1.); MAX_ANIMATION_FRAMES + 1];
        assert!(fit_scale_factor(&too_many).is_none());
    }

    #[test]
    fn exact_scale_render_accounts_for_rounded_output() {
        let svg = ParsedSvg::parse(&svg(10., 10.)).unwrap();
        let scale = 1.01; // Both dimensions round up to 11.
        let bytes = 11 * 11 * 4;
        assert!(svg.render_at_scale(scale, (0., 0.), bytes - 1).is_none());
        let (w, h, pixels, ..) = svg.render_at_scale(scale, (0., 0.), bytes).unwrap();
        assert_eq!((w, h), (11, 11));
        assert_eq!(pixels.len() as u64, bytes);
        assert!(svg
            .render_at_scale(200., (0., 0.), MAX_ANIMATION_BYTES)
            .is_none());
    }

    #[test]
    fn animation_total_is_bounded() {
        // 100 frames of 400x400 is 64 MB at the requested size.
        let frames = vec![(400., 400., 1.); 100];
        let k = fit_scale_factor(&frames).unwrap();
        assert!(k < 1.);
        let total: f64 = frames
            .iter()
            .map(|&(w, h, s)| {
                let (pw, ph) = raster_dims(w, h, s * k);
                pw * ph * 4.
            })
            .sum();
        assert!(total <= MAX_ANIMATION_BYTES as f64, "{total}");
        // But not needlessly small.
        assert!(total > MAX_ANIMATION_BYTES as f64 * 0.9, "{total}");

        // Frames keep their relative sizes.
        let k = fit_scale_factor(&[(100., 100., 30.), (50., 50., 30.)]).unwrap();
        assert!(k < 1.);
    }
}
