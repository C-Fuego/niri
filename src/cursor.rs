use std::cell::RefCell;
use std::collections::HashMap;
use std::io::Read;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Component, Path};
use std::rc::Rc;
use std::{env, fs};

use anyhow::{anyhow, Context};
use serde::Deserialize;
use smithay::backend::allocator::Fourcc;
use smithay::backend::renderer::element::memory::MemoryRenderBuffer;
use smithay::input::pointer::{CursorIcon, CursorImageStatus, CursorImageSurfaceData};
use smithay::reexports::wayland_server::protocol::wl_surface::WlSurface;
use smithay::utils::{IsAlive, Logical, Physical, Point, Transform};
use smithay::wayland::compositor::with_states;
use xcursor::parser::{parse_xcursor, Image};
use xcursor::CursorTheme;

use crate::render_helpers::svg::{self, ParsedSvg};

/// Some default looking `left_ptr` icon.
static FALLBACK_CURSOR_DATA: &[u8] = include_bytes!("../resources/cursor.rgba");

/// Budget for the rasterized pixels kept in [`CursorManager`]'s named cursor cache.
///
/// Every (icon, scale) pair is cached, and shake-to-enlarge requests many scales, so this is what
/// bounds the retention caused by multipliers. It is large enough for one maximum-size animation
/// ([`svg::MAX_ANIMATION_BYTES`], 32 MiB) next to the regular entries, which are a few hundred
/// KiB in total. The entry that was just requested is never evicted, and `Rc`s handed out earlier
/// stay valid, so the budget is soft by at most one entry.
const NAMED_CURSOR_CACHE_BUDGET: usize = 64 * 1024 * 1024;

/// Budget for the GPU upload copies kept in [`CursorTextureCache`].
///
/// `MemoryRenderBuffer` owns a copy of the pixels, so this is memory on top of the named cursor
/// cache. Frames are uploaded lazily, and a single frame (at most 2 MiB for SVG cursors) is never
/// refused, only evicted later.
const TEXTURE_CACHE_BUDGET: usize = 32 * 1024 * 1024;

/// Size of the biggest SVG file that will be read for a cursor frame.
const MAX_SVG_FILE_BYTES: u64 = 4 * 1024 * 1024;
/// Total SVG input per scalable cursor load, across both passes (including repeated filenames).
const MAX_SCALABLE_SVG_INPUT_BYTES: u64 = 32 * 1024 * 1024;
/// Size of the biggest `metadata.json` that will be read.
const MAX_METADATA_FILE_BYTES: u64 = 1024 * 1024;

fn read_bounded_text(path: &Path, limit: u64) -> Option<String> {
    // Opening nonblocking avoids hanging on a FIFO before we can check the opened file's type.
    let file = fs::OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    read_text_with_limit(file, limit)
}

fn read_text_with_limit(reader: impl Read, limit: u64) -> Option<String> {
    // Metadata is only an early rejection: the file may grow during the read. Allow one probe
    // byte to distinguish exact-limit input from a truncated prefix, then reject the latter.
    let mut bytes = Vec::new();
    reader.take(limit + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > limit {
        return None;
    }
    String::from_utf8(bytes).ok()
}

type CacheKey = (CursorIcon, i32);

/// Picks and removes entries until `total` fits in `budget`, never removing `keep`.
///
/// `info` returns `(bytes, last_used)` of an entry. Entries with the highest scale go first (these
/// are the most expensive ones, and are only requested transiently while enlarging), then the
/// least recently used. This keeps the regular scales hot, so that they never need to be
/// re-rasterized (a frame-time hitch) just because a shake enlarged the cursor.
fn evict_to_budget<V>(
    map: &mut HashMap<CacheKey, V>,
    total: &mut usize,
    budget: usize,
    keep: CacheKey,
    info: impl Fn(&V) -> (usize, u64),
) {
    while *total > budget {
        let victim = map
            .iter()
            .filter(|(key, value)| **key != keep && info(value).0 > 0)
            .max_by_key(|(key, value)| (key.1, u64::MAX - info(value).1))
            .map(|(key, _)| *key);
        let Some(victim) = victim else {
            break;
        };
        let value = map.remove(&victim).unwrap();
        *total = total.saturating_sub(info(&value).0);
    }
}

struct NamedCacheEntry {
    cursor: Option<Rc<XCursor>>,
    bytes: usize,
    last_used: u64,
}

#[derive(Default)]
struct XCursorCache {
    entries: HashMap<CacheKey, NamedCacheEntry>,
    total_bytes: usize,
    tick: u64,
}

impl XCursorCache {
    fn clear(&mut self) {
        self.entries.clear();
        self.total_bytes = 0;
    }

    fn get(&mut self, key: &CacheKey) -> Option<Option<Rc<XCursor>>> {
        self.tick += 1;
        let tick = self.tick;
        let entry = self.entries.get_mut(key)?;
        entry.last_used = tick;
        Some(entry.cursor.clone())
    }

    fn insert(&mut self, key: CacheKey, cursor: Option<Rc<XCursor>>, budget: usize) {
        self.tick += 1;
        let bytes = cursor.as_ref().map_or(0, |c| c.byte_size());
        let entry = NamedCacheEntry {
            cursor,
            bytes,
            last_used: self.tick,
        };
        if let Some(old) = self.entries.insert(key, entry) {
            self.total_bytes = self.total_bytes.saturating_sub(old.bytes);
        }
        self.total_bytes += bytes;
        evict_to_budget(&mut self.entries, &mut self.total_bytes, budget, key, |e| {
            (e.bytes, e.last_used)
        });
    }
}

#[derive(Debug, Deserialize)]
struct SvgCursorFrameMetadata {
    filename: String,
    #[serde(default)]
    delay: u32,
    hotspot_x: f64,
    hotspot_y: f64,
    nominal_size: f64,
}

pub struct CursorManager {
    theme: CursorTheme,
    size: u8,
    current_cursor: CursorImageStatus,
    named_cursor_cache: RefCell<XCursorCache>,
}

impl CursorManager {
    pub fn new(theme: &str, size: u8) -> Self {
        Self::ensure_env(theme, size);

        let theme = CursorTheme::load(theme);

        Self {
            theme,
            size,
            current_cursor: CursorImageStatus::default_named(),
            named_cursor_cache: Default::default(),
        }
    }

    /// Reload the cursor theme.
    pub fn reload(&mut self, theme: &str, size: u8) {
        Self::ensure_env(theme, size);
        self.theme = CursorTheme::load(theme);
        self.size = size;
        self.named_cursor_cache.get_mut().clear();
    }

    /// Checks if the cursor WlSurface is alive, and if not, cleans it up.
    pub fn check_cursor_image_surface_alive(&mut self) {
        if let CursorImageStatus::Surface(surface) = &self.current_cursor {
            if !surface.alive() {
                self.current_cursor = CursorImageStatus::default_named();
            }
        }
    }

    /// Get the current rendering cursor.
    pub fn get_render_cursor(&self, scale: i32) -> RenderCursor {
        match self.current_cursor.clone() {
            CursorImageStatus::Hidden => RenderCursor::Hidden,
            CursorImageStatus::Surface(surface) => {
                let hotspot = with_states(&surface, |states| {
                    states
                        .data_map
                        .get::<CursorImageSurfaceData>()
                        .unwrap()
                        .lock()
                        .unwrap()
                        .hotspot
                });

                RenderCursor::Surface { hotspot, surface }
            }
            CursorImageStatus::Named(icon) => self.get_render_cursor_named(icon, scale),
        }
    }

    fn get_render_cursor_named(&self, icon: CursorIcon, scale: i32) -> RenderCursor {
        self.get_cursor_with_name(icon, scale)
            .map(|cursor| RenderCursor::Named {
                icon,
                scale,
                cursor,
            })
            .unwrap_or_else(|| RenderCursor::Named {
                icon: Default::default(),
                scale,
                cursor: self.get_default_cursor(scale),
            })
    }

    pub fn is_current_cursor_animated(&self, scale: i32) -> bool {
        match &self.current_cursor {
            CursorImageStatus::Hidden => false,
            CursorImageStatus::Surface(_) => false,
            CursorImageStatus::Named(icon) => self
                .get_cursor_with_name(*icon, scale)
                .unwrap_or_else(|| self.get_default_cursor(scale))
                .is_animated_cursor(),
        }
    }

    /// Get named cursor for the given `icon` and `scale`.
    ///
    /// Results are cached within [`NAMED_CURSOR_CACHE_BUDGET`]; a cursor evicted from the cache is
    /// loaded again on the next request.
    pub fn get_cursor_with_name(&self, icon: CursorIcon, scale: i32) -> Option<Rc<XCursor>> {
        let key = (icon, scale);
        let mut cache = self.named_cursor_cache.borrow_mut();
        if let Some(cursor) = cache.get(&key) {
            return cursor;
        }

        let cursor = self.load_named_cursor(icon, scale);
        cache.insert(key, cursor.clone(), NAMED_CURSOR_CACHE_BUDGET);
        cursor
    }

    fn load_named_cursor(&self, icon: CursorIcon, scale: i32) -> Option<Rc<XCursor>> {
        let size = self.size as i32 * scale;
        let mut cursor = Self::load_xcursor(&self.theme, icon.name(), size);

        // Check alternative names to account for non-compliant themes.
        if cursor.is_err() {
            for name in icon.alt_names() {
                cursor = Self::load_xcursor(&self.theme, name, size);
                if cursor.is_ok() {
                    break;
                }
            }
        }

        if let Err(err) = &cursor {
            warn!("error loading xcursor {}@{size}: {err:?}", icon.name());
        }

        // The default cursor must always have a fallback.
        if icon == CursorIcon::Default && cursor.is_err() {
            cursor = Ok(Self::fallback_cursor());
        }

        cursor.ok().map(Rc::new)
    }

    /// Get default cursor.
    pub fn get_default_cursor(&self, scale: i32) -> Rc<XCursor> {
        // The default cursor always has a fallback.
        self.get_cursor_with_name(CursorIcon::Default, scale)
            .unwrap()
    }

    /// Currently used cursor_image as a cursor provider.
    pub fn cursor_image(&self) -> &CursorImageStatus {
        &self.current_cursor
    }

    /// Set new cursor image provider.
    pub fn set_cursor_image(&mut self, cursor: CursorImageStatus) {
        self.current_cursor = cursor;
    }

    /// Load the cursor with the given `name` from the file system.
    ///
    /// Scalable SVG cursors are preferred when available; otherwise, this picks the closest
    /// XCursor bitmap size to the requested nominal size.
    fn load_xcursor(theme: &CursorTheme, name: &str, size: i32) -> anyhow::Result<XCursor> {
        let _span = tracy_client::span!("load_xcursor");

        let path = theme
            .load_icon(name)
            .ok_or_else(|| anyhow!("no default icon"))?;

        Self::load_xcursor_from_path(&path, name, size)
    }

    fn load_xcursor_from_path(path: &Path, name: &str, size: i32) -> anyhow::Result<XCursor> {
        // Scalable SVG cursors are tried first and do not need the bitmap file, so only read it
        // (and only keep its raw bytes alive) when it is actually going to be parsed. If the SVG
        // is unusable (malformed, or its frames don't fit the raster budget), this is also the
        // Xcursor fallback.
        let mut images = if let Some(svg_images) = Self::load_svg(path, name, size) {
            svg_images
        } else {
            let buf = fs::read(path).context("error reading cursor icon file")?;
            parse_xcursor(&buf).context("error parsing cursor icon file")?
        };

        let (width, height) = images
            .iter()
            .min_by_key(|image| (size - image.size as i32).abs())
            .map(|image| (image.width, image.height))
            .ok_or_else(|| anyhow!("cursor icon has no images"))?;

        images.retain(move |image| image.width == width && image.height == height);

        // Don't overflow on bogus delays.
        let animation_duration = images
            .iter()
            .fold(0u32, |acc, image| acc.saturating_add(image.delay));

        Ok(XCursor {
            images,
            animation_duration,
        })
    }

    /// Try to render an SVG cursor at the given nominal size.
    ///
    /// First looks for KDE-style scalable cursors in
    /// `cursors_scalable/<name>/metadata.json`, then falls back to simple SVG files.
    fn load_svg(xcursor_path: &Path, name: &str, size: i32) -> Option<Vec<Image>> {
        Self::load_scalable_svg(xcursor_path, name, size)
            .or_else(|| Self::load_simple_svg(xcursor_path, name, size).map(|image| vec![image]))
    }

    /// Renders a KDE-style scalable cursor.
    ///
    /// The whole animation is budgeted together: the requested scale is reduced uniformly for all
    /// frames (keeping their relative sizes and aspect ratios) so that every frame is at most
    /// [`svg::MAX_FRAME_EDGE`] and [`svg::MAX_FRAME_PIXELS`] large, and the animation is at most
    /// [`svg::MAX_ANIMATION_BYTES`] and [`svg::MAX_ANIMATION_FRAMES`] long. Hotspots are scaled
    /// with the frame, so they stay on the same point of the artwork. If the frames cannot be made
    /// to fit (too many, or bogus sizes), this returns `None` and the caller falls back to the
    /// next source, ultimately the Xcursor bitmap.
    fn load_scalable_svg(xcursor_path: &Path, name: &str, size: i32) -> Option<Vec<Image>> {
        let theme_dir = xcursor_path.parent()?.parent()?;
        let scalable_dir = theme_dir.join("cursors_scalable").join(name);

        let metadata =
            read_bounded_text(&scalable_dir.join("metadata.json"), MAX_METADATA_FILE_BYTES)?;
        let metadata: Vec<SvgCursorFrameMetadata> = serde_json::from_str(&metadata).ok()?;
        let mut input_left = MAX_SCALABLE_SVG_INPUT_BYTES;
        Self::render_scalable_svg_frames(name, size, &metadata, |filename| {
            let data = read_bounded_text(
                &scalable_dir.join(filename),
                MAX_SVG_FILE_BYTES.min(input_left),
            )?;
            input_left -= data.len() as u64;
            Some(data)
        })
    }

    fn render_scalable_svg_frames(
        name: &str,
        size: i32,
        metadata: &[SvgCursorFrameMetadata],
        mut read_frame: impl FnMut(&Path) -> Option<String>,
    ) -> Option<Vec<Image>> {
        if metadata.is_empty() || metadata.len() > svg::MAX_ANIMATION_FRAMES || size <= 0 {
            return None;
        }

        // Keep only the requests between passes, never an animation's worth of parsed trees.
        let mut requests = Vec::with_capacity(metadata.len());
        for frame in metadata {
            let filename = Path::new(&frame.filename);
            if !filename
                .components()
                .all(|component| matches!(component, Component::Normal(_)))
                || frame.nominal_size <= 0.
                || !frame.nominal_size.is_finite()
                || !frame.hotspot_x.is_finite()
                || !frame.hotspot_y.is_finite()
            {
                return None;
            }

            let (width, height) = ParsedSvg::parse(&read_frame(filename)?)?.size();
            requests.push((width, height, f64::from(size) / frame.nominal_size));
        }

        let k = svg::fit_scale_factor(&requests)?;
        if k < 1. {
            debug!("SVG cursor {name} at size {size} exceeds the raster budget, scaling by {k:.3}");
        }

        let mut images = Vec::with_capacity(metadata.len());
        let mut output_left = svg::MAX_ANIMATION_BYTES;
        for (frame, (svg_width, svg_height, scale)) in metadata.iter().zip(requests) {
            let svg = ParsedSvg::parse(&read_frame(Path::new(&frame.filename))?)?;
            // A replacement with the same intrinsic size is safe, but changed dimensions
            // invalidate the uniform scale plan. Do not silently clamp just this frame.
            if svg.size() != (svg_width, svg_height) {
                return None;
            }
            let (width, height, pixels_rgba, xhot, yhot) =
                svg.render_at_scale(scale * k, (frame.hotspot_x, frame.hotspot_y), output_left)?;
            output_left = output_left.checked_sub(pixels_rgba.len() as u64)?;
            images.push(Image {
                size: size as u32,
                width,
                height,
                xhot,
                yhot,
                delay: frame.delay,
                pixels_rgba,
                pixels_argb: vec![],
            });
        }

        Some(images)
    }

    /// Try to render a simple SVG cursor next to the XCursor bitmap.
    ///
    /// Looks for `<name>.svg` in the same directory as the XCursor file,
    /// and falls back to `<icon_path>.svg`.
    fn load_simple_svg(xcursor_path: &Path, name: &str, size: i32) -> Option<Image> {
        let dir = xcursor_path.parent()?;

        // Try <cursors_dir>/<name>.svg first, then <xcursor_path>.svg
        let svg_path = dir.join(format!("{name}.svg"));
        let svg_path = if svg_path.exists() {
            svg_path
        } else {
            let alt = xcursor_path.with_extension("svg");
            if alt.exists() {
                alt
            } else {
                return None;
            }
        };

        if size <= 0 {
            return None;
        }
        let svg_data = read_bounded_text(&svg_path, MAX_SVG_FILE_BYTES)?;
        let (width, height, pixels_rgba, xhot, yhot) =
            svg::render_cursor_to_size(&svg_data, size as u32)?;
        Some(Image {
            size: size as u32,
            width,
            height,
            xhot,
            yhot,
            delay: 0,
            pixels_rgba,
            pixels_argb: vec![],
        })
    }

    /// Set the common XCURSOR env variables.
    fn ensure_env(theme: &str, size: u8) {
        env::set_var("XCURSOR_THEME", theme);
        env::set_var("XCURSOR_SIZE", size.to_string());
    }

    fn fallback_cursor() -> XCursor {
        let images = vec![Image {
            size: 32,
            width: 64,
            height: 64,
            xhot: 1,
            yhot: 1,
            delay: 0,
            pixels_rgba: Vec::from(FALLBACK_CURSOR_DATA),
            pixels_argb: vec![],
        }];

        XCursor {
            images,
            animation_duration: 0,
        }
    }
}

/// The cursor prepared for renderer.
pub enum RenderCursor {
    Hidden,
    Surface {
        hotspot: Point<i32, Logical>,
        surface: WlSurface,
    },
    Named {
        icon: CursorIcon,
        scale: i32,
        cursor: Rc<XCursor>,
    },
}

struct TextureCacheEntry {
    /// One lazily created buffer per frame.
    frames: Vec<Option<(MemoryRenderBuffer, (u32, u32))>>,
    bytes: usize,
    last_used: u64,
}

#[derive(Default)]
struct TextureCacheInner {
    entries: HashMap<CacheKey, TextureCacheEntry>,
    total_bytes: usize,
    tick: u64,
}

#[derive(Default)]
pub struct CursorTextureCache {
    cache: RefCell<TextureCacheInner>,
}

impl CursorTextureCache {
    pub fn clear(&mut self) {
        let cache = self.cache.get_mut();
        cache.entries.clear();
        cache.total_bytes = 0;
    }

    /// Returns the buffer for frame `idx`, creating it on first use.
    ///
    /// Only the frames that are actually shown are uploaded, and the cache is limited to
    /// [`TEXTURE_CACHE_BUDGET`]. A buffer is only a copy of the frame's pixels, so evicting it is
    /// always safe; it is recreated from `cursor` when needed again.
    pub fn get(
        &self,
        icon: CursorIcon,
        scale: i32,
        cursor: &XCursor,
        idx: usize,
    ) -> MemoryRenderBuffer {
        self.get_with_budget(icon, scale, cursor, idx, TEXTURE_CACHE_BUDGET)
    }

    fn get_with_budget(
        &self,
        icon: CursorIcon,
        scale: i32,
        cursor: &XCursor,
        idx: usize,
        budget: usize,
    ) -> MemoryRenderBuffer {
        let frame = &cursor.frames()[idx];
        let make = || {
            MemoryRenderBuffer::from_slice(
                &frame.pixels_rgba,
                Fourcc::Argb8888,
                (frame.width as i32, frame.height as i32),
                scale,
                Transform::Normal,
                None,
            )
        };

        let mut guard = self.cache.borrow_mut();
        let cache = &mut *guard;
        cache.tick += 1;
        let tick = cache.tick;
        let key = (icon, scale);

        let entry = cache
            .entries
            .entry(key)
            .or_insert_with(|| TextureCacheEntry {
                frames: Vec::new(),
                bytes: 0,
                last_used: tick,
            });
        entry.last_used = tick;

        // The entry could have been created for a different cursor (e.g. after a reload that
        // didn't clear us, or a cursor evicted and reloaded with another frame count), so
        // validate the cached buffer against the frame it must represent.
        if entry.frames.len() != cursor.frames().len() {
            cache.total_bytes = cache.total_bytes.saturating_sub(entry.bytes);
            entry.bytes = 0;
            entry.frames = vec![None; cursor.frames().len()];
        }
        let dims = (frame.width, frame.height);
        if let Some((buffer, cached_dims)) = &entry.frames[idx] {
            if *cached_dims == dims {
                return buffer.clone();
            }
            // Stale buffer, drop its bytes.
            let old_bytes = Self::buffer_bytes(*cached_dims);
            entry.frames[idx] = None;
            entry.bytes = entry.bytes.saturating_sub(old_bytes);
            cache.total_bytes = cache.total_bytes.saturating_sub(old_bytes);
        }

        let buffer = make();
        let bytes = Self::buffer_bytes(dims);
        entry.frames[idx] = Some((buffer.clone(), dims));
        entry.bytes += bytes;
        cache.total_bytes += bytes;

        evict_to_budget(
            &mut cache.entries,
            &mut cache.total_bytes,
            budget,
            key,
            |e| (e.bytes, e.last_used),
        );

        buffer
    }

    fn buffer_bytes((width, height): (u32, u32)) -> usize {
        (width as usize)
            .saturating_mul(height as usize)
            .saturating_mul(4)
    }
}

// The XCursorBuffer implementation is inspired by `wayland-rs`, thus provided under MIT license.

/// The state of the `NamedCursor`.
pub struct XCursor {
    /// The image for the underlying named cursor.
    images: Vec<Image>,
    /// The total duration of the animation.
    animation_duration: u32,
}

impl XCursor {
    /// Given a time, calculate which frame to show, and how much time remains until the next frame.
    ///
    /// Time will wrap, so if for instance the cursor has an animation lasting 100ms,
    /// then calling this function with 5ms and 105ms as input gives the same output.
    pub fn frame(&self, mut millis: u32) -> (usize, &Image) {
        if self.animation_duration == 0 {
            return (0, &self.images[0]);
        }

        millis %= self.animation_duration;

        let mut res = 0;
        for (i, img) in self.images.iter().enumerate() {
            if millis < img.delay {
                res = i;
                break;
            }
            millis -= img.delay;
        }

        (res, &self.images[res])
    }

    /// The total size of the pixel data of all frames, in bytes.
    fn byte_size(&self) -> usize {
        self.images
            .iter()
            .map(|image| image.pixels_rgba.len() + image.pixels_argb.len())
            .sum()
    }

    /// Get the frames for the given `XCursor`.
    pub fn frames(&self) -> &[Image] {
        &self.images
    }

    /// Check whether the cursor is animated.
    pub fn is_animated_cursor(&self) -> bool {
        self.images.len() > 1
    }

    /// Get hotspot for the given `image`.
    pub fn hotspot(image: &Image) -> Point<i32, Physical> {
        (image.xhot as i32, image.yhot as i32).into()
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicU32, Ordering};

    use super::*;

    struct TempDir(PathBuf);

    impl TempDir {
        fn new() -> Self {
            static N: AtomicU32 = AtomicU32::new(0);
            let dir = env::temp_dir().join(format!(
                "niri-cursor-test-{}-{}",
                std::process::id(),
                N.fetch_add(1, Ordering::Relaxed)
            ));
            fs::create_dir_all(&dir).unwrap();
            Self(dir)
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    fn rect_svg(width: u32, height: u32) -> String {
        format!(
            r##"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">
<rect width="{width}" height="{height}" fill="#00f"/></svg>"##
        )
    }

    /// Creates `<theme>/cursors/<name>` (a 2x1 Xcursor bitmap) and a scalable cursor with the given
    /// frames `(svg size, nominal_size, delay)`. Returns the path of the bitmap.
    fn make_theme(dir: &Path, name: &str, frames: &[(u32, f64, u32)]) -> PathBuf {
        let cursors = dir.join("cursors");
        fs::create_dir_all(&cursors).unwrap();
        let mut xcur = Vec::new();
        let words: [u32; 13] = [
            0x7275_6358, // "Xcur"
            16,
            0x1_0000,
            1,
            0xfffd_0002,
            24,
            28,
            36,
            0xfffd_0002,
            24,
            1,
            2,
            1,
        ];
        for word in words {
            xcur.extend(word.to_le_bytes());
        }
        // xhot, yhot, delay, 2 pixels.
        for word in [0u32, 0, 0, 0xff00_ff00, 0xff00_ff00] {
            xcur.extend(word.to_le_bytes());
        }
        let path = cursors.join(name);
        fs::write(&path, xcur).unwrap();

        if !frames.is_empty() {
            let scalable = dir.join("cursors_scalable").join(name);
            fs::create_dir_all(&scalable).unwrap();
            let mut metadata = vec![];
            for (i, &(svg_size, nominal_size, delay)) in frames.iter().enumerate() {
                fs::write(
                    scalable.join(format!("{i}.svg")),
                    rect_svg(svg_size, svg_size),
                )
                .unwrap();
                metadata.push(format!(
                    r#"{{"filename":"{i}.svg","delay":{delay},"hotspot_x":{},"hotspot_y":2,"nominal_size":{nominal_size}}}"#,
                    svg_size / 2
                ));
            }
            fs::write(
                scalable.join("metadata.json"),
                format!("[{}]", metadata.join(",")),
            )
            .unwrap();
        }
        path
    }

    fn pixels(width: u32, height: u32) -> Image {
        Image {
            size: 24,
            width,
            height,
            xhot: 0,
            yhot: 0,
            delay: 0,
            pixels_rgba: vec![0; (width * height * 4) as usize],
            pixels_argb: vec![],
        }
    }

    fn xcursor(frames: usize, width: u32, height: u32) -> Rc<XCursor> {
        Rc::new(XCursor {
            images: (0..frames).map(|_| pixels(width, height)).collect(),
            animation_duration: 0,
        })
    }

    #[test]
    fn load_svg_within_budget_keeps_size_and_hotspot() {
        let dir = TempDir::new();
        let path = make_theme(&dir.0, "left_ptr", &[(24, 24., 0)]);
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 48).unwrap();
        let image = &cursor.frames()[0];
        assert_eq!((image.width, image.height), (48, 48));
        assert_eq!((image.xhot, image.yhot), (24, 4));
    }

    #[test]
    fn load_svg_at_max_multiplier_is_bounded() {
        let dir = TempDir::new();
        let path = make_theme(&dir.0, "left_ptr", &[(24, 24., 0)]);
        // 24 px on a 2x output, enlarged 30x.
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 24 * 2 * 30).unwrap();
        let image = &cursor.frames()[0];
        assert!(image.width <= svg::MAX_FRAME_EDGE && image.height <= svg::MAX_FRAME_EDGE);
        assert!(u64::from(image.width) * u64::from(image.height) <= svg::MAX_FRAME_PIXELS);
        assert_eq!(
            image.pixels_rgba.len(),
            (image.width * image.height * 4) as usize
        );
        // The hotspot stays on the same point of the artwork.
        assert!(image.xhot.abs_diff(image.width / 2) <= 1);
        assert!(image.yhot.abs_diff(image.height / 12) <= 1);
    }

    #[test]
    fn load_svg_animation_is_bounded_and_uniform() {
        let dir = TempDir::new();
        // 100 frames of 300 px = 36 MB if rendered at nominal size, plus a smaller odd frame.
        let mut frames = vec![(300, 300., 10); 99];
        frames.push((150, 300., 10));
        let path = make_theme(&dir.0, "wait", &frames);
        let cursor = CursorManager::load_xcursor_from_path(&path, "wait", 300).unwrap();
        // All frames must have the same size to be used, so the odd one is dropped by the size
        // filter; check the budget on what was rendered before that.
        let svg_dir = dir.0.join("cursors_scalable/wait");
        let images = CursorManager::load_scalable_svg(&path, "wait", 300).unwrap();
        assert_eq!(images.len(), 100);
        let total: usize = images.iter().map(|i| i.pixels_rgba.len()).sum();
        assert!(total as u64 <= svg::MAX_ANIMATION_BYTES, "{total}");
        assert!(
            images[99].width * 2 <= images[0].width + 2,
            "relative size is kept"
        );
        assert!(cursor.frames().len() <= 99);
        assert!(svg_dir.exists());
    }

    #[test]
    fn too_many_frames_fall_back_to_xcursor() {
        let dir = TempDir::new();
        let frames = vec![(8, 8., 10); svg::MAX_ANIMATION_FRAMES + 1];
        let path = make_theme(&dir.0, "wait", &frames);
        assert!(CursorManager::load_scalable_svg(&path, "wait", 24).is_none());

        let cursor = CursorManager::load_xcursor_from_path(&path, "wait", 24).unwrap();
        // This is the 2x1 bitmap.
        assert_eq!(cursor.frames().len(), 1);
        assert_eq!(
            (cursor.frames()[0].width, cursor.frames()[0].height),
            (2, 1)
        );
    }

    #[test]
    fn broken_svg_metadata_falls_back_to_xcursor() {
        let dir = TempDir::new();
        let path = make_theme(&dir.0, "left_ptr", &[(24, 24., 0)]);
        let scalable = dir.0.join("cursors_scalable/left_ptr");

        for metadata in [
            // Zero and negative sizes, and path traversal.
            r#"[{"filename":"0.svg","hotspot_x":1,"hotspot_y":1,"nominal_size":0}]"#,
            r#"[{"filename":"0.svg","hotspot_x":1,"hotspot_y":1,"nominal_size":-4}]"#,
            r#"[{"filename":"../x.svg","hotspot_x":1,"hotspot_y":1,"nominal_size":24}]"#,
            r#"[]"#,
            "garbage",
        ] {
            fs::write(scalable.join("metadata.json"), metadata).unwrap();
            let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 24).unwrap();
            assert_eq!(cursor.frames()[0].width, 2, "{metadata}");
        }

        // A malformed SVG, and an oversized one.
        fs::write(
            scalable.join("metadata.json"),
            r#"[{"filename":"0.svg","hotspot_x":1,"hotspot_y":1,"nominal_size":24}]"#,
        )
        .unwrap();
        fs::write(scalable.join("0.svg"), "<svg").unwrap();
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 24).unwrap();
        assert_eq!(cursor.frames()[0].width, 2);

        fs::write(
            scalable.join("0.svg"),
            vec![b' '; MAX_SVG_FILE_BYTES as usize + 1],
        )
        .unwrap();
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 24).unwrap();
        assert_eq!(cursor.frames()[0].width, 2);
    }

    #[test]
    fn bounded_text_reads_only_one_byte_past_limit() {
        let mut reader = std::io::Cursor::new(b"abcdef");
        assert!(read_text_with_limit(&mut reader, 3).is_none());
        assert_eq!(reader.position(), 4);
        assert_eq!(read_text_with_limit(&mut reader, 2).as_deref(), Some("ef"));
        assert!(read_text_with_limit(&b"\xff"[..], 1).is_none());
    }

    #[test]
    fn scalable_svg_input_budget_counts_repeated_files_in_both_passes() {
        let dir = TempDir::new();
        let path = make_theme(&dir.0, "wait", &[(16, 16., 0)]);
        let scalable = dir.0.join("cursors_scalable/wait");
        let mut data = rect_svg(16, 16).into_bytes();
        data.resize(MAX_SVG_FILE_BYTES as usize, b' ');
        fs::write(scalable.join("0.svg"), data).unwrap();

        let metadata_path = scalable.join("metadata.json");
        let metadata: Vec<serde_json::Value> =
            serde_json::from_slice(&fs::read(&metadata_path).unwrap()).unwrap();
        let write_frames = |count| {
            let frames = vec![metadata[0].clone(); count];
            fs::write(&metadata_path, serde_json::to_vec(&frames).unwrap()).unwrap();
        };
        let count = (MAX_SCALABLE_SVG_INPUT_BYTES / MAX_SVG_FILE_BYTES) as usize / 2;
        write_frames(count);
        let images = CursorManager::load_scalable_svg(&path, "wait", 24).unwrap();
        assert_eq!(images.len(), count);
        assert_eq!(images[0].width, 24);

        // The extra frame fits in the first pass, but exceeds the budget during the second pass.
        write_frames(count + 1);
        let cursor = CursorManager::load_xcursor_from_path(&path, "wait", 24).unwrap();
        assert_eq!(cursor.frames()[0].width, 2);
    }

    #[test]
    fn scalable_svg_rejects_size_changed_between_passes() {
        let dir = TempDir::new();
        let _ = make_theme(&dir.0, "wait", &[(24, 24., 10), (24, 24., 20)]);
        let scalable = dir.0.join("cursors_scalable/wait");
        let metadata: Vec<SvgCursorFrameMetadata> =
            serde_json::from_slice(&fs::read(scalable.join("metadata.json")).unwrap()).unwrap();
        let mut reads = 0;
        let images = CursorManager::render_scalable_svg_frames("wait", 24, &metadata, |filename| {
            reads += 1;
            let path = scalable.join(filename);
            if reads == 4 {
                // The first frame already rendered; the partial animation must be discarded.
                fs::write(&path, rect_svg(25, 24)).unwrap();
            }
            read_bounded_text(&path, MAX_SVG_FILE_BYTES)
        });
        assert_eq!(reads, 4);
        assert!(images.is_none());
    }

    #[test]
    fn oversized_metadata_and_simple_svg_preserve_fallbacks() {
        let dir = TempDir::new();
        let path = make_theme(&dir.0, "left_ptr", &[(24, 24., 0)]);
        let metadata_path = dir.0.join("cursors_scalable/left_ptr/metadata.json");
        let mut metadata = fs::read(&metadata_path).unwrap();
        metadata.resize(MAX_METADATA_FILE_BYTES as usize + 1, b' ');
        fs::write(&metadata_path, metadata).unwrap();

        let simple_path = dir.0.join("cursors/left_ptr.svg");
        let mut data = rect_svg(24, 12).into_bytes();
        fs::write(&simple_path, &data).unwrap();
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 24).unwrap();
        assert_eq!(cursor.frames()[0].height, 12);

        data.resize(MAX_SVG_FILE_BYTES as usize + 1, b' ');
        fs::write(&simple_path, data).unwrap();
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 24).unwrap();
        assert_eq!(cursor.frames()[0].width, 2);
    }

    #[test]
    fn simple_svg_is_bounded() {
        let dir = TempDir::new();
        let path = make_theme(&dir.0, "left_ptr", &[]);
        fs::write(dir.0.join("cursors/left_ptr.svg"), rect_svg(24, 24)).unwrap();
        let cursor = CursorManager::load_xcursor_from_path(&path, "left_ptr", 2880).unwrap();
        let image = &cursor.frames()[0];
        assert!(image.width <= svg::MAX_FRAME_EDGE);
        assert!(u64::from(image.width) * u64::from(image.height) <= svg::MAX_FRAME_PIXELS);
    }

    #[test]
    fn named_cache_evicts_big_scales_and_keeps_requested() {
        let mut cache = XCursorCache::default();
        let budget = 1000 * 4 * 3;
        let small = |s| ((CursorIcon::Default, s), xcursor(1, 10, 10));

        for scale in [1, 2, 3] {
            let (key, cursor) = small(scale);
            cache.insert(key, Some(cursor), budget);
        }
        assert_eq!(cache.entries.len(), 3);
        assert_eq!(cache.total_bytes, 3 * 400);

        // A big entry must evict others but not itself, preferring big scales over small ones.
        cache.insert((CursorIcon::Default, 30), Some(xcursor(1, 100, 25)), 1600);
        assert!(cache.entries.contains_key(&(CursorIcon::Default, 30)));
        assert!(cache.total_bytes <= 10_000 + 1200);
        assert_eq!(cache.entries.len(), 1);

        // Without pressure, entries stay, and the total is tracked on replacement.
        let mut cache = XCursorCache::default();
        cache.insert((CursorIcon::Default, 1), Some(xcursor(1, 10, 10)), 10_000);
        cache.insert((CursorIcon::Default, 1), Some(xcursor(2, 10, 10)), 10_000);
        assert_eq!(cache.total_bytes, 800);
        // A negative result is cached without any cost.
        cache.insert((CursorIcon::Text, 1), None, 10_000);
        assert!(matches!(cache.get(&(CursorIcon::Text, 1)), Some(None)));
        cache.clear();
        assert_eq!(cache.total_bytes, 0);
        assert!(cache.get(&(CursorIcon::Text, 1)).is_none());
    }

    #[test]
    fn named_cache_keeps_low_scales_hot() {
        let mut cache = XCursorCache::default();
        let key = |s| (CursorIcon::Default, s);
        let budget = 3 * 400;
        cache.insert(key(1), Some(xcursor(1, 10, 10)), budget);
        for scale in [2, 3, 4, 5, 6, 7] {
            cache.insert(key(scale), Some(xcursor(1, 10, 10)), budget);
            assert!(cache.total_bytes <= budget);
            assert!(cache.entries.contains_key(&key(1)), "scale {scale}");
            assert!(cache.entries.contains_key(&key(scale)));
        }
    }

    #[test]
    fn texture_cache_is_lazy_bounded_and_survives_eviction() {
        let cache = CursorTextureCache::default();
        let icon = CursorIcon::Default;
        let cursor = xcursor(4, 10, 10);

        cache.get_with_budget(icon, 1, &cursor, 2, 10_000);
        {
            let inner = cache.cache.borrow();
            // Only the shown frame is uploaded.
            assert_eq!(inner.total_bytes, 400);
            assert_eq!(
                inner.entries[&(icon, 1)]
                    .frames
                    .iter()
                    .filter(|f| f.is_some())
                    .count(),
                1
            );
        }
        // Hits don't grow the cache.
        cache.get_with_budget(icon, 1, &cursor, 2, 10_000);
        assert_eq!(cache.cache.borrow().total_bytes, 400);

        // A multiplier-sized entry evicts the other scales above all else, but is still served.
        let big = xcursor(1, 50, 50);
        for scale in 2..10 {
            cache.get_with_budget(icon, scale, &big, 0, 10_000 + 400);
            let inner = cache.cache.borrow();
            assert!(inner.total_bytes <= 10_400);
            assert!(inner.entries.contains_key(&(icon, scale)));
        }
        assert!(cache.cache.borrow().entries.contains_key(&(icon, 1)));

        // An entry that alone exceeds the budget is returned, and dropped on the next request.
        let buffer = cache.get_with_budget(icon, 30, &big, 0, 100);
        drop(buffer);
        cache.get_with_budget(icon, 1, &cursor, 0, 100);
        assert!(!cache.cache.borrow().entries.contains_key(&(icon, 30)));
    }

    #[test]
    fn texture_cache_revalidates_stale_entries() {
        let cache = CursorTextureCache::default();
        let icon = CursorIcon::Default;

        cache.get_with_budget(icon, 1, &xcursor(2, 10, 10), 1, 100_000);
        // The same key is later requested for a different cursor (different frame count, size).
        cache.get_with_budget(icon, 1, &xcursor(1, 20, 20), 0, 100_000);
        assert_eq!(cache.cache.borrow().total_bytes, 1600);
        cache.get_with_budget(icon, 1, &xcursor(1, 5, 5), 0, 100_000);
        assert_eq!(cache.cache.borrow().total_bytes, 100);

        let mut cache = cache;
        cache.clear();
        assert_eq!(cache.cache.borrow().total_bytes, 0);
    }
}
