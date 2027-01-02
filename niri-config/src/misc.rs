use std::collections::HashSet;

use knuffel::errors::DecodeError;

use crate::appearance::{Color, WorkspaceShadow, WorkspaceShadowPart, DEFAULT_BACKDROP_COLOR};
use crate::utils::{expect_only_children, parse_arg_node, Flag, MergeWith};
use crate::{Action, Bind, BoundAction, FloatOrInt, Key, Trigger};

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct SpawnAtStartup {
    #[knuffel(arguments)]
    pub command: Vec<String>,
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct SpawnShAtStartup {
    #[knuffel(argument)]
    pub command: String,
}

#[derive(Debug, PartialEq)]
pub struct Cursor {
    pub xcursor_theme: String,
    pub xcursor_size: u8,
    pub hide_when_typing: bool,
    pub hide_after_inactive_ms: Option<u32>,
    pub shake_to_enlarge: Option<ShakeToEnlarge>,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ShakeToEnlarge {
    pub off: bool,
    pub zoom_factor: f64,
    pub hold_duration_ms: u32,
    pub threshold: f64,
    pub grow: bool,
    pub grow_speed: f64,
}

impl Default for ShakeToEnlarge {
    fn default() -> Self {
        Self {
            off: false,
            zoom_factor: 5.0,
            hold_duration_ms: 1500,
            threshold: 2000.0,
            grow: false,
            grow_speed: 0.01,
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct ShakeToEnlargePart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub zoom_factor: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub hold_duration_ms: Option<u32>,
    #[knuffel(child, unwrap(argument))]
    pub threshold: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child)]
    pub grow: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub grow_speed: Option<FloatOrInt<0, { i32::MAX }>>,
}

impl MergeWith<ShakeToEnlargePart> for ShakeToEnlarge {
    fn merge_with(&mut self, part: &ShakeToEnlargePart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge!((self, part), zoom_factor, threshold, grow_speed, grow);
        merge_clone!((self, part), hold_duration_ms);
    }
}

impl Default for Cursor {
    fn default() -> Self {
        Self {
            xcursor_theme: String::from("default"),
            xcursor_size: 24,
            hide_when_typing: false,
            hide_after_inactive_ms: None,
            shake_to_enlarge: Some(ShakeToEnlarge::default()),
        }
    }
}

#[derive(knuffel::Decode, Debug, PartialEq)]
pub struct CursorPart {
    #[knuffel(child, unwrap(argument))]
    pub xcursor_theme: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub xcursor_size: Option<u8>,
    #[knuffel(child)]
    pub hide_when_typing: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub hide_after_inactive_ms: Option<u32>,
    #[knuffel(child)]
    pub shake_to_enlarge: Option<ShakeToEnlargePart>,
}

impl MergeWith<CursorPart> for Cursor {
    fn merge_with(&mut self, part: &CursorPart) {
        merge_clone!((self, part), xcursor_theme, xcursor_size);
        merge!((self, part), hide_when_typing);
        merge_clone_opt!((self, part), hide_after_inactive_ms);
        if let Some(x) = &part.shake_to_enlarge {
            if let Some(s) = &mut self.shake_to_enlarge {
                s.merge_with(x);
            } else {
                self.shake_to_enlarge = Some(ShakeToEnlarge::from_part(x));
            }
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct ScreenshotPath(#[knuffel(argument)] pub Option<String>);

impl Default for ScreenshotPath {
    fn default() -> Self {
        Self(Some(String::from(
            "~/Pictures/Screenshots/Screenshot from %Y-%m-%d %H-%M-%S.png",
        )))
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyOverlay {
    pub skip_at_startup: bool,
    pub hide_not_bound: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct HotkeyOverlayPart {
    #[knuffel(child)]
    pub skip_at_startup: Option<Flag>,
    #[knuffel(child)]
    pub hide_not_bound: Option<Flag>,
}

impl MergeWith<HotkeyOverlayPart> for HotkeyOverlay {
    fn merge_with(&mut self, part: &HotkeyOverlayPart) {
        merge!((self, part), skip_at_startup, hide_not_bound);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigNotification {
    pub disable_failed: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ConfigNotificationPart {
    #[knuffel(child)]
    pub disable_failed: Option<Flag>,
}

impl MergeWith<ConfigNotificationPart> for ConfigNotification {
    fn merge_with(&mut self, part: &ConfigNotificationPart) {
        merge!((self, part), disable_failed);
    }
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Clipboard {
    pub disable_primary: bool,
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct ClipboardPart {
    #[knuffel(child)]
    pub disable_primary: Option<Flag>,
}

impl MergeWith<ClipboardPart> for Clipboard {
    fn merge_with(&mut self, part: &ClipboardPart) {
        merge!((self, part), disable_primary);
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct Magnifier {
    pub off: bool,
    pub zoom_factor: f64,
    pub track_cursor: bool,
    pub scale_cursor: bool,
    /// Fraction of the visible area that one move-magnifier step moves the view by.
    pub move_step: f64,
    /// Binds that take precedence over the regular binds while the magnifier is on.
    pub binds: Vec<Bind>,
}

impl Default for Magnifier {
    fn default() -> Self {
        Self {
            off: false,
            zoom_factor: 2.0,
            track_cursor: true,
            scale_cursor: true,
            move_step: 0.05,
            binds: Vec::new(),
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct MagnifierPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub zoom_factor: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child)]
    pub track_cursor: Option<Flag>,
    #[knuffel(child)]
    pub scale_cursor: Option<Flag>,
    #[knuffel(child, unwrap(argument))]
    pub move_step: Option<FloatOrInt<0, 1>>,
    #[knuffel(child)]
    pub binds: Option<MagnifierBinds>,
}

impl MergeWith<MagnifierPart> for Magnifier {
    fn merge_with(&mut self, part: &MagnifierPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }
        merge!(
            (self, part),
            zoom_factor,
            track_cursor,
            scale_cursor,
            move_step
        );

        if let Some(part) = &part.binds {
            // Remove existing binds matching any new bind.
            self.binds
                .retain(|bind| !part.0.iter().any(|new| new.key == bind.key));
            // Add all new binds.
            self.binds.extend(part.0.iter().cloned().map(Bind::from));
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct MagnifierBind {
    pub key: Key,
    pub action: MagnifierAction,
    /// Explicit `repeat`; the default depends on the action.
    pub repeat: Option<bool>,
    pub allow_inhibiting: bool,
}

impl From<MagnifierBind> for Bind {
    fn from(x: MagnifierBind) -> Self {
        Self {
            key: x.key,
            action: BoundAction::Press(Action::from(x.action)),
            // Key repeat replays the bind, so a repeating toggle would turn the magnifier back on.
            repeat: x
                .repeat
                .unwrap_or(x.action != MagnifierAction::ToggleMagnifier),
            pass_through: None,
            cooldown: None,
            allow_when_locked: false,
            allow_inhibiting: x.allow_inhibiting,
            hotkey_overlay_title: None,
        }
    }
}

/// Actions allowed in the magnifier binds.
#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq, Eq)]
pub enum MagnifierAction {
    MoveMagnifierLeft,
    MoveMagnifierRight,
    MoveMagnifierUp,
    MoveMagnifierDown,
    ToggleMagnifier,
}

impl From<MagnifierAction> for Action {
    fn from(x: MagnifierAction) -> Self {
        match x {
            MagnifierAction::MoveMagnifierLeft => Self::MoveMagnifierLeft,
            MagnifierAction::MoveMagnifierRight => Self::MoveMagnifierRight,
            MagnifierAction::MoveMagnifierUp => Self::MoveMagnifierUp,
            MagnifierAction::MoveMagnifierDown => Self::MoveMagnifierDown,
            MagnifierAction::ToggleMagnifier => Self::ToggleMagnifier,
        }
    }
}

#[derive(Debug, Default, Clone, PartialEq)]
pub struct MagnifierBinds(pub Vec<MagnifierBind>);

impl<S> knuffel::Decode<S> for MagnifierBinds
where
    S: knuffel::traits::ErrorSpan,
{
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        expect_only_children(node, ctx);

        let mut seen_keys = HashSet::new();

        let mut binds = Vec::new();

        for child in node.children() {
            match MagnifierBind::decode_node(child, ctx) {
                Ok(bind) => {
                    if !seen_keys.insert(bind.key) {
                        ctx.emit_error(DecodeError::unexpected(
                            &child.node_name,
                            "keybind",
                            "duplicate keybind",
                        ));
                        continue;
                    }

                    binds.push(bind);
                }
                Err(e) => {
                    ctx.emit_error(e);
                }
            }
        }

        Ok(Self(binds))
    }
}

impl<S> knuffel::Decode<S> for MagnifierBind
where
    S: knuffel::traits::ErrorSpan,
{
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, DecodeError<S>> {
        if let Some(type_name) = &node.type_name {
            ctx.emit_error(DecodeError::unexpected(
                type_name,
                "type name",
                "no type name expected for this node",
            ));
        }

        for val in node.arguments.iter() {
            ctx.emit_error(DecodeError::unexpected(
                &val.literal,
                "argument",
                "no arguments expected for this node",
            ));
        }

        let key = node
            .node_name
            .parse::<Key>()
            .map_err(|e| DecodeError::conversion(&node.node_name, e.wrap_err("invalid keybind")))?;

        // FIXME: To support this, all the mods_with_mouse_binds()/mods_with_wheel_binds()/etc.
        // will need to learn about magnifier bindings.
        if !matches!(key.trigger, Trigger::Keysym(_)) {
            ctx.emit_error(DecodeError::unexpected(
                &node.node_name,
                "key",
                "key must be a keyboard key (others are unsupported here for now)",
            ));
        }

        let mut repeat = None;
        let mut allow_inhibiting = true;
        for (name, val) in &node.properties {
            match &***name {
                "repeat" => {
                    repeat = Some(knuffel::traits::DecodeScalar::decode(val, ctx)?);
                }
                "allow-inhibiting" => {
                    allow_inhibiting = knuffel::traits::DecodeScalar::decode(val, ctx)?;
                }
                name_str => {
                    ctx.emit_error(DecodeError::unexpected(
                        name,
                        "property",
                        format!("unexpected property `{}`", name_str.escape_default()),
                    ));
                }
            }
        }

        let mut children = node.children();

        // If the action is invalid but the key is fine, we still want to return something.
        // That way, the parent can handle the existence of duplicate keybinds,
        // even if their contents are not valid.
        let dummy = Self {
            key,
            action: MagnifierAction::ToggleMagnifier,
            repeat: None,
            allow_inhibiting: true,
        };

        if let Some(child) = children.next() {
            for unwanted_child in children {
                ctx.emit_error(DecodeError::unexpected(
                    unwanted_child,
                    "node",
                    "only one action is allowed per keybind",
                ));
            }
            match MagnifierAction::decode_node(child, ctx) {
                Ok(action) => Ok(Self {
                    key,
                    action,
                    repeat,
                    allow_inhibiting,
                }),
                Err(e) => {
                    ctx.emit_error(e);
                    Ok(dummy)
                }
            }
        } else {
            ctx.emit_error(DecodeError::missing(
                node,
                "expected an action for this keybind",
            ));
            Ok(dummy)
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Overview {
    pub zoom: f64,
    pub backdrop_color: Color,
    pub workspace_shadow: WorkspaceShadow,
}

impl Default for Overview {
    fn default() -> Self {
        Self {
            zoom: 0.5,
            backdrop_color: DEFAULT_BACKDROP_COLOR,
            workspace_shadow: WorkspaceShadow::default(),
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq)]
pub struct OverviewPart {
    #[knuffel(child, unwrap(argument))]
    pub zoom: Option<FloatOrInt<0, 1>>,
    #[knuffel(child)]
    pub backdrop_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_shadow: Option<WorkspaceShadowPart>,
}

impl MergeWith<OverviewPart> for Overview {
    fn merge_with(&mut self, part: &OverviewPart) {
        merge!((self, part), zoom, workspace_shadow);
        merge_clone!((self, part), backdrop_color);
    }
}

/// A tint drawn over the wallpaper behind the grid overview, below the windows.
///
/// The tint fades in together with the overview open animation. Enable it by
/// adding a `backdrop { ... }` block inside `grid-overview { ... }`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridBackdrop {
    pub off: bool,
    pub color: Color,
    /// Final tint opacity, from 0 (no dim) to 1 (opaque), scaled by the open animation.
    pub opacity: f64,
    /// Blur the backdrop behind the tint (hymission `backdrop_blur`).
    pub blur: bool,
}

impl Default for GridBackdrop {
    fn default() -> Self {
        Self {
            off: false,
            color: Color::from_array_unpremul([0., 0., 0., 1.]),
            opacity: 0.15,
            blur: false,
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq)]
pub struct GridBackdropPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child)]
    pub color: Option<Color>,
    #[knuffel(child, unwrap(argument))]
    pub opacity: Option<FloatOrInt<0, 1>>,
    #[knuffel(child, unwrap(argument))]
    pub blur: Option<bool>,
}

impl MergeWith<GridBackdropPart> for GridBackdrop {
    fn merge_with(&mut self, part: &GridBackdropPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }
        merge_clone!((self, part), color);
        merge!((self, part), opacity);
        if let Some(blur) = part.blur {
            self.blur = blur;
        }
    }
}

#[derive(Debug, Clone, PartialEq)]
pub struct GridOverview {
    pub gap: f64,
    pub padding: GridOverviewPadding,
    /// The smallest scale the grid shows windows at; below it, they overlap instead.
    pub min_scale: f64,
    /// The largest scale the grid shows windows at, from 0.001 to 1.
    pub max_scale: f64,
    /// On-screen width of the focus ring around the focused cell, in logical pixels.
    ///
    /// `None` keeps the width of the window's own focus ring. Either way, the width doesn't shrink
    /// with the cells.
    pub focus_ring_width: Option<f64>,
    pub focus_ring_transition: GridFocusRingTransition,
    pub focus_follows_mouse: Option<GridFocusFollowsMouse>,
    pub grid_all_monitors: bool,
    pub default_mod_action: bool,
    pub minimized_highlight: GridMinimizedHighlight,
    /// Optional wallpaper dim behind the grid overview.
    pub backdrop: Option<GridBackdrop>,
    /// Whether to draw a close button on grid overview previews.
    pub close_button_enabled: bool,
    /// Close button diameter in logical pixels, clamped to at least 8.
    pub close_button_size: f64,
    /// Extra inset applied to the close button position, in logical pixels.
    pub close_button_inset: f64,
    /// Idle fill color of the close button.
    pub close_button_color: Color,
    /// Fill color of the close button while hovered.
    pub close_button_hover_color: Color,
    /// Color of the "x" glyph inside the close button.
    pub close_button_glyph_color: Color,
    /// Whether pick labels and keyboard picking are enabled.
    pub pick_labels_enabled: bool,
    /// Whether to draw pick label chips (keyboard picking still works when off).
    pub pick_labels_show: bool,
    pub pick_labels_mode: PickLabelsMode,
    /// Activate the picked window right away instead of only selecting it.
    pub pick_labels_direct_activate: bool,
    /// Scale of the focused (selected) preview cell. 1 disables selected expansion.
    pub selected_expand_scale: f64,
    /// Scale of the hovered preview cell when focus-follows-mouse is off. 1 disables it.
    pub hover_expand_scale: f64,
    /// Duration of the hover/selected relayout animation in milliseconds.
    pub hover_relayout_duration: f64,
    pub hover_relayout_curve: HoverRelayoutCurve,
    /// Which layout engine to use for the grid overview.
    pub layout_engine: GridLayoutEngine,
    /// Natural layout: how much to enlarge windows shorter than the content area.
    pub small_window_boost: f64,
    /// Natural layout: minimum window length used for layout, in logical pixels.
    pub min_window_length: f64,
    /// Natural layout: minimum preview short edge, in logical pixels.
    pub min_preview_short_edge: f64,
    /// Natural layout: minimum preview scale before degrading.
    pub min_slot_scale: f64,
    /// Per-scope layout engine overrides (hymission layout_engine_all / _onlycurrentworkspace).
    pub layout_engine_all: Option<GridLayoutEngine>,
    pub layout_engine_onlycurrentworkspace: Option<GridLayoutEngine>,
    pub layout_engine_forceall: Option<GridLayoutEngine>,
    /// Natural layout spacing/padding overrides (fall back to `gap` / `padding`).
    pub column_spacing: Option<f64>,
    pub row_spacing: Option<f64>,
    pub outer_padding_left: Option<f64>,
    pub outer_padding_top: Option<f64>,
    pub outer_padding_right: Option<f64>,
    pub outer_padding_bottom: Option<f64>,
    /// Natural layout candidate weights (hymission layout_scale_weight / layout_space_weight).
    pub layout_scale_weight: f64,
    pub layout_space_weight: f64,
    /// Max preview scale override for the single-workspace overview scope
    /// (hymission `workspace_overview_max_preview_scale`).
    pub workspace_overview_max_preview_scale: Option<f64>,
    /// When true, the grid overview shows only the active workspace and displays a workspace strip.
    pub only_active_workspace: bool,
    pub workspace_strip_anchor: WorkspaceStripAnchor,
    pub workspace_strip_thickness: f64,
    pub workspace_strip_gap: f64,
    pub workspace_strip_background_color: Color,
    pub workspace_strip_inactive_color: Color,
    pub workspace_strip_active_color: Color,
    pub workspace_strip_empty_color: Color,
    pub workspace_strip_hover_tint_color: Color,
    pub workspace_strip_active_tint_color: Color,
    pub workspace_strip_inactive_tint_color: Color,
    pub workspace_strip_force_show: bool,
    pub workspace_strip_empty_mode: WorkspaceStripEmptyMode,
    /// Hide bars (layer surfaces with an exclusive zone) while the workspace strip is shown.
    pub hide_bar_when_strip: bool,
    pub hide_bar_animation: bool,
    pub hide_bar_animation_move_multiplier: f64,
    pub hide_bar_animation_scale_divisor: f64,
    pub hide_bar_animation_alpha_end: f64,
    /// Blur the bar while it hides (hymission `hide_bar_animation_blur`, default true).
    pub hide_bar_animation_blur: bool,
    /// Draw the hover outline and the selected window title (hymission `show_focus_indicator`).
    ///
    /// The selected outline is niri's own focus ring, so it always follows `focus-ring` config,
    /// per-window rules, gradients and transitions.
    pub show_focus_indicator: bool,
    /// Thickness of the hover outline. Its color follows the hovered window's focus-ring color.
    pub focus_hover_thickness: f64,
    /// Color of the title drawn above the selected preview.
    pub focus_title_color: Color,
    /// hymission toggle switch mode: the grid overview acts as an Alt-Tab switcher.
    pub toggle_switch_mode: bool,
    /// Auto-select the next window when the switch session opens.
    pub switch_toggle_auto_next: bool,
    /// Key whose release commits the switch session (keysym name, e.g. "Super_L").
    pub switch_release_key: String,
    /// Invert the vertical gesture direction (hymission `gesture_invert_vertical`).
    pub gesture_invert_vertical: bool,
    /// Closing the overview by gesture restores the focus from before opening
    /// (hymission `gesture_close_restores_focus`, default true).
    pub gesture_close_restores_focus: bool,
    /// In multi-workspace mode, order pick labels by recent use (hymission
    /// `multi_workspace_sort_recent_first`, default true).
    pub multi_workspace_sort_recent_first: bool,
}



/// How the focus ring goes from one grid cell to another.
///
/// Timing comes from `animations { focus-ring }`.
#[derive(knuffel::DecodeScalar, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GridFocusRingTransition {
    /// The ring appears on the new cell right away.
    None,
    /// The new cell's ring grows out from its edge while the old one shrinks back and fades.
    #[default]
    Grow,
    /// One ring slides from the old cell to the new one.
    Slide,
}

/// How pick labels map keys to previews.
#[derive(knuffel::DecodeScalar, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum PickLabelsMode {
    /// 1-9, then A1-A9, B1-B9, ...
    #[default]
    Sequential,
    /// Keys placed by keyboard geometry.
    Spatial,
}

/// How the workspace strip treats gaps between workspace indices.
#[derive(knuffel::DecodeScalar, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceStripEmptyMode {
    /// Only show workspaces that exist.
    #[default]
    Existing,
    /// Also show empty slots for missing workspace indices.
    Continuous,
}

/// Which layout engine the grid overview uses.
#[derive(knuffel::DecodeScalar, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum GridLayoutEngine {
    /// Uniform-scale rows/bands grid (niri's original layout).
    #[default]
    Grid,
    /// hymission-style natural layout: preserve relative positions and boost small windows.
    Natural,
}

/// Easing curve for the hover/selected preview relayout animation.
#[derive(knuffel::DecodeScalar, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum HoverRelayoutCurve {
    Linear,
    EaseOutQuad,
    #[default]
    EaseOutCubic,
    EaseOutExpo,
}

/// Edge of the output where the workspace strip sits when `only-active-workspace` is enabled.
#[derive(knuffel::DecodeScalar, Debug, Default, Clone, Copy, PartialEq, Eq)]
pub enum WorkspaceStripAnchor {
    #[default]
    Left,
    Right,
    Top,
}

/// Moving the mouse moves the grid focus to the cell under the pointer.
#[derive(knuffel::Decode, Debug, Clone, Copy, PartialEq)]
pub struct GridFocusFollowsMouse {
    /// How far the pointer has to move after the focus was last set some other way, in logical
    /// pixels, before the focus follows it.
    #[knuffel(property)]
    pub min_distance: Option<FloatOrInt<0, 65535>>,
}

impl GridFocusFollowsMouse {
    pub fn min_distance(&self) -> f64 {
        self.min_distance.map_or(8., |d| d.0)
    }
}

/// Highlight drawn behind the grid cell of a minimized window.
///
/// Minimized windows only exist in the Grid Overview, where they otherwise look exactly like
/// normal windows. The highlight extends past the cell on every side, so it reads as a colored
/// frame around the thumbnail without touching the window's own opacity.
///
/// Mirrors the recent-windows [`MruHighlight`](crate::recent_windows::MruHighlight), values
/// included.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridMinimizedHighlight {
    pub off: bool,
    pub color: Color,
    pub urgent_color: Color,
    /// How far the highlight extends past the cell, in logical pixels.
    pub padding: f64,
    /// Corner radius of the frame.
    ///
    /// `None` keeps the frame concentric with the window's rounded corners, like the focus ring.
    pub corner_radius: Option<f64>,
    /// Opacity of the dark layer over minimized thumbnails, from 0 (none) to 1.
    ///
    /// Unlike the frame, it sits on the thumbnail itself, so it stays visible under the focus
    /// ring, and it doesn't make the window see-through, which background effects like blur
    /// couldn't follow.
    pub dim: f64,
}

impl Default for GridMinimizedHighlight {
    fn default() -> Self {
        Self {
            off: false,
            // Recent-windows' grey, at 70% alpha so the frame blends into the backdrop.
            color: Color::from_rgba8_unpremul(153, 153, 153, 179),
            urgent_color: Color::new_unpremul(1., 0.6, 0.6, 1.),
            // Recent-windows uses 30, which is sized for full-screen previews. Grid cells sit a
            // `gap` apart (16 by default), so the frame has to stay inside half of that.
            padding: 6.,
            corner_radius: None,
            dim: 0.4,
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, Copy, PartialEq)]
pub struct GridMinimizedHighlightPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child)]
    pub color: Option<Color>,
    #[knuffel(child)]
    pub urgent_color: Option<Color>,
    #[knuffel(child, unwrap(argument))]
    pub padding: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub corner_radius: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub dim: Option<FloatOrInt<0, 1>>,
}

impl MergeWith<GridMinimizedHighlightPart> for GridMinimizedHighlight {
    fn merge_with(&mut self, part: &GridMinimizedHighlightPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }
        merge_clone!((self, part), color, urgent_color);
        merge!((self, part), padding, dim);
        if let Some(corner_radius) = part.corner_radius {
            self.corner_radius = Some(corner_radius.0);
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GridOverviewPadding {
    pub left: f64,
    pub right: f64,
    pub top: f64,
    pub bottom: f64,
}

impl GridOverviewPadding {
    pub fn uniform(value: f64) -> Self {
        Self {
            left: value,
            right: value,
            top: value,
            bottom: value,
        }
    }
}

impl Default for GridOverviewPadding {
    fn default() -> Self {
        Self::uniform(80.)
    }
}

impl Default for GridOverview {
    fn default() -> Self {
        Self {
            gap: 16.,
            padding: GridOverviewPadding::default(),
            min_scale: 0.08,
            max_scale: 1.,
            // The focus ring marks the focused cell; scaling it up would misrepresent the window's
            // size next to the others.
            focus_ring_width: None,
            focus_ring_transition: GridFocusRingTransition::default(),
            focus_follows_mouse: None,
            grid_all_monitors: true,
            default_mod_action: true,
            minimized_highlight: GridMinimizedHighlight::default(),
            backdrop: None,
            close_button_enabled: false,
            close_button_size: 18.,
            close_button_inset: 0.,
            close_button_color: Color::from_rgba8_unpremul(0x29, 0x29, 0x2e, 0xeb),
            close_button_hover_color: Color::from_rgba8_unpremul(0xf2, 0x4d, 0x47, 0xf2),
            close_button_glyph_color: Color::from_rgba8_unpremul(0xff, 0xff, 0xff, 0xfa),
            pick_labels_enabled: false,
            pick_labels_show: true,
            pick_labels_mode: PickLabelsMode::Sequential,
            pick_labels_direct_activate: false,
            selected_expand_scale: 1.18,
            hover_expand_scale: 1.18,
            hover_relayout_duration: 140.,
            hover_relayout_curve: HoverRelayoutCurve::EaseOutCubic,
            layout_engine: GridLayoutEngine::Grid,
            small_window_boost: 1.35,
            min_window_length: 120.,
            min_preview_short_edge: 32.,
            min_slot_scale: 0.10,
            layout_engine_all: None,
            layout_engine_onlycurrentworkspace: None,
            layout_engine_forceall: None,
            column_spacing: None,
            row_spacing: None,
            outer_padding_left: None,
            outer_padding_top: None,
            outer_padding_right: None,
            outer_padding_bottom: None,
            layout_scale_weight: 1.0,
            layout_space_weight: 0.10,
            workspace_overview_max_preview_scale: None,
            only_active_workspace: false,
            workspace_strip_anchor: WorkspaceStripAnchor::Left,
            workspace_strip_thickness: 160.,
            workspace_strip_gap: 24.,
            workspace_strip_background_color: Color::from_rgba8_unpremul(0x08, 0x12, 0x24, 0x3d),
            workspace_strip_inactive_color: Color::from_rgba8_unpremul(0x0d, 0x17, 0x26, 0x2e),
            workspace_strip_active_color: Color::from_rgba8_unpremul(0x1a, 0x2e, 0x52, 0x3d),
            workspace_strip_empty_color: Color::from_rgba8_unpremul(0x0f, 0x1a, 0x29, 0x2e),
            workspace_strip_hover_tint_color: Color::from_rgba8_unpremul(0xff, 0xff, 0xff, 0x0f),
            workspace_strip_active_tint_color: Color::from_rgba8_unpremul(0x57, 0x94, 0xf2, 0x1a),
            workspace_strip_inactive_tint_color: Color::from_rgba8_unpremul(0x00, 0x00, 0x00, 0x00),
            workspace_strip_force_show: false,
            workspace_strip_empty_mode: WorkspaceStripEmptyMode::Existing,
            hide_bar_when_strip: true,
            hide_bar_animation: true,
            hide_bar_animation_move_multiplier: 0.8,
            hide_bar_animation_scale_divisor: 1.1,
            hide_bar_animation_alpha_end: 0.0,
            hide_bar_animation_blur: true,
            show_focus_indicator: false,
            focus_hover_thickness: 2.0,
            focus_title_color: Color::from_rgba8_unpremul(0xff, 0xff, 0xff, 0xff),
            toggle_switch_mode: false,
            switch_toggle_auto_next: true,
            switch_release_key: "Super_L".to_owned(),
            gesture_invert_vertical: false,
            gesture_close_restores_focus: true,
            multi_workspace_sort_recent_first: true,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GridOverviewPaddingPart {
    Uniform(f64),
    Sides {
        left: Option<f64>,
        right: Option<f64>,
        top: Option<f64>,
        bottom: Option<f64>,
    },
}

impl GridOverviewPaddingPart {
    fn merge_into(&self, padding: &mut GridOverviewPadding) {
        match *self {
            Self::Uniform(value) => *padding = GridOverviewPadding::uniform(value),
            Self::Sides {
                left,
                right,
                top,
                bottom,
            } => {
                if let Some(left) = left {
                    padding.left = left;
                }
                if let Some(right) = right {
                    padding.right = right;
                }
                if let Some(top) = top {
                    padding.top = top;
                }
                if let Some(bottom) = bottom {
                    padding.bottom = bottom;
                }
            }
        }
    }
}

impl<S: knuffel::traits::ErrorSpan> knuffel::Decode<S> for GridOverviewPaddingPart {
    fn decode_node(
        node: &knuffel::ast::SpannedNode<S>,
        ctx: &mut knuffel::decode::Context<S>,
    ) -> Result<Self, knuffel::errors::DecodeError<S>> {
        let mut iter_args = node.arguments.iter();
        if let Some(val) = iter_args.next() {
            let value: FloatOrInt<0, { i32::MAX }> =
                knuffel::traits::DecodeScalar::decode(val, ctx)?;

            if let Some(val) = iter_args.next() {
                ctx.emit_error(knuffel::errors::DecodeError::unexpected(
                    &val.literal,
                    "argument",
                    "unexpected argument",
                ));
            }
            for child in node.children() {
                ctx.emit_error(knuffel::errors::DecodeError::unexpected(
                    child,
                    "node",
                    "no child nodes expected for `padding` with an argument",
                ));
            }
            for name in node.properties.keys() {
                ctx.emit_error(knuffel::errors::DecodeError::unexpected(
                    name,
                    "property",
                    "no properties expected for this node",
                ));
            }

            return Ok(Self::Uniform(value.0));
        }

        let mut left = None;
        let mut right = None;
        let mut top = None;
        let mut bottom = None;

        for child in node.children() {
            let value: FloatOrInt<0, { i32::MAX }> = match &**child.node_name {
                "left" | "right" | "top" | "bottom" => {
                    parse_arg_node(&child.node_name, child, ctx)?
                }
                name => {
                    ctx.emit_error(knuffel::errors::DecodeError::unexpected(
                        child,
                        "node",
                        format!("unknown padding property `{name}`"),
                    ));
                    continue;
                }
            };

            match &**child.node_name {
                "left" => left = Some(value.0),
                "right" => right = Some(value.0),
                "top" => top = Some(value.0),
                "bottom" => bottom = Some(value.0),
                _ => unreachable!(),
            }
        }

        for name in node.properties.keys() {
            ctx.emit_error(knuffel::errors::DecodeError::unexpected(
                name,
                "property",
                "no properties expected for this node",
            ));
        }

        Ok(Self::Sides {
            left,
            right,
            top,
            bottom,
        })
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct GridOverviewPart {
    #[knuffel(child, unwrap(argument))]
    pub gap: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child)]
    pub padding: Option<GridOverviewPaddingPart>,
    #[knuffel(child, unwrap(argument))]
    pub min_scale: Option<FloatOrInt<0, 1>>,
    #[knuffel(child, unwrap(argument))]
    pub max_scale: Option<FloatOrInt<0, 1>>,
    #[knuffel(child, unwrap(argument))]
    pub focus_ring_width: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub focus_ring_transition: Option<GridFocusRingTransition>,
    #[knuffel(child)]
    pub focus_follows_mouse: Option<GridFocusFollowsMouse>,
    #[knuffel(child, unwrap(argument))]
    pub grid_all_monitors: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub default_mod_action: Option<bool>,
    #[knuffel(child)]
    pub minimized_highlight: Option<GridMinimizedHighlightPart>,
    #[knuffel(child)]
    pub backdrop: Option<GridBackdropPart>,
    #[knuffel(child, unwrap(argument))]
    pub close_button_enabled: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub close_button_size: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub close_button_inset: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child)]
    pub close_button_color: Option<Color>,
    #[knuffel(child)]
    pub close_button_hover_color: Option<Color>,
    #[knuffel(child)]
    pub close_button_glyph_color: Option<Color>,
    #[knuffel(child, unwrap(argument))]
    pub pick_labels_enabled: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub pick_labels_show: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub pick_labels_mode: Option<PickLabelsMode>,
    #[knuffel(child, unwrap(argument))]
    pub pick_labels_direct_activate: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub selected_expand_scale: Option<FloatOrInt<1, 2>>,
    #[knuffel(child, unwrap(argument))]
    pub hover_expand_scale: Option<FloatOrInt<1, 2>>,
    #[knuffel(child, unwrap(argument))]
    pub hover_relayout_duration: Option<FloatOrInt<0, 2000>>,
    #[knuffel(child, unwrap(argument))]
    pub hover_relayout_curve: Option<HoverRelayoutCurve>,
    #[knuffel(child, unwrap(argument))]
    pub layout_engine: Option<GridLayoutEngine>,
    #[knuffel(child, unwrap(argument))]
    pub small_window_boost: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub min_window_length: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub min_preview_short_edge: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub min_slot_scale: Option<FloatOrInt<0, 1>>,
    #[knuffel(child, unwrap(argument))]
    pub layout_engine_all: Option<GridLayoutEngine>,
    #[knuffel(child, unwrap(argument))]
    pub layout_engine_onlycurrentworkspace: Option<GridLayoutEngine>,
    #[knuffel(child, unwrap(argument))]
    pub layout_engine_forceall: Option<GridLayoutEngine>,
    #[knuffel(child, unwrap(argument))]
    pub column_spacing: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub row_spacing: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub outer_padding_left: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub outer_padding_top: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub outer_padding_right: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub outer_padding_bottom: Option<FloatOrInt<0, { i32::MAX }>>,
    #[knuffel(child, unwrap(argument))]
    pub layout_scale_weight: Option<FloatOrInt<0, 100>>,
    #[knuffel(child, unwrap(argument))]
    pub layout_space_weight: Option<FloatOrInt<0, 100>>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_overview_max_preview_scale: Option<FloatOrInt<0, 4>>,
    #[knuffel(child, unwrap(argument))]
    pub only_active_workspace: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_strip_anchor: Option<WorkspaceStripAnchor>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_strip_thickness: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_strip_gap: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child)]
    pub workspace_strip_background_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_strip_inactive_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_strip_active_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_strip_empty_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_strip_hover_tint_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_strip_active_tint_color: Option<Color>,
    #[knuffel(child)]
    pub workspace_strip_inactive_tint_color: Option<Color>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_strip_force_show: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub workspace_strip_empty_mode: Option<WorkspaceStripEmptyMode>,
    #[knuffel(child, unwrap(argument))]
    pub hide_bar_when_strip: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub hide_bar_animation: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub show_focus_indicator: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub focus_hover_thickness: Option<FloatOrInt<0, 65535>>,
    #[knuffel(child)]
    pub focus_title_color: Option<Color>,
    #[knuffel(child, unwrap(argument))]
    pub toggle_switch_mode: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub switch_toggle_auto_next: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub switch_release_key: Option<String>,
    #[knuffel(child, unwrap(argument))]
    pub gesture_invert_vertical: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub gesture_close_restores_focus: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub multi_workspace_sort_recent_first: Option<bool>,
    #[knuffel(child, unwrap(argument))]
    pub hide_bar_animation_move_multiplier: Option<FloatOrInt<0, 2>>,
    #[knuffel(child, unwrap(argument))]
    pub hide_bar_animation_scale_divisor: Option<FloatOrInt<1, 100>>,
    #[knuffel(child, unwrap(argument))]
    pub hide_bar_animation_alpha_end: Option<FloatOrInt<0, 1>>,
    #[knuffel(child, unwrap(argument))]
    pub hide_bar_animation_blur: Option<bool>,
}


impl MergeWith<GridOverviewPart> for GridOverview {
    fn merge_with(&mut self, part: &GridOverviewPart) {
        if let Some(gap) = &part.gap {
            self.gap = gap.0;
        }
        if let Some(padding) = &part.padding {
            padding.merge_into(&mut self.padding);
        }
        if let Some(min_scale) = &part.min_scale {
            self.min_scale = min_scale.0;
        }
        if let Some(max_scale) = &part.max_scale {
            self.max_scale = max_scale.0;
        }
        if let Some(focus_ring_width) = &part.focus_ring_width {
            self.focus_ring_width = Some(focus_ring_width.0);
        }
        if let Some(focus_ring_transition) = part.focus_ring_transition {
            self.focus_ring_transition = focus_ring_transition;
        }
        if let Some(focus_follows_mouse) = part.focus_follows_mouse {
            self.focus_follows_mouse = Some(focus_follows_mouse);
        }
        if let Some(grid_all_monitors) = part.grid_all_monitors {
            self.grid_all_monitors = grid_all_monitors;
        }
        if let Some(default_mod_action) = part.default_mod_action {
            self.default_mod_action = default_mod_action;
        }
        merge!((self, part), minimized_highlight);
        if let Some(backdrop) = &part.backdrop {
            let mut bd = self.backdrop.unwrap_or_default();
            bd.merge_with(backdrop);
            self.backdrop = Some(bd);
        }
        if let Some(close_button_enabled) = part.close_button_enabled {
            self.close_button_enabled = close_button_enabled;
        }
        if let Some(close_button_size) = &part.close_button_size {
            self.close_button_size = close_button_size.0;
        }
        if let Some(close_button_inset) = &part.close_button_inset {
            self.close_button_inset = close_button_inset.0;
        }
        merge_clone!(
            (self, part),
            close_button_color,
            close_button_hover_color,
            close_button_glyph_color
        );
        if let Some(pick_labels_enabled) = part.pick_labels_enabled {
            self.pick_labels_enabled = pick_labels_enabled;
        }
        if let Some(pick_labels_show) = part.pick_labels_show {
            self.pick_labels_show = pick_labels_show;
        }
        if let Some(pick_labels_mode) = part.pick_labels_mode {
            self.pick_labels_mode = pick_labels_mode;
        }
        if let Some(pick_labels_direct_activate) = part.pick_labels_direct_activate {
            self.pick_labels_direct_activate = pick_labels_direct_activate;
        }
        if let Some(v) = &part.selected_expand_scale {
            self.selected_expand_scale = v.0;
        }
        if let Some(v) = &part.hover_expand_scale {
            self.hover_expand_scale = v.0;
        }
        if let Some(v) = &part.hover_relayout_duration {
            self.hover_relayout_duration = v.0;
        }
        if let Some(v) = part.hover_relayout_curve {
            self.hover_relayout_curve = v;
        }
        if let Some(v) = part.layout_engine {
            self.layout_engine = v;
        }
        if let Some(v) = &part.small_window_boost {
            self.small_window_boost = v.0;
        }
        if let Some(v) = &part.min_window_length {
            self.min_window_length = v.0;
        }
        if let Some(v) = &part.min_preview_short_edge {
            self.min_preview_short_edge = v.0;
        }
        if let Some(v) = &part.min_slot_scale {
            self.min_slot_scale = v.0;
        }
        if let Some(v) = &part.layout_engine_all {
            self.layout_engine_all = Some(*v);
        }
        if let Some(v) = &part.layout_engine_onlycurrentworkspace {
            self.layout_engine_onlycurrentworkspace = Some(*v);
        }
        if let Some(v) = &part.layout_engine_forceall {
            self.layout_engine_forceall = Some(*v);
        }
        if let Some(v) = &part.column_spacing {
            self.column_spacing = Some(v.0);
        }
        if let Some(v) = &part.row_spacing {
            self.row_spacing = Some(v.0);
        }
        if let Some(v) = &part.outer_padding_left {
            self.outer_padding_left = Some(v.0);
        }
        if let Some(v) = &part.outer_padding_top {
            self.outer_padding_top = Some(v.0);
        }
        if let Some(v) = &part.outer_padding_right {
            self.outer_padding_right = Some(v.0);
        }
        if let Some(v) = &part.outer_padding_bottom {
            self.outer_padding_bottom = Some(v.0);
        }
        if let Some(v) = &part.layout_scale_weight {
            self.layout_scale_weight = v.0;
        }
        if let Some(v) = &part.layout_space_weight {
            self.layout_space_weight = v.0;
        }
        if let Some(v) = &part.workspace_overview_max_preview_scale {
            self.workspace_overview_max_preview_scale = Some(v.0);
        }
        if let Some(only_active_workspace) = part.only_active_workspace {
            self.only_active_workspace = only_active_workspace;
        }
        if let Some(workspace_strip_anchor) = part.workspace_strip_anchor {
            self.workspace_strip_anchor = workspace_strip_anchor;
        }
        if let Some(workspace_strip_thickness) = &part.workspace_strip_thickness {
            self.workspace_strip_thickness = workspace_strip_thickness.0;
        }
        if let Some(workspace_strip_gap) = &part.workspace_strip_gap {
            self.workspace_strip_gap = workspace_strip_gap.0;
        }
        merge_clone!(
            (self, part),
            workspace_strip_background_color,
            workspace_strip_inactive_color,
            workspace_strip_active_color,
            workspace_strip_empty_color,
            workspace_strip_hover_tint_color,
            workspace_strip_active_tint_color,
            workspace_strip_inactive_tint_color
        );
        if let Some(workspace_strip_force_show) = part.workspace_strip_force_show {
            self.workspace_strip_force_show = workspace_strip_force_show;
        }
        if let Some(workspace_strip_empty_mode) = part.workspace_strip_empty_mode {
            self.workspace_strip_empty_mode = workspace_strip_empty_mode;
        }
        if let Some(hide_bar_when_strip) = part.hide_bar_when_strip {
            self.hide_bar_when_strip = hide_bar_when_strip;
        }
        if let Some(hide_bar_animation) = part.hide_bar_animation {
            self.hide_bar_animation = hide_bar_animation;
        }
        if let Some(v) = &part.hide_bar_animation_move_multiplier {
            self.hide_bar_animation_move_multiplier = v.0;
        }
        if let Some(v) = &part.hide_bar_animation_scale_divisor {
            self.hide_bar_animation_scale_divisor = v.0;
        }
        if let Some(v) = &part.hide_bar_animation_alpha_end {
            self.hide_bar_animation_alpha_end = v.0;
        }
        if let Some(v) = part.hide_bar_animation_blur {
            self.hide_bar_animation_blur = v;
        }
        if let Some(v) = part.show_focus_indicator {
            self.show_focus_indicator = v;
        }
        merge_clone!((self, part), focus_title_color, switch_release_key);
        if let Some(v) = part.toggle_switch_mode {
            self.toggle_switch_mode = v;
        }
        if let Some(v) = part.switch_toggle_auto_next {
            self.switch_toggle_auto_next = v;
        }
        if let Some(v) = part.gesture_invert_vertical {
            self.gesture_invert_vertical = v;
        }
        if let Some(v) = part.gesture_close_restores_focus {
            self.gesture_close_restores_focus = v;
        }
        if let Some(v) = part.multi_workspace_sort_recent_first {
            self.multi_workspace_sort_recent_first = v;
        }
        if let Some(v) = &part.focus_hover_thickness {
            self.focus_hover_thickness = v.0;
        }
    }
}

#[derive(knuffel::Decode, Debug, Default, Clone, PartialEq, Eq)]
pub struct Environment(#[knuffel(children)] pub Vec<EnvironmentVariable>);

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct EnvironmentVariable {
    #[knuffel(node_name)]
    pub name: String,
    #[knuffel(argument)]
    pub value: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct XwaylandSatellite {
    pub off: bool,
    pub path: String,
}

impl Default for XwaylandSatellite {
    fn default() -> Self {
        Self {
            off: false,
            path: String::from("xwayland-satellite"),
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct XwaylandSatellitePart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub path: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Agent {
    pub off: bool,
    /// Executable names of clients that don't see the agent seat, in addition to the built-in
    /// list of clients known to switch to the last seat they see.
    pub hide_seat_from: Vec<String>,
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq, Eq)]
pub struct AgentPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(arguments))]
    pub hide_seat_from: Option<Vec<String>>,
}

impl MergeWith<AgentPart> for Agent {
    fn merge_with(&mut self, part: &AgentPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        if let Some(names) = &part.hide_seat_from {
            self.hide_seat_from.extend(names.iter().cloned());
        }
    }
}

impl MergeWith<XwaylandSatellitePart> for XwaylandSatellite {
    fn merge_with(&mut self, part: &XwaylandSatellitePart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), path);
    }
}

/// Corner of the output to put the minimized-window strip in.
#[derive(knuffel::DecodeScalar, Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MinimizedPosition {
    TopLeft,
    TopRight,
    #[default]
    BottomLeft,
    BottomRight,
}

impl MinimizedPosition {
    pub fn is_top(self) -> bool {
        matches!(self, Self::TopLeft | Self::TopRight)
    }

    pub fn is_left(self) -> bool {
        matches!(self, Self::TopLeft | Self::BottomLeft)
    }
}

/// On-screen strip of minimized windows.
#[derive(Debug, Clone, PartialEq)]
pub struct MinimizedWindows {
    pub off: bool,
    pub position: MinimizedPosition,
    /// Length of the longer side of a thumbnail, in logical pixels.
    pub size: f64,
    /// Gap between thumbnails, and between the strip and the output edges.
    pub gaps: f64,
}

impl Default for MinimizedWindows {
    fn default() -> Self {
        Self {
            off: false,
            position: MinimizedPosition::BottomLeft,
            size: 96.,
            gaps: 8.,
        }
    }
}

#[derive(knuffel::Decode, Debug, Clone, PartialEq)]
pub struct MinimizedWindowsPart {
    #[knuffel(child)]
    pub off: bool,
    #[knuffel(child)]
    pub on: bool,
    #[knuffel(child, unwrap(argument))]
    pub position: Option<MinimizedPosition>,
    #[knuffel(child, unwrap(argument))]
    pub size: Option<FloatOrInt<16, 1024>>,
    #[knuffel(child, unwrap(argument))]
    pub gaps: Option<FloatOrInt<0, 256>>,
}

impl MergeWith<MinimizedWindowsPart> for MinimizedWindows {
    fn merge_with(&mut self, part: &MinimizedWindowsPart) {
        self.off |= part.off;
        if part.on {
            self.off = false;
        }

        merge_clone!((self, part), position);
        merge!((self, part), size, gaps);
    }
}
