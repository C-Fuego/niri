use std::cmp::min;
use std::iter::zip;
use std::rc::Rc;
use std::time::Duration;

use niri_config::{CornerRadius, LayoutPart, PickLabelsMode};
use smithay::backend::renderer::element::utils::{
    CropRenderElement, Relocate, RelocateRenderElement,
};
use smithay::backend::renderer::element::RenderElement;
use smithay::output::Output;
use smithay::utils::{Logical, Point, Rectangle, Size};

use super::grid_overview::GridDirection;
use super::insert_hint_element::{InsertHintElement, InsertHintRenderElement};
use super::scrolling::{Column, ColumnWidth};
use super::tile::Tile;
use super::workspace::{
    compute_working_area, GridRenderPass, OutputId, Workspace, WorkspaceAddWindowTarget,
    WorkspaceId, WorkspaceRenderElement,
};
use super::{compute_overview_zoom, ActivateWindow, HitType, LayoutElement, Options};
use crate::animation::{Animation, Clock};
use crate::input::swipe_tracker::SwipeTracker;
use crate::layout::tile::TileRenderElement;
use crate::layout::{LayoutElementRenderElement, RenderLayer};
use crate::niri_render_elements;
use crate::render_helpers::overview_rescale::OverviewRescaleRenderElement;
use crate::render_helpers::renderer::NiriRenderer;
use crate::render_helpers::shadow::ShadowRenderElement;
use crate::render_helpers::solid_color::SolidColorRenderElement;
use crate::render_helpers::texture::UniversalTextureRenderElement;
use crate::render_helpers::xray::XrayPos;
use crate::render_helpers::RenderCtx;
use crate::rubber_band::RubberBand;
use crate::utils::transaction::Transaction;
use crate::utils::{
    output_size, round_logical_in_physical, round_logical_in_physical_max1, ResizeEdge,
};

/// Amount of touchpad movement to scroll the height of one workspace.
const WORKSPACE_GESTURE_MOVEMENT: f64 = 300.;

const WORKSPACE_GESTURE_RUBBER_BAND: RubberBand = RubberBand {
    stiffness: 0.5,
    limit: 0.05,
};

/// Amount of DnD edge scrolling to scroll the height of one workspace.
///
/// This constant is tied to the default dnd-edge-workspace-switch max-speed setting.
const WORKSPACE_DND_EDGE_SCROLL_MOVEMENT: f64 = 1500.;

#[derive(Debug)]
pub struct Monitor<W: LayoutElement> {
    /// Output for this monitor.
    pub(super) output: Output,
    /// Cached name of the output.
    output_name: String,
    /// Latest known scale for this output.
    scale: smithay::output::Scale,
    /// Latest known size for this output.
    view_size: Size<f64, Logical>,
    /// Latest known working area for this output.
    ///
    /// Not rounded to physical pixels.
    // FIXME: since this is used for things like DnD scrolling edges in the overview, ideally this
    // should only consider overlay and top layer-shell surfaces. However, Smithay doesn't easily
    // let you do this at the moment.
    working_area: Rectangle<f64, Logical>,
    // Must always contain at least one.
    pub(super) workspaces: Vec<Workspace<W>>,
    /// Index of the currently active workspace.
    pub(super) active_workspace_idx: usize,
    /// ID of the previously active workspace.
    pub(super) previous_workspace_id: Option<WorkspaceId>,
    /// In-progress switch between workspaces.
    pub(super) workspace_switch: Option<WorkspaceSwitch>,
    /// Indication where an interactively-moved window is about to be placed.
    pub(super) insert_hint: Option<InsertHint>,
    /// Insert hint element for rendering.
    insert_hint_element: InsertHintElement,
    /// Location to render the insert hint element.
    insert_hint_render_loc: Option<InsertHintRenderLoc>,
    /// Whether the overview is open.
    pub(super) overview_open: bool,
    /// Progress of the overview zoom animation, 1 is fully in overview.
    overview_progress: Option<OverviewProgress>,
    /// Whether grid overview is enabled for this monitor.
    grid_overview_open: bool,
    /// Monitor-level visual progress of the grid overview (0 closed, 1 open).
    ///
    /// Independent of individual workspace grids so that opening the first window on an empty
    /// workspace does not drop the progress back to 0 (which would flash the bar back in).
    grid_overview_visual: Option<Animation>,
    /// Whether the grid overview search bar is active.
    grid_search_active: bool,
    /// Current grid search query (as typed).
    grid_search_query: String,
    /// Cursor position in `grid_search_query`, in bytes.
    grid_search_cursor: usize,
    /// Clock for driving animations.
    pub(super) clock: Clock,
    /// Configurable properties of the layout as received from the parent layout.
    pub(super) base_options: Rc<Options>,
    /// Configurable properties of the layout.
    pub(super) options: Rc<Options>,
    /// Layout config overrides for this monitor.
    layout_config: Option<niri_config::LayoutPart>,
}

#[derive(Debug)]
pub enum WorkspaceSwitch {
    Animation(Animation),
    Gesture(WorkspaceSwitchGesture),
}

#[derive(Debug)]
pub struct WorkspaceSwitchGesture {
    /// Index of the workspace where the gesture was started.
    center_idx: usize,
    /// Fractional workspace index where the gesture was started.
    ///
    /// Can differ from center_idx when starting a gesture in the middle between workspaces, for
    /// example by "catching" an animation.
    start_idx: f64,
    /// Current, fractional workspace index.
    pub(super) current_idx: f64,
    /// Animation for the extra offset to the current position.
    ///
    /// For example, if there's a workspace switch during a DnD scroll.
    animation: Option<Animation>,
    tracker: SwipeTracker,
    /// Whether the gesture is controlled by the touchpad.
    is_touchpad: bool,
    /// Whether the gesture is clamped to +-1 workspace around the center.
    is_clamped: bool,

    // If this gesture is for drag-and-drop scrolling, this is the last event's unadjusted
    // timestamp.
    dnd_last_event_time: Option<Duration>,
    // Time when the drag-and-drop scroll delta became non-zero, used for debouncing.
    //
    // If `None` then the scroll delta is currently zero.
    dnd_nonzero_start_time: Option<Duration>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertPosition {
    NewColumn(usize),
    InColumn(usize, usize),
    Floating,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(super) enum InsertWorkspace {
    Existing(WorkspaceId),
    NewAt(usize),
}

#[derive(Debug)]
pub(super) struct InsertHint {
    pub workspace: InsertWorkspace,
    pub position: InsertPosition,
    pub area: Option<Rectangle<f64, Logical>>,
    pub corner_radius: CornerRadius,
}

#[derive(Debug, Clone, Copy)]
struct InsertHintRenderLoc {
    workspace: InsertWorkspace,
    location: Point<f64, Logical>,
}

#[derive(Debug)]
pub(super) enum OverviewProgress {
    Animation(Animation),
    Value(f64),
}

/// Where to put a newly added window.
#[derive(Debug, Default, PartialEq, Eq)]
pub enum MonitorAddWindowTarget<'a, W: LayoutElement> {
    /// No particular preference.
    #[default]
    Auto,
    /// On this workspace.
    Workspace {
        /// Id of the target workspace.
        id: WorkspaceId,
        /// Override where the window will open as a new column.
        column_idx: Option<usize>,
    },
    /// Next to this existing window.
    NextTo(&'a W::Id),
}

impl<'a, W: LayoutElement> Copy for MonitorAddWindowTarget<'a, W> {}

impl<'a, W: LayoutElement> Clone for MonitorAddWindowTarget<'a, W> {
    fn clone(&self) -> Self {
        *self
    }
}

niri_render_elements! {
    MonitorInnerRenderElement<R> => {
        Workspace = CropRenderElement<WorkspaceRenderElement<R>>,
        InsertHint = CropRenderElement<InsertHintRenderElement>,
        UncroppedInsertHint = InsertHintRenderElement,
        Shadow = ShadowRenderElement,
        SolidColor = SolidColorRenderElement,
    }
}

pub type MonitorRenderElement<R> =
    RelocateRenderElement<OverviewRescaleRenderElement<MonitorInnerRenderElement<R>>>;

/// How much to hide exclusive-zone layer surfaces (bars) while the workspace strip is shown.
#[derive(Debug, Clone, Copy)]
pub struct StripBarHide {
    pub hiddenness: f64,
    pub alpha: f32,
    pub scale: f64,
    pub offset: Point<f64, Logical>,
    /// Blur strength 0..1 (hymission `hide_bar_animation_blur`).
    pub blur: f32,
}

impl WorkspaceSwitch {
    pub fn current_idx(&self) -> f64 {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.value(),
            WorkspaceSwitch::Gesture(gesture) => {
                gesture.current_idx + gesture.animation.as_ref().map_or(0., |anim| anim.value())
            }
        }
    }

    pub fn target_idx(&self) -> f64 {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.to(),
            WorkspaceSwitch::Gesture(gesture) => gesture.current_idx,
        }
    }

    pub fn offset(&mut self, delta: isize) {
        match self {
            WorkspaceSwitch::Animation(anim) => anim.offset(delta as f64),
            WorkspaceSwitch::Gesture(gesture) => {
                if delta >= 0 {
                    gesture.center_idx += delta as usize;
                } else {
                    gesture.center_idx -= (-delta) as usize;
                }
                gesture.start_idx += delta as f64;
                gesture.current_idx += delta as f64;
            }
        }
    }

    fn is_animation_ongoing(&self) -> bool {
        match self {
            WorkspaceSwitch::Animation(_) => true,
            WorkspaceSwitch::Gesture(gesture) => gesture.animation.is_some(),
        }
    }
}

impl WorkspaceSwitchGesture {
    fn min_max(&self, workspace_count: usize) -> (f64, f64) {
        if self.is_clamped {
            let min = self.center_idx.saturating_sub(1) as f64;
            let max = (self.center_idx + 1).min(workspace_count - 1) as f64;
            (min, max)
        } else {
            (0., (workspace_count - 1) as f64)
        }
    }

    fn animate_from(&mut self, from: f64, clock: Clock, config: niri_config::Animation) {
        let current = self.animation.as_ref().map_or(0., Animation::value);
        self.animation = Some(Animation::new(clock, from + current, 0., 0., config));
    }
}

impl InsertWorkspace {
    fn existing_id(self) -> Option<WorkspaceId> {
        match self {
            InsertWorkspace::Existing(id) => Some(id),
            InsertWorkspace::NewAt(_) => None,
        }
    }
}

impl OverviewProgress {
    pub fn value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.value(),
            OverviewProgress::Value(v) => *v,
        }
    }

    pub fn clamped_value(&self) -> f64 {
        match self {
            OverviewProgress::Animation(anim) => anim.clamped_value(),
            OverviewProgress::Value(v) => *v,
        }
    }
}

impl From<&super::OverviewProgress> for OverviewProgress {
    fn from(value: &super::OverviewProgress) -> Self {
        match value {
            super::OverviewProgress::Animation(anim) => Self::Animation(anim.clone()),
            super::OverviewProgress::Gesture(gesture) => Self::Value(gesture.value),
            super::OverviewProgress::Open => Self::Value(1.),
        }
    }
}

impl<W: LayoutElement> Monitor<W> {
    pub fn new(
        output: Output,
        mut workspaces: Vec<Workspace<W>>,
        ws_id_to_activate: Option<WorkspaceId>,
        clock: Clock,
        base_options: Rc<Options>,
        layout_config: Option<LayoutPart>,
    ) -> Self {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(layout_config.as_ref()));

        let scale = output.current_scale();
        let view_size = output_size(&output);
        let working_area = compute_working_area(&output);

        // Prepare the workspaces: set output, empty first, empty last.
        let mut active_workspace_idx = 0;

        for (idx, ws) in workspaces.iter_mut().enumerate() {
            assert!(ws.has_windows_or_name());

            ws.set_output(Some(output.clone()));
            ws.update_config(options.clone());
            // The grid starts closed on a new monitor.
            ws.close_grid_overview();

            if ws_id_to_activate.is_some_and(|id| ws.id() == id) {
                active_workspace_idx = idx;
            }
        }

        if options.layout.empty_workspace_above_first && !workspaces.is_empty() {
            let ws = Workspace::new(output.clone(), clock.clone(), options.clone());
            workspaces.insert(0, ws);
            active_workspace_idx += 1;
        }

        let ws = Workspace::new(output.clone(), clock.clone(), options.clone());
        workspaces.push(ws);

        Self {
            output_name: output.name(),
            output,
            scale,
            view_size,
            working_area,
            workspaces,
            active_workspace_idx,
            previous_workspace_id: None,
            insert_hint: None,
            insert_hint_element: InsertHintElement::new(options.layout.insert_hint),
            insert_hint_render_loc: None,
            overview_open: false,
            overview_progress: None,
            grid_overview_open: false,
            grid_overview_visual: None,
            grid_search_active: false,
            grid_search_query: String::new(),
            grid_search_cursor: 0,
            workspace_switch: None,
            clock,
            base_options,
            options,
            layout_config,
        }
    }

    pub fn into_workspaces(mut self) -> Vec<Workspace<W>> {
        self.workspaces.retain(|ws| ws.has_windows_or_name());

        for ws in &mut self.workspaces {
            ws.set_output(None);
            // Wherever the workspace ends up, it takes on that grid state.
            ws.close_grid_overview();
        }

        self.workspaces
    }

    pub fn output(&self) -> &Output {
        &self.output
    }

    pub fn output_name(&self) -> &String {
        &self.output_name
    }

    pub fn active_workspace_idx(&self) -> usize {
        self.active_workspace_idx
    }

    pub fn active_workspace_ref(&self) -> &Workspace<W> {
        &self.workspaces[self.active_workspace_idx]
    }

    pub fn find_named_workspace(&self, workspace_name: &str) -> Option<&Workspace<W>> {
        self.workspaces.iter().find(|ws| {
            ws.name
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
        })
    }

    pub fn find_named_workspace_index(&self, workspace_name: &str) -> Option<usize> {
        self.workspaces.iter().position(|ws| {
            ws.name
                .as_ref()
                .is_some_and(|name| name.eq_ignore_ascii_case(workspace_name))
        })
    }

    pub fn active_workspace(&mut self) -> &mut Workspace<W> {
        &mut self.workspaces[self.active_workspace_idx]
    }

    pub fn idx_of_ws(&self, id: WorkspaceId) -> Option<usize> {
        self.workspaces.iter().position(|ws| ws.id() == id)
    }

    pub fn has_ws(&self, id: WorkspaceId) -> bool {
        self.idx_of_ws(id).is_some()
    }

    pub fn windows(&self) -> impl Iterator<Item = &W> {
        self.workspaces.iter().flat_map(|ws| ws.windows())
    }

    pub fn has_window(&self, window: &W::Id) -> bool {
        self.windows().any(|win| win.id() == window)
    }

    pub fn add_workspace_at(&mut self, idx: usize) {
        let ws = Workspace::new(
            self.output.clone(),
            self.clock.clone(),
            self.options.clone(),
        );

        self.workspaces.insert(idx, ws);
        if idx <= self.active_workspace_idx {
            self.active_workspace_idx += 1;
        }

        if let Some(switch) = &mut self.workspace_switch {
            if idx as f64 <= switch.target_idx() {
                switch.offset(1);
            }
        }
    }

    /// Returns the index of an empty workspace at `idx` that a window can be put into.
    ///
    /// Adds a new workspace at `idx`, unless `idx` points at the top (with
    /// `empty_workspace_above_first`) or the bottom empty workspace, which are reused instead.
    pub fn add_or_reuse_empty_workspace_at(&mut self, idx: usize) -> usize {
        if self.options.layout.empty_workspace_above_first && idx == 0 {
            0
        } else if self.workspaces.len() - 1 <= idx {
            self.workspaces.len() - 1
        } else {
            self.add_workspace_at(idx);
            idx
        }
    }

    pub fn add_workspace_top(&mut self) {
        self.add_workspace_at(0);
    }

    pub fn add_workspace_bottom(&mut self) {
        self.add_workspace_at(self.workspaces.len());
    }

    pub fn activate_workspace(&mut self, idx: usize) {
        self.activate_workspace_with_anim_config(idx, None);
    }

    pub fn activate_workspace_with_anim_config(
        &mut self,
        idx: usize,
        config: Option<niri_config::Animation>,
    ) {
        // FIXME: also compute and use current velocity.
        let current_idx = self.workspace_render_idx();

        if self.active_workspace_idx != idx {
            self.previous_workspace_id = Some(self.workspaces[self.active_workspace_idx].id());
        }

        let prev_active_idx = self.active_workspace_idx;
        self.active_workspace_idx = idx;

        let config = config.unwrap_or(self.options.animations.workspace_switch.0);

        match &mut self.workspace_switch {
            // During a DnD scroll, we want to visually animate even if idx matches the active idx.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                gesture.center_idx = idx;

                // Adjust start_idx to make current_idx point at idx.
                let current_pos = gesture.current_idx - gesture.start_idx;
                gesture.start_idx = idx as f64 - current_pos;
                let prev_current_idx = gesture.current_idx;
                gesture.current_idx = idx as f64;

                let current_idx_delta = gesture.current_idx - prev_current_idx;
                gesture.animate_from(-current_idx_delta, self.clock.clone(), config);
            }
            _ => {
                // Don't animate if nothing changed.
                if prev_active_idx == idx {
                    return;
                }

                self.workspace_switch = Some(WorkspaceSwitch::Animation(Animation::new(
                    self.clock.clone(),
                    current_idx,
                    idx as f64,
                    0.,
                    config,
                )));
            }
        }
    }

    pub(super) fn resolve_add_window_target<'a>(
        &mut self,
        target: MonitorAddWindowTarget<'a, W>,
    ) -> (usize, WorkspaceAddWindowTarget<'a, W>) {
        match target {
            MonitorAddWindowTarget::Auto => {
                (self.active_workspace_idx, WorkspaceAddWindowTarget::Auto)
            }
            MonitorAddWindowTarget::Workspace { id, column_idx } => {
                let idx = self.idx_of_ws(id).unwrap();
                let target = if let Some(column_idx) = column_idx {
                    WorkspaceAddWindowTarget::NewColumnAt(column_idx)
                } else {
                    WorkspaceAddWindowTarget::Auto
                };
                (idx, target)
            }
            MonitorAddWindowTarget::NextTo(win_id) => {
                let idx = self
                    .workspaces
                    .iter_mut()
                    .position(|ws| ws.has_window(win_id))
                    .unwrap();
                (idx, WorkspaceAddWindowTarget::NextTo(win_id))
            }
        }
    }

    pub fn add_window(
        &mut self,
        window: W,
        target: MonitorAddWindowTarget<W>,
        activate: ActivateWindow,
        width: ColumnWidth,
        is_full_width: bool,
        is_floating: bool,
    ) {
        // Currently, everything a workspace sets on a Tile is the same across all workspaces of a
        // monitor. So we can use any workspace, not necessarily the exact target workspace.
        let tile = self.workspaces[0].make_tile(window);

        self.add_tile(
            tile,
            target,
            activate,
            true,
            width,
            is_full_width,
            is_floating,
            None,
        );
    }

    pub fn add_column(
        &mut self,
        mut workspace_idx: usize,
        column: Column<W>,
        activate: bool,
        anim: Option<niri_config::Animation>,
        preserve_move_animations: bool,
    ) {
        let workspace = &mut self.workspaces[workspace_idx];

        workspace.add_column(column, activate, anim);

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        if workspace_idx == self.workspaces.len() - 1 {
            self.add_workspace_bottom();
        }
        if self.options.layout.empty_workspace_above_first && workspace_idx == 0 {
            self.add_workspace_top();
            workspace_idx += 1;
        }

        self.open_grid_for_workspace_if_needed(workspace_idx);

        if activate {
            if let Some(id) = self.workspaces[workspace_idx]
                .active_window()
                .map(|window| window.id().clone())
            {
                if preserve_move_animations {
                    self.workspaces[workspace_idx]
                        .on_window_added_in_grid_preserving_move_animations(&id);
                } else {
                    self.workspaces[workspace_idx].on_window_added_in_grid(&id);
                }
            }
        }

        if activate {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn add_tile(
        &mut self,
        tile: Tile<W>,
        target: MonitorAddWindowTarget<W>,
        activate: ActivateWindow,
        // FIXME: Refactor ActivateWindow enum to make this better.
        allow_to_activate_workspace: bool,
        width: ColumnWidth,
        is_full_width: bool,
        is_floating: bool,
        anim: Option<niri_config::Animation>,
    ) {
        let (mut workspace_idx, target) = self.resolve_add_window_target(target);

        let workspace = &mut self.workspaces[workspace_idx];

        workspace.add_tile(
            tile,
            target,
            activate,
            width,
            is_full_width,
            is_floating,
            anim,
        );

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        if workspace_idx == self.workspaces.len() - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom();
        }

        if self.options.layout.empty_workspace_above_first && workspace_idx == 0 {
            self.add_workspace_top();
            workspace_idx += 1;
        }

        self.open_grid_for_workspace_if_needed(workspace_idx);

        if allow_to_activate_workspace && activate.map_smart(|| false) {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn add_tile_to_column(
        &mut self,
        workspace_idx: usize,
        column_idx: usize,
        tile_idx: Option<usize>,
        tile: Tile<W>,
        activate: bool,
        // FIXME: Refactor ActivateWindow enum to make this better.
        allow_to_activate_workspace: bool,
    ) {
        let workspace = &mut self.workspaces[workspace_idx];

        workspace.add_tile_to_column(column_idx, tile_idx, tile, activate);

        // After adding a new window, workspace becomes this output's own.
        if workspace.name().is_none() {
            workspace.original_outputs = vec![OutputId::new(&self.output)];
        }

        // Since we're adding window to an existing column, the workspace isn't empty, and
        // therefore cannot be the last one, so we never need to insert a new empty workspace.

        self.open_grid_for_workspace_if_needed(workspace_idx);

        if allow_to_activate_workspace && activate {
            self.activate_workspace(workspace_idx);
        }
    }

    pub fn clean_up_workspaces(&mut self) {
        assert!(self.workspace_switch.is_none());

        let range_start = if self.options.layout.empty_workspace_above_first {
            1
        } else {
            0
        };
        for idx in (range_start..self.workspaces.len() - 1).rev() {
            if self.active_workspace_idx == idx {
                continue;
            }

            if !self.workspaces[idx].has_windows_or_name() {
                self.workspaces.remove(idx);
                if self.active_workspace_idx > idx {
                    self.active_workspace_idx -= 1;
                }
            }
        }

        // Special case handling when empty_workspace_above_first is set and all workspaces
        // are empty.
        if self.options.layout.empty_workspace_above_first && self.workspaces.len() == 2 {
            assert!(!self.workspaces[0].has_windows_or_name());
            assert!(!self.workspaces[1].has_windows_or_name());
            self.workspaces.remove(1);
            self.active_workspace_idx = 0;
        }
    }

    pub fn unname_workspace(&mut self, id: WorkspaceId) -> bool {
        let Some(idx) = self.idx_of_ws(id) else {
            return false;
        };
        let ws = &mut self.workspaces[idx];

        ws.unname();

        if self.workspace_switch.is_none() {
            self.clean_up_workspaces();
        }

        true
    }

    pub fn remove_workspace_by_idx(&mut self, mut idx: usize) -> Workspace<W> {
        if idx == self.workspaces.len() - 1 {
            self.add_workspace_bottom();
        }
        if self.options.layout.empty_workspace_above_first && idx == 0 {
            self.add_workspace_top();
            idx += 1;
        }

        let mut ws = self.workspaces.remove(idx);
        ws.set_output(None);

        // For monitor current workspace removal, we focus previous rather than next (<= rather
        // than <). This is different from columns and tiles, but it lets move-workspace-to-monitor
        // back and forth to preserve position.
        if idx <= self.active_workspace_idx && self.active_workspace_idx > 0 {
            self.active_workspace_idx -= 1;
        }

        self.workspace_switch = None;
        self.clean_up_workspaces();

        ws
    }

    pub fn insert_workspace(&mut self, mut ws: Workspace<W>, mut idx: usize, activate: bool) {
        ws.set_output(Some(self.output.clone()));
        ws.update_config(self.options.clone());

        // Don't insert past the last empty workspace.
        if idx == self.workspaces.len() {
            idx -= 1;
        }
        if idx == 0 && self.options.layout.empty_workspace_above_first {
            // Insert a new empty workspace on top to prepare for insertion of new workspace.
            self.add_workspace_top();
            idx += 1;
        }

        self.workspaces.insert(idx, ws);

        self.sync_workspace_grid_overview(idx);

        if idx <= self.active_workspace_idx {
            self.active_workspace_idx += 1;
        }

        if activate {
            self.workspace_switch = None;
            self.activate_workspace(idx);
        }

        self.workspace_switch = None;
        self.clean_up_workspaces();
    }

    pub fn append_workspaces(&mut self, mut workspaces: Vec<Workspace<W>>) {
        if workspaces.is_empty() {
            return;
        }

        for ws in &mut workspaces {
            ws.set_output(Some(self.output.clone()));
            ws.update_config(self.options.clone());
        }

        let empty_was_focused = self.active_workspace_idx == self.workspaces.len() - 1;

        // Push the workspaces from the removed monitor in the end, right before the
        // last, empty, workspace.
        let empty = self.workspaces.remove(self.workspaces.len() - 1);
        let start = self.workspaces.len();
        self.workspaces.extend(workspaces);
        self.workspaces.push(empty);
        for idx in start..self.workspaces.len() - 1 {
            self.sync_workspace_grid_overview(idx);
        }

        // If empty_workspace_above_first is set and the first workspace is now no longer empty,
        // add a new empty workspace on top.
        if self.options.layout.empty_workspace_above_first
            && self.workspaces[0].has_windows_or_name()
        {
            self.add_workspace_top();
        }

        // If the empty workspace was focused on the primary monitor, keep it focused.
        if empty_was_focused {
            self.active_workspace_idx = self.workspaces.len() - 1;
        }

        // FIXME: if we're adding workspaces to currently invisible positions
        // (outside the workspace switch), we don't need to cancel it.
        self.workspace_switch = None;
        self.clean_up_workspaces();
    }

    pub fn move_down_or_to_workspace_down(&mut self) {
        if !self.active_workspace().move_down(true) {
            self.move_to_workspace_down(ActivateWindow::Smart);
        }
    }

    pub fn move_up_or_to_workspace_up(&mut self) {
        if !self.active_workspace().move_up(true) {
            self.move_to_workspace_up(ActivateWindow::Smart);
        }
    }

    pub fn focus_window_or_workspace_down(&mut self) {
        if self.active_workspace_ref().is_grid_overview_open() {
            if !self.active_workspace().grid_navigate(GridDirection::Down) {
                self.switch_workspace_down(true);
            }
        } else if self.active_workspace_ref().is_grid_overview_animation() {
            let moved = self.active_workspace().focus_down();
            self.active_workspace().sync_grid_focus_to_active_window();
            if !moved {
                self.switch_workspace_down(true);
            }
        } else if !self.active_workspace().focus_down() {
            self.switch_workspace_down(true);
        }
    }

    pub fn focus_window_or_workspace_up(&mut self) {
        if self.active_workspace_ref().is_grid_overview_open() {
            if !self.active_workspace().grid_navigate(GridDirection::Up) {
                self.switch_workspace_up(true);
            }
        } else if self.active_workspace_ref().is_grid_overview_animation() {
            let moved = self.active_workspace().focus_up();
            self.active_workspace().sync_grid_focus_to_active_window();
            if !moved {
                self.switch_workspace_up(true);
            }
        } else if !self.active_workspace().focus_up() {
            self.switch_workspace_up(true);
        }
    }

    pub fn move_to_workspace_up(&mut self, activate: ActivateWindow) -> bool {
        let new_idx = self.active_workspace_idx.saturating_sub(1);
        self.move_to_workspace(None, new_idx, activate)
    }

    pub fn move_to_workspace_down(&mut self, activate: ActivateWindow) -> bool {
        let new_idx = min(self.active_workspace_idx + 1, self.workspaces.len() - 1);
        self.move_to_workspace(None, new_idx, activate)
    }

    pub fn move_to_workspace(
        &mut self,
        window: Option<&W::Id>,
        idx: usize,
        activate: ActivateWindow,
    ) -> bool {
        let source_workspace_idx = if let Some(window) = window {
            self.workspaces
                .iter()
                .position(|ws| ws.has_window(window))
                .unwrap()
        } else {
            self.active_workspace_idx
        };
        let source_id = self.workspaces[source_workspace_idx].id();

        let new_idx = min(idx, self.workspaces.len() - 1);
        if new_idx == source_workspace_idx {
            return false;
        }
        let new_id = self.workspaces[new_idx].id();

        let activate = activate.map_smart(|| {
            window.is_none_or(|win| self.active_window().map(|win| win.id()) == Some(win))
        });

        let workspace = &mut self.workspaces[source_workspace_idx];
        let Some(window) = window.or_else(|| workspace.active_window().map(|win| win.id())) else {
            return false;
        };
        let window = window.clone();

        let mut old_render_pos = workspace
            .tiles_with_render_positions()
            .find_map(|(tile, offset, _visible)| (tile.window().id() == &window).then_some(offset))
            .unwrap();

        // Moving out of the grid overview: the window visually sits in a scaled-down grid cell, so
        // the fly-in animation should start from that cell's position and scale rather than its
        // tiling position at full size.
        let grid_start = if workspace.is_grid_overview_open() {
            workspace
                .grid_window_visual_transform(&window)
                .map(|(pos, scale)| {
                    old_render_pos = pos;
                    scale
                })
        } else {
            None
        };

        let transaction = Transaction::new();
        let removed = workspace.remove_tile(&window, transaction);

        // If the view is following the tile, match the animation.
        let config = if activate {
            self.options.animations.workspace_switch.0
        } else {
            self.options.animations.window_movement.0
        };

        self.add_tile(
            removed.tile,
            MonitorAddWindowTarget::Workspace {
                id: new_id,
                column_idx: None,
            },
            if activate {
                ActivateWindow::Yes
            } else {
                ActivateWindow::No
            },
            true,
            removed.width,
            removed.is_full_width,
            removed.is_floating,
            Some(config),
        );

        if self.workspace_switch.is_none() {
            self.clean_up_workspaces();
        }

        let new_idx = self.idx_of_ws(new_id).unwrap();

        // Animate vertical movement between workspaces.
        //
        // Recompute the source idx in case some workspace was removed during clean-up. If the
        // source workspace itself was removed, don't bother animating this since the removal is
        // instant anyway.
        if let Some(source_workspace_idx) = self.idx_of_ws(source_id) {
            old_render_pos.y +=
                self.workspace_size_with_gap(1.).h * (source_workspace_idx as f64 - new_idx as f64);
        }

        if let Some(start_scale) = grid_start {
            // The source workspace shows the grid overview, so the window's visual cell is a
            // scaled-down grid entry. Animate it flying from that cell into its new grid cell.
            //
            // In grid mode every workspace on the monitor shows the grid, so the destination
            // workspace animates the window inside its own grid via a window transition start
            // (like the drag-into-grid animation) instead of the tile movement animation.
            if self.workspaces[new_idx].is_grid_overview_open() {
                self.workspaces[new_idx]
                    .on_window_added_in_grid_preserving_move_animations(&window);
                self.workspaces[new_idx].set_grid_window_transition_start(
                    &window,
                    old_render_pos,
                    start_scale,
                    config,
                );
            } else {
                let (tile, new_render_pos) = self.workspaces[new_idx]
                    .tiles_with_render_positions_mut(false)
                    .find(|(tile, _)| tile.window().id() == &window)
                    .unwrap();
                tile.animate_move_from_with_config(old_render_pos - new_render_pos, config);
                tile.set_anim_y_between_workspaces();
            }
        } else {
            let (tile, new_render_pos) = self.workspaces[new_idx]
                .tiles_with_render_positions_mut(false)
                .find(|(tile, _)| tile.window().id() == &window)
                .unwrap();
            tile.animate_move_from_with_config(old_render_pos - new_render_pos, config);
            tile.set_anim_y_between_workspaces();
        }

        true
    }

    pub fn move_column_to_workspace_up(&mut self, activate: bool) -> bool {
        let new_idx = self.active_workspace_idx.saturating_sub(1);
        self.move_column_to_workspace(new_idx, activate)
    }

    pub fn move_column_to_workspace_down(&mut self, activate: bool) -> bool {
        let new_idx = min(self.active_workspace_idx + 1, self.workspaces.len() - 1);
        self.move_column_to_workspace(new_idx, activate)
    }

    pub fn move_column_to_workspace(&mut self, idx: usize, activate: bool) -> bool {
        let source_workspace_idx = self.active_workspace_idx;

        let new_idx = min(idx, self.workspaces.len() - 1);
        if new_idx == source_workspace_idx {
            return false;
        }

        let workspace = &mut self.workspaces[source_workspace_idx];
        if workspace.floating_is_active() {
            let activate = if activate {
                ActivateWindow::Smart
            } else {
                ActivateWindow::No
            };
            return self.move_to_workspace(None, idx, activate);
        }

        let Some(id) = workspace.scrolling().active_column().map(Column::id) else {
            return false;
        };
        let mut old_render_pos = workspace
            .scrolling()
            .columns_with_render_positions()
            .find_map(|(col, pos)| (col.id() == id).then_some(pos))
            .unwrap();

        // Moving out of the grid overview: capture each window's grid cell position and scale so
        // that the destination grid can animate the column's windows flying from their source
        // cells into their new cells.
        let grid_starts = if workspace.is_grid_overview_open() {
            let starts: Vec<_> = workspace
                .scrolling()
                .columns()
                .find(|col| col.id() == id)
                .map(|col| {
                    col.tiles()
                        .filter_map(|(tile, _)| {
                            let window_id = tile.window().id().clone();
                            workspace
                                .grid_window_visual_transform(&window_id)
                                .map(|(pos, scale)| (window_id, pos, scale))
                        })
                        .collect()
                })
                .unwrap_or_default();
            (!starts.is_empty()).then_some(starts)
        } else {
            None
        };

        // The active column may be a placeholder (all its windows minimized), which
        // remove_active_column() refuses to remove; there is nothing to move then.
        let Some(column) = workspace.remove_active_column() else {
            return false;
        };

        // Animate vertical movement between workspaces.
        let gap_offset =
            self.workspace_size_with_gap(1.).h * (source_workspace_idx as f64 - new_idx as f64);
        old_render_pos.y += gap_offset;

        // If the view is following the column, match the animation.
        let config = if activate {
            self.options.animations.workspace_switch.0
        } else {
            self.options.animations.window_movement.0
        };

        let new_id = self.workspaces[new_idx].id();
        self.add_column(new_idx, column, activate, Some(config), true);

        let new_idx = self.idx_of_ws(new_id).unwrap();

        if let Some(starts) = grid_starts {
            if self.workspaces[new_idx].is_grid_overview_open() {
                // The destination grid animates the fly-in for each window of the column.
                if let Some((first_id, _, _)) = starts.first() {
                    self.workspaces[new_idx]
                        .on_window_added_in_grid_preserving_move_animations(first_id);
                }
                for (window_id, mut pos, scale) in starts {
                    pos.y += gap_offset;
                    self.workspaces[new_idx].set_grid_window_transition_start(
                        &window_id,
                        pos,
                        scale,
                        config.clone(),
                    );
                }
            } else {
                let (column, new_render_pos) = self.workspaces[new_idx]
                    .scrolling_mut()
                    .columns_with_render_positions_mut()
                    .find(|(col, _pos)| col.id() == id)
                    .unwrap();
                column.animate_move_from_with_config(old_render_pos - new_render_pos, config);
                column.set_anim_y_between_workspaces();
            }
        } else {
            let (column, new_render_pos) = self.workspaces[new_idx]
                .scrolling_mut()
                .columns_with_render_positions_mut()
                .find(|(col, _pos)| col.id() == id)
                .unwrap();
            column.animate_move_from_with_config(old_render_pos - new_render_pos, config);
            column.set_anim_y_between_workspaces();
        }

        true
    }

    /// Activates a workspace, skipping the workspace switch animation if `animate` is `false`.
    fn activate_workspace_maybe_animated(&mut self, idx: usize, animate: bool) {
        let config = (!animate).then(|| niri_config::Animation {
            off: true,
            ..self.options.animations.workspace_switch.0
        });
        self.activate_workspace_with_anim_config(idx, config);
    }

    pub fn switch_workspace_up(&mut self, animate: bool) {
        let new_idx = match &self.workspace_switch {
            // During a DnD scroll, select the prev apparent workspace.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                let current = gesture.current_idx;
                let new = current.ceil() - 1.;
                new.clamp(0., (self.workspaces.len() - 1) as f64) as usize
            }
            _ => self.active_workspace_idx.saturating_sub(1),
        };

        self.activate_workspace_maybe_animated(new_idx, animate);
    }

    pub fn switch_workspace_down(&mut self, animate: bool) {
        let new_idx = match &self.workspace_switch {
            // During a DnD scroll, select the next apparent workspace.
            Some(WorkspaceSwitch::Gesture(gesture)) if gesture.dnd_last_event_time.is_some() => {
                let current = gesture.current_idx;
                let new = current.floor() + 1.;
                new.clamp(0., (self.workspaces.len() - 1) as f64) as usize
            }
            _ => min(self.active_workspace_idx + 1, self.workspaces.len() - 1),
        };

        self.activate_workspace_maybe_animated(new_idx, animate);
    }

    fn previous_workspace_idx(&self) -> Option<usize> {
        let id = self.previous_workspace_id?;
        self.idx_of_ws(id)
    }

    pub fn switch_workspace(&mut self, idx: usize, animate: bool) {
        self.activate_workspace_maybe_animated(min(idx, self.workspaces.len() - 1), animate);
    }

    pub fn switch_workspace_auto_back_and_forth(&mut self, idx: usize, animate: bool) {
        let idx = min(idx, self.workspaces.len() - 1);

        if idx == self.active_workspace_idx {
            if let Some(prev_idx) = self.previous_workspace_idx() {
                self.switch_workspace(prev_idx, animate);
            }
        } else {
            self.switch_workspace(idx, animate);
        }
    }

    pub fn switch_workspace_previous(&mut self, animate: bool) {
        if let Some(idx) = self.previous_workspace_idx() {
            self.switch_workspace(idx, animate);
        }
    }

    pub fn active_window(&self) -> Option<&W> {
        self.active_workspace_ref().active_window()
    }

    pub fn advance_animations(&mut self) {
        match &mut self.workspace_switch {
            Some(WorkspaceSwitch::Animation(anim)) => {
                if anim.is_done() {
                    self.workspace_switch = None;
                    self.clean_up_workspaces();
                }
            }
            Some(WorkspaceSwitch::Gesture(gesture)) => {
                // Make sure the last event time doesn't go too much out of date (for
                // monitors not under cursor), causing sudden jumps.
                //
                // This happens after any dnd_scroll_gesture_scroll() calls (in
                // Layout::advance_animations()), so it doesn't mess up the time delta there.
                if let Some(last_time) = &mut gesture.dnd_last_event_time {
                    let now = self.clock.now_unadjusted();
                    if *last_time != now {
                        *last_time = now;

                        // If last_time was already == now, then dnd_scroll_gesture_scroll() must've
                        // updated the gesture already. Therefore, when this code runs, the pointer
                        // must be outside the DnD scrolling zone.
                        gesture.dnd_nonzero_start_time = None;
                    }
                }

                if let Some(anim) = &mut gesture.animation {
                    if anim.is_done() {
                        gesture.animation = None;
                    }
                }
            }
            None => (),
        }

        if let Some(anim) = &self.grid_overview_visual {
            if anim.is_done() && !self.grid_overview_open {
                self.grid_overview_visual = None;
            }
        }

        for ws in &mut self.workspaces {
            ws.advance_animations();
        }
    }

    pub(super) fn are_animations_ongoing(&self) -> bool {
        self.workspace_switch
            .as_ref()
            .is_some_and(|s| s.is_animation_ongoing())
            || self
                .grid_overview_visual
                .as_ref()
                .is_some_and(|a| !a.is_done())
            || self.workspaces.iter().any(|ws| ws.are_animations_ongoing())
    }

    pub fn are_transitions_ongoing(&self) -> bool {
        self.workspace_switch.is_some()
            || self
                .workspaces
                .iter()
                .any(|ws| ws.are_transitions_ongoing())
    }

    pub fn update_render_elements(&mut self, is_active: bool) {
        let mut insert_hint_ws_geo = None;
        let insert_hint_ws_id = self
            .insert_hint
            .as_ref()
            .and_then(|hint| hint.workspace.existing_id());

        for ws in &mut self.workspaces {
            ws.update_render_elements(is_active, RenderLayer::MovingBetweenWorkspaces);
        }

        for (ws, geo) in self.workspaces_with_render_geo_mut(true) {
            ws.update_render_elements(is_active, RenderLayer::Normal);

            if Some(ws.id()) == insert_hint_ws_id {
                insert_hint_ws_geo = Some(geo);
            }
        }

        self.insert_hint_render_loc = None;
        if let Some(hint) = &self.insert_hint {
            match hint.workspace {
                InsertWorkspace::Existing(ws_id) => {
                    if let Some(idx) = self.idx_of_ws(ws_id) {
                        let ws = &self.workspaces[idx];
                        if let Some(mut area) =
                            hint.area.or_else(|| ws.insert_hint_area(hint.position))
                        {
                            let scale = ws.scale().fractional_scale();
                            let view_size = ws.view_size();

                            // Make sure the hint is at least partially visible.
                            if matches!(hint.position, InsertPosition::NewColumn(_)) {
                                let zoom = self.overview_zoom();
                                let geo = insert_hint_ws_geo.unwrap();
                                let geo = geo.downscale(zoom);

                                area.loc.x = area.loc.x.max(-geo.loc.x - area.size.w / 2.);
                                area.loc.x =
                                    area.loc.x.min(geo.loc.x + geo.size.w - area.size.w / 2.);
                            }

                            // Round to physical pixels.
                            area = area.to_physical_precise_round(scale).to_logical(scale);

                            let view_rect = Rectangle::new(area.loc.upscale(-1.), view_size);
                            self.insert_hint_element.update_render_elements(
                                area.size,
                                view_rect,
                                hint.corner_radius,
                                scale,
                            );
                            self.insert_hint_render_loc = Some(InsertHintRenderLoc {
                                workspace: hint.workspace,
                                location: area.loc,
                            });
                        }
                    } else {
                        error!("insert hint workspace missing from monitor");
                    }
                }
                InsertWorkspace::NewAt(ws_idx) => {
                    let scale = self.scale.fractional_scale();
                    let zoom = self.overview_zoom();
                    let gap = self.workspace_gap(zoom);

                    let hint_gap = round_logical_in_physical(scale, gap * 0.1);
                    let hint_height = gap - hint_gap * 2.;

                    let next_ws_geo = self.workspaces_render_geo().nth(ws_idx).unwrap();
                    let hint_width = round_logical_in_physical(scale, next_ws_geo.size.w * 0.75);
                    let hint_x =
                        round_logical_in_physical(scale, (next_ws_geo.size.w - hint_width) / 2.);

                    let hint_loc_diff = Point::from((-hint_x, hint_height + hint_gap));
                    let hint_loc = next_ws_geo.loc - hint_loc_diff;
                    let hint_size = Size::from((hint_width, hint_height));

                    // Sometimes the hint ends up 1 px wider than necessary and/or 1 px
                    // narrower than necessary. The values here seem correct. Might have to do with
                    // how zooming out currently doesn't round to output scale properly.

                    // Compute view rect as if we're above the next workspace (rather than below
                    // the previous one).
                    let view_rect = Rectangle::new(hint_loc_diff, next_ws_geo.size);

                    self.insert_hint_element.update_render_elements(
                        hint_size,
                        view_rect,
                        CornerRadius::default(),
                        scale,
                    );
                    self.insert_hint_render_loc = Some(InsertHintRenderLoc {
                        workspace: hint.workspace,
                        location: hint_loc,
                    });
                }
            }
        }
    }

    pub fn update_config(&mut self, base_options: Rc<Options>) {
        let options =
            Rc::new(Options::clone(&base_options).with_merged_layout(self.layout_config.as_ref()));

        if self.options.layout.empty_workspace_above_first
            != options.layout.empty_workspace_above_first
            && self.workspaces.len() > 1
        {
            if options.layout.empty_workspace_above_first {
                self.add_workspace_top();
            } else if self.workspace_switch.is_none() && self.active_workspace_idx != 0 {
                self.workspaces.remove(0);
                self.active_workspace_idx = self.active_workspace_idx.saturating_sub(1);
            }
        }

        for ws in &mut self.workspaces {
            ws.update_config(options.clone());
        }

        self.insert_hint_element
            .update_config(options.layout.insert_hint);

        self.base_options = base_options;
        self.options = options;
    }

    pub fn update_layout_config(&mut self, layout_config: Option<niri_config::LayoutPart>) -> bool {
        if self.layout_config == layout_config {
            return false;
        }

        self.layout_config = layout_config;
        self.update_config(self.base_options.clone());

        true
    }

    pub fn update_shaders(&mut self) {
        for ws in &mut self.workspaces {
            ws.update_shaders();
        }

        self.insert_hint_element.update_shaders();
    }

    pub fn update_output_size(&mut self) {
        self.scale = self.output.current_scale();
        self.view_size = output_size(&self.output);
        self.working_area = compute_working_area(&self.output);

        for ws in &mut self.workspaces {
            ws.update_output_size();
        }
    }

    pub fn move_workspace_down(&mut self) {
        let mut new_idx = min(self.active_workspace_idx + 1, self.workspaces.len() - 1);
        if new_idx == self.active_workspace_idx {
            return;
        }

        self.workspaces.swap(self.active_workspace_idx, new_idx);

        if new_idx == self.workspaces.len() - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom();
        }

        if self.options.layout.empty_workspace_above_first && self.active_workspace_idx == 0 {
            self.add_workspace_top();
            new_idx += 1;
        }

        let previous_workspace_id = self.previous_workspace_id;
        self.activate_workspace(new_idx);
        self.workspace_switch = None;
        self.previous_workspace_id = previous_workspace_id;

        self.clean_up_workspaces();
    }

    pub fn move_workspace_up(&mut self) {
        let mut new_idx = self.active_workspace_idx.saturating_sub(1);
        if new_idx == self.active_workspace_idx {
            return;
        }

        self.workspaces.swap(self.active_workspace_idx, new_idx);

        if self.active_workspace_idx == self.workspaces.len() - 1 {
            // Insert a new empty workspace.
            self.add_workspace_bottom();
        }

        if self.options.layout.empty_workspace_above_first && new_idx == 0 {
            self.add_workspace_top();
            new_idx += 1;
        }

        let previous_workspace_id = self.previous_workspace_id;
        self.activate_workspace(new_idx);
        self.workspace_switch = None;
        self.previous_workspace_id = previous_workspace_id;

        self.clean_up_workspaces();
    }

    pub fn move_workspace_to_idx(&mut self, old_idx: usize, new_idx: usize) {
        if self.workspaces.len() <= old_idx {
            return;
        }

        let mut new_idx = new_idx.clamp(0, self.workspaces.len() - 1);
        if old_idx == new_idx {
            return;
        }

        let ws = self.workspaces.remove(old_idx);
        self.workspaces.insert(new_idx, ws);

        if new_idx > old_idx {
            if new_idx == self.workspaces.len() - 1 {
                // Insert a new empty workspace.
                self.add_workspace_bottom();
            }

            if self.options.layout.empty_workspace_above_first && old_idx == 0 {
                self.add_workspace_top();
                new_idx += 1;
            }
        } else {
            if old_idx == self.workspaces.len() - 1 {
                // Insert a new empty workspace.
                self.add_workspace_bottom();
            }

            if self.options.layout.empty_workspace_above_first && new_idx == 0 {
                self.add_workspace_top();
                new_idx += 1;
            }
        }

        // Only refocus the workspace if it was already focused
        if self.active_workspace_idx == old_idx {
            self.active_workspace_idx = new_idx;
        // If the workspace order was switched so that the current workspace moved down the
        // workspace stack, focus correctly
        } else if new_idx <= self.active_workspace_idx && old_idx > self.active_workspace_idx {
            self.active_workspace_idx += 1;
        } else if new_idx >= self.active_workspace_idx && old_idx < self.active_workspace_idx {
            self.active_workspace_idx = self.active_workspace_idx.saturating_sub(1);
        }

        self.workspace_switch = None;

        self.clean_up_workspaces();
    }

    /// Returns the geometry of the active window relative to and clamped to the output.
    ///
    /// During animations, assumes the final view position.
    pub fn active_window_visual_rectangle(&self) -> Option<Rectangle<f64, Logical>> {
        if self.overview_open {
            return None;
        }

        self.active_workspace_ref().active_window_visual_rectangle()
    }

    /// Returns the geometry of the window matching id relative to and clamped to the view.
    ///
    /// During animations, assumes the final view position.
    pub fn window_visual_rectangle(&self, id: &W::Id) -> Option<Rectangle<f64, Logical>> {
        if self.overview_open {
            return None;
        }

        self.workspaces
            .iter()
            .find_map(|ws| ws.window_visual_rectangle(id))
    }

    fn workspace_size(&self, zoom: f64) -> Size<f64, Logical> {
        let ws_size = self.view_size.upscale(zoom);
        let scale = self.scale.fractional_scale();
        ws_size.to_physical_precise_ceil(scale).to_logical(scale)
    }

    fn workspace_gap(&self, zoom: f64) -> f64 {
        let scale = self.scale.fractional_scale();
        let gap = self.view_size.h * 0.1 * zoom;
        round_logical_in_physical_max1(scale, gap)
    }

    fn workspace_size_with_gap(&self, zoom: f64) -> Size<f64, Logical> {
        let gap = self.workspace_gap(zoom);
        self.workspace_size(zoom) + Size::from((0., gap))
    }

    pub fn overview_zoom(&self) -> f64 {
        let progress = self.overview_progress.as_ref().map(|p| p.value());
        compute_overview_zoom(&self.options, progress)
    }

    /// The grid overview opening progress across this monitor's workspaces, 0 (closed) to 1.
    pub fn grid_overview_progress(&self) -> f64 {
        self.workspaces
            .iter()
            .filter_map(|ws| ws.grid_overview_progress())
            .fold(0.0_f64, f64::max)
    }

    /// Visual progress of the grid overview (0 closed, 1 open).
    ///
    /// Uses the monitor-level open/close animation so it stays at 1 while the overview is open,
    /// even when no workspace has a grid (empty strip-only state) or a new workspace grid starts
    /// its own opening animation.
    pub fn grid_overview_visual_progress(&self) -> f64 {
        if let Some(anim) = &self.grid_overview_visual {
            return anim.value().clamp(0., 1.);
        }
        if self.grid_overview_open {
            1.
        } else {
            0.
        }
    }

    /// Backdrop tint (rgb, alpha) for the grid overview, if enabled and opening.
    pub fn grid_backdrop_dim(&self) -> Option<([f32; 3], f32)> {
        let bd = self.options.grid_overview.backdrop?;
        if bd.off {
            return None;
        }
        let progress = self.grid_overview_visual_progress();
        if progress <= 0.0 {
            return None;
        }
        let alpha = (bd.opacity * progress).clamp(0.0, 1.0) as f32;
        if alpha <= 0.0 {
            return None;
        }
        let [r, g, b, _a] = bd.color.to_array_unpremul();
        Some(([r, g, b], alpha))
    }

    /// Backdrop blur alpha (0..1) for the grid overview, if enabled and opening.
    pub fn grid_backdrop_blur(&self) -> Option<f32> {
        let bd = self.options.grid_overview.backdrop?;
        if bd.off || !bd.blur {
            return None;
        }
        let progress = self.grid_overview_visual_progress();
        if progress <= 0.0 {
            return None;
        }
        Some(progress.clamp(0., 1.) as f32)
    }

    /// Every visible grid overview entry, as (window id, preview rect in monitor logical coords).
    /// Every visible grid preview as (window id, live rect).
    ///
    /// Chips are only shown once the grid is fully open, and their live rects follow the
    /// opening animation and hover rearrangements, like hymission's Active phase.
    pub fn grid_overlay_items(&self) -> Vec<(W::Id, Rectangle<f64, Logical>)> {
        let mut out = Vec::new();
        for (ws, geo) in self.workspaces_with_render_geo() {
            let Some(go) = &ws.grid_overview else {
                continue;
            };
            if !go.is_fully_open() {
                continue;
            }
            for (item, info) in &go.layout.entries {
                let (visual_pos, visual_scale) =
                    ws.grid_item_render_visual_transform(go, item, info);
                let source = info.target_size.downscale(info.target_scale.max(0.0001));
                let live = Rectangle::new(geo.loc + visual_pos, source.upscale(visual_scale));
                out.push((item.window_id().clone(), live));
            }
        }
        out
    }

    /// Grid previews in approximate visual reading order, with their pick labels.
    /// Grid previews in hymission's reading order, with their pick labels.
    ///
    /// Like `computePickOrder()`: cluster the live rects into rows (one row until a preview's top
    /// drifts more than half a row's height), then read each row left to right.
    pub fn grid_spatial_pick(&self) -> (super::grid_overview::SpatialPickMap, Vec<W::Id>) {
        let entries = self.grid_overlay_items();
        let size = self.view_size();
        let centers: Vec<super::grid_overview::SpatialPickPoint> = entries
            .iter()
            .map(|(_, rect)| {
                let x = (rect.loc.x + rect.size.w * 0.5) / size.w.max(1.);
                let y = (rect.loc.y + rect.size.h * 0.5) / size.h.max(1.);
                super::grid_overview::SpatialPickPoint {
                    x: x.clamp(0., 1.),
                    y: y.clamp(0., 1.),
                }
            })
            .collect();
        let map = super::grid_overview::compute_spatial_pick_map(&centers);
        let ids = entries.into_iter().map(|(id, _)| id).collect();
        (map, ids)
    }

    pub fn grid_pick_labels(&self) -> Vec<(String, W::Id, Rectangle<f64, Logical>)> {
        let entries = self.grid_overlay_items();

        if self.options.grid_overview.pick_labels_mode == PickLabelsMode::Spatial {
            let size = self.view_size();
            let centers: Vec<super::grid_overview::SpatialPickPoint> = entries
                .iter()
                .map(|(_, rect)| {
                    let x = (rect.loc.x + rect.size.w * 0.5) / size.w.max(1.);
                    let y = (rect.loc.y + rect.size.h * 0.5) / size.h.max(1.);
                    super::grid_overview::SpatialPickPoint {
                        x: x.clamp(0., 1.),
                        y: y.clamp(0., 1.),
                    }
                })
                .collect();
            let map = super::grid_overview::compute_spatial_pick_map(&centers);
            return map
                .routes
                .iter()
                .filter_map(|route| {
                    let text = super::grid_overview::spatial_pick_label(&map, route);
                    let (id, rect) = entries.get(route.window_index)?;
                    (!text.is_empty()).then(|| (text, id.clone(), *rect))
                })
                .collect();
        }

        // hymission multi_workspace_sort_recent_first: in multi-workspace mode, order labels
        // by recent use (most recently focused first, unknown last).
        let cfg = &self.options.grid_overview;
        if !cfg.only_active_workspace && cfg.multi_workspace_sort_recent_first {
            let timestamps: Vec<Option<std::time::Duration>> = entries
                .iter()
                .map(|(id, _)| {
                    self.windows()
                        .find(|w| w.id() == id)
                        .and_then(|w| w.focus_timestamp())
                })
                .collect();
            let mut order: Vec<usize> = (0..entries.len()).collect();
            order.sort_by(|&a, &b| match (timestamps[a], timestamps[b]) {
                (Some(ta), Some(tb)) => tb.cmp(&ta),
                (Some(_), None) => std::cmp::Ordering::Less,
                (None, Some(_)) => std::cmp::Ordering::Greater,
                (None, None) => std::cmp::Ordering::Equal,
            });
            return order
                .into_iter()
                .enumerate()
                .filter_map(|(i, idx)| {
                    let text = super::grid_overview::pick_label_text(i);
                    if text.is_empty() {
                        return None;
                    }
                    let (id, live) = &entries[idx];
                    Some((text, id.clone(), *live))
                })
                .collect();
        }

        let mut by_y: Vec<usize> = (0..entries.len()).collect();
        by_y.sort_by(|&a, &b| entries[a].1.loc.y.total_cmp(&entries[b].1.loc.y));

        let mut rows: Vec<Vec<usize>> = Vec::new();
        for idx in by_y {
            if let Some(row) = rows.last_mut() {
                let row_ref = row[0];
                let dy = (entries[idx].1.loc.y - entries[row_ref].1.loc.y).abs();
                if dy <= entries[row_ref].1.size.h * 0.5 {
                    row.push(idx);
                    continue;
                }
            }
            rows.push(vec![idx]);
        }

        let mut order = Vec::with_capacity(entries.len());
        for mut row in rows {
            row.sort_by(|&a, &b| entries[a].1.loc.x.total_cmp(&entries[b].1.loc.x));
            order.extend(row);
        }

        order
            .into_iter()
            .enumerate()
            .filter_map(|(i, idx)| {
                let text = super::grid_overview::pick_label_text(i);
                if text.is_empty() {
                    return None;
                }
                let (id, live) = &entries[idx];
                Some((text, id.clone(), *live))
            })
            .collect()
    }

    /// All overlay chips (close buttons and pick labels) for this monitor.
    /// Hover-outline color: the window's own focus-ring color at reduced alpha.
    fn grid_hover_outline_color(&self, id: &W::Id) -> Option<niri_config::Color> {
        let tile = self
            .workspaces
            .iter()
            .flat_map(|ws| ws.tiles())
            .find(|tile| tile.window().id() == id)?;
        let ring = tile.focus_ring().config();
        if ring.off {
            return None;
        }
        let base = ring
            .active_gradient
            .map(|gradient| gradient.from)
            .unwrap_or(ring.active_color);
        let [r, g, b, a] = base.to_array_unpremul();
        Some(niri_config::Color::new_unpremul(r, g, b, a * 0.55))
    }

    pub fn grid_overlay_chips(
        &self,
        pointer: Option<Point<f64, Logical>>,
        dragging: bool,
        drag_dim: Option<f64>,
    ) -> Vec<super::grid_overview::GridOverlayChip> {
        use super::grid_overview::{GridOverlayChip, GridOverlayChipKind};

        let cfg = &self.options.grid_overview;
        let mut chips = Vec::new();

        // hymission `show_focus_indicator`: a hover outline plus the selected window's title.
        // The selected outline itself is niri's own focus ring (see render_workspaces), so it
        // always follows focus-ring config, per-window rules, gradients and transitions.
        if cfg.show_focus_indicator && !dragging {
            let selected = self
                .workspaces
                .iter()
                .find_map(|ws| ws.grid_focused_window_id());
            for (id, preview) in self.grid_overlay_items() {
                if pointer.is_some_and(|p| preview.contains(p)) {
                    let t = cfg.focus_hover_thickness.max(0.);
                    if t > 0. {
                        if let Some(color) = self.grid_hover_outline_color(&id) {
                            chips.push(GridOverlayChip {
                                rect: Rectangle::new(
                                    Point::from((preview.loc.x - t, preview.loc.y - t)),
                                    Size::from((preview.size.w + 2. * t, preview.size.h + 2. * t)),
                                ),
                                kind: GridOverlayChipKind::FocusOutline {
                                    color,
                                    thickness: t,
                                },
                            });
                        }
                    }
                }
                if selected.as_ref() == Some(&id) {
                    if let Some(title) =
                        self.windows().find(|w| w.id() == &id).and_then(|w| w.title())
                    {
                        let font_size = 16.;
                        let text_h = font_size * 1.4;
                        let y = (preview.loc.y - text_h - 12.).max(8.);
                        chips.push(GridOverlayChip {
                            rect: Rectangle::new(
                                Point::from((preview.loc.x, y)),
                                Size::from((preview.size.w, text_h)),
                            ),
                            kind: GridOverlayChipKind::FocusTitle {
                                text: title,
                                color: cfg.focus_title_color,
                                font_size,
                            },
                        });
                    }
                }
            }
        }

        if cfg.close_button_enabled && !dragging {
            for (_id, preview) in self.grid_overlay_items() {
                let Some(rect) = super::grid_overview::close_button_rect(preview, cfg) else {
                    continue;
                };
                let hovered = pointer.is_some_and(|p| rect.contains(p));
                chips.push(GridOverlayChip {
                    rect,
                    kind: GridOverlayChipKind::CloseButton {
                        hovered,
                        color: cfg.close_button_color,
                        hover_color: cfg.close_button_hover_color,
                        glyph_color: cfg.close_button_glyph_color,
                    },
                });
            }
        }

        if cfg.pick_labels_enabled && cfg.pick_labels_show && !dragging {
            let font_size = cfg.close_button_size.max(8.);
            for (text, _id, preview) in self.grid_pick_labels() {
                if preview.size.w < font_size * 4. || preview.size.h < font_size * 4. {
                    continue;
                }
                let chars = text.chars().count() as f64;
                let chip_h = font_size * 1.35;
                let chip_w = font_size * (1.6 + 0.62 * chars);
                let pad = 4.;
                let loc = Point::from((
                    preview.loc.x + preview.size.w - pad - chip_w,
                    preview.loc.y + pad,
                ));
                chips.push(GridOverlayChip {
                    rect: Rectangle::new(loc, Size::from((chip_w, chip_h))),
                    kind: GridOverlayChipKind::PickLabel {
                        text,
                        bg: cfg.close_button_color,
                        fg: cfg.close_button_glyph_color,
                        font_size,
                    },
                });
            }
        }

        if self.workspace_strip_enabled() {
            if let Some((_band, cards)) = self.workspace_strip_layout() {
                for (idx, rect, empty) in cards {
                    let active = idx == self.active_workspace_idx;
                    let hovered = pointer.is_some_and(|p| rect.contains(p));
                    // hymission draws the workspace thumbnail first and a state tint on top:
                    // hover tint wins, then active tint, with inactive tint usually transparent.
                    let bg = if hovered {
                        cfg.workspace_strip_hover_tint_color
                    } else if active {
                        cfg.workspace_strip_active_tint_color
                    } else if empty {
                        cfg.workspace_strip_empty_color
                    } else {
                        cfg.workspace_strip_inactive_tint_color
                    };
                    chips.push(GridOverlayChip {
                        rect,
                        kind: GridOverlayChipKind::WorkspaceCard {
                            bg,
                            active,
                            hovered,
                            empty,
                            drop_target: dragging && hovered,
                            drop_dim: if dragging && hovered {
                                drag_dim.unwrap_or(1.)
                            } else {
                                0.
                            },
                        },
                    });
                }
            }
        }

        if self.grid_search_active && self.grid_overview_open {
            let header = self.grid_search_header_rect();
            let bar_h = 44f64.min(header.size.h.max(0.));
            let bar_w = (header.size.w - 32.).clamp(200., 520.);
            let rect = Rectangle::new(
                Point::from((
                    header.loc.x + (header.size.w - bar_w) / 2.,
                    header.loc.y + ((header.size.h - bar_h) / 2.).max(0.),
                )),
                Size::from((bar_w, bar_h)),
            );
            chips.push(GridOverlayChip {
                rect,
                kind: GridOverlayChipKind::SearchBar {
                    text: self.grid_search_query.clone(),
                    count: format!("{} results", self.grid_search_result_count()),
                    placeholder: self.grid_search_query.is_empty(),
                },
            });
        }

        chips
    }

    /// Area available to the grid overview after the strip band (before the search header).
    fn grid_strip_reserved_area(&self) -> Rectangle<f64, Logical> {
        use niri_config::WorkspaceStripAnchor;
        let mut area = self.working_area;
        let cfg = &self.options.grid_overview;
        if cfg.only_active_workspace || cfg.workspace_strip_force_show {
            let reserve =
                cfg.workspace_strip_thickness.max(48.) + cfg.workspace_strip_gap.max(0.);
            match cfg.workspace_strip_anchor {
                WorkspaceStripAnchor::Left => {
                    let cut = reserve.min((area.size.w - 64.).max(0.));
                    area.loc.x += cut;
                    area.size.w -= cut;
                }
                WorkspaceStripAnchor::Right => {
                    let cut = reserve.min((area.size.w - 64.).max(0.));
                    area.size.w -= cut;
                }
                WorkspaceStripAnchor::Top => {
                    let cut = reserve.min((area.size.h - 64.).max(0.));
                    area.loc.y += cut;
                    area.size.h -= cut;
                }
            }
        }
        area
    }

    /// The 64px search header band at the top of the strip-reserved grid area.
    fn grid_search_header_rect(&self) -> Rectangle<f64, Logical> {
        let area = self.grid_strip_reserved_area();
        let h = 64f64.min(area.size.h.max(0.));
        Rectangle::new(area.loc, Size::from((area.size.w, h)))
    }

    /// Whether the grid overview search bar is active.
    pub fn grid_search_active(&self) -> bool {
        self.grid_search_active
    }

    /// Current search query as typed.
    pub fn grid_search_query(&self) -> &str {
        &self.grid_search_query
    }

    /// Cursor position in the search query, in bytes.
    pub fn grid_search_cursor(&self) -> usize {
        self.grid_search_cursor
    }

    /// Opens the search bar and clears any previous query.
    pub fn start_grid_search(&mut self) {
        if self.grid_search_active {
            return;
        }
        self.grid_search_active = true;
        self.grid_search_query.clear();
        self.grid_search_cursor = 0;
        self.apply_grid_search();
    }

    /// Closes the search bar and restores all grid previews.
    pub fn stop_grid_search(&mut self) {
        if !self.grid_search_active && self.grid_search_query.is_empty() {
            return;
        }
        self.grid_search_active = false;
        self.grid_search_query.clear();
        self.grid_search_cursor = 0;
        self.apply_grid_search();
    }

    fn apply_grid_search(&mut self) {
        let active = self.grid_search_active;
        let query = self.grid_search_query.clone();
        for ws in &mut self.workspaces {
            ws.set_grid_search(active, &query);
        }
    }

    pub fn grid_search_insert_char(&mut self, ch: char) {
        if !self.grid_search_active {
            return;
        }
        let mut idx = self.grid_search_cursor.min(self.grid_search_query.len());
        while idx > 0 && !self.grid_search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        self.grid_search_query.insert(idx, ch);
        self.grid_search_cursor = idx + ch.len_utf8();
        self.apply_grid_search();
    }

    pub fn grid_search_backspace(&mut self) {
        if !self.grid_search_active {
            return;
        }
        let mut idx = self.grid_search_cursor.min(self.grid_search_query.len());
        while idx > 0 && !self.grid_search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        if idx == 0 {
            return;
        }
        let prev = self.grid_search_query[..idx]
            .chars()
            .next_back()
            .map(|c| idx - c.len_utf8())
            .unwrap_or(0);
        self.grid_search_query.replace_range(prev..idx, "");
        self.grid_search_cursor = prev;
        self.apply_grid_search();
    }

    pub fn grid_search_delete(&mut self) {
        if !self.grid_search_active {
            return;
        }
        let mut idx = self.grid_search_cursor.min(self.grid_search_query.len());
        while idx > 0 && !self.grid_search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        if idx >= self.grid_search_query.len() {
            return;
        }
        let next = self.grid_search_query[idx..]
            .chars()
            .next()
            .map(|c| idx + c.len_utf8())
            .unwrap_or(self.grid_search_query.len());
        self.grid_search_query.replace_range(idx..next, "");
        self.grid_search_cursor = idx;
        self.apply_grid_search();
    }

    pub fn grid_search_cursor_left(&mut self) {
        let mut idx = self.grid_search_cursor.min(self.grid_search_query.len());
        while idx > 0 && !self.grid_search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        if idx == 0 {
            return;
        }
        self.grid_search_cursor = self.grid_search_query[..idx]
            .chars()
            .next_back()
            .map(|c| idx - c.len_utf8())
            .unwrap_or(0);
    }

    pub fn grid_search_cursor_right(&mut self) {
        let mut idx = self.grid_search_cursor.min(self.grid_search_query.len());
        while idx > 0 && !self.grid_search_query.is_char_boundary(idx) {
            idx -= 1;
        }
        if idx >= self.grid_search_query.len() {
            return;
        }
        self.grid_search_cursor = self.grid_search_query[idx..]
            .chars()
            .next()
            .map(|c| idx + c.len_utf8())
            .unwrap_or(self.grid_search_query.len());
    }

    /// Number of windows matching the current search query across the searched workspaces.
    ///
    /// Like hymission's scope, only-active-workspace searches just the active workspace.
    pub fn grid_search_result_count(&self) -> usize {
        let query = self.grid_search_query.to_lowercase();
        let only_active = self.options.grid_overview.only_active_workspace;
        self.workspaces
            .iter()
            .enumerate()
            .filter(|(idx, _)| !only_active || *idx == self.active_workspace_idx)
            .flat_map(|(_, ws)| ws.windows())
            .filter(|w| crate::layout::window_matches_search(*w, &query))
            .count()
    }

    /// Whether the workspace strip should be shown right now.
    pub fn workspace_strip_enabled(&self) -> bool {
        let cfg = &self.options.grid_overview;
        self.grid_overview_open && (cfg.only_active_workspace || cfg.workspace_strip_force_show)
    }

    /// Parameters for hiding bars while the workspace strip is shown, if enabled.
    pub fn strip_bar_hide(&self) -> Option<StripBarHide> {
        let cfg = &self.options.grid_overview;
        if !cfg.hide_bar_when_strip {
            return None;
        }
        if !(cfg.only_active_workspace || cfg.workspace_strip_force_show) {
            return None;
        }
        // Use the animated progress so the bar slides back in during the closing animation,
        // even though `grid_overview_open` is already false. An empty strip-only overview has no
        // workspace grid progress, so treat it as fully open.
        let hiddenness = self.grid_overview_visual_progress();
        if hiddenness <= 0.001 && !self.grid_overview_open {
            return None;
        }
        let (alpha, scale) = if cfg.hide_bar_animation {
            let alpha_end = cfg.hide_bar_animation_alpha_end.clamp(0., 1.);
            let alpha = (1. + (alpha_end - 1.) * hiddenness) as f32;
            let divisor = cfg.hide_bar_animation_scale_divisor.max(1.);
            let scale = 1. - (1. - 1. / divisor) * hiddenness;
            (alpha, scale)
        } else if hiddenness > 0.001 {
            (0., 1.)
        } else {
            (1., 1.)
        };
        let move_multiplier = if cfg.hide_bar_animation {
            cfg.hide_bar_animation_move_multiplier.clamp(0., 2.)
        } else {
            0.
        };
        let shift = cfg.workspace_strip_thickness.max(48.) * hiddenness * move_multiplier;
        let offset = match cfg.workspace_strip_anchor {
            niri_config::WorkspaceStripAnchor::Left => Point::from((shift, 0.)),
            niri_config::WorkspaceStripAnchor::Right => Point::from((-shift, 0.)),
            niri_config::WorkspaceStripAnchor::Top => Point::from((0., shift)),
        };
        Some(StripBarHide {
            hiddenness,
            alpha,
            scale,
            offset,
            blur: if cfg.hide_bar_animation && cfg.hide_bar_animation_blur {
                let t = ((hiddenness - 0.12) / 0.38).clamp(0., 1.);
                (1. - (1. - t).powi(3)) as f32
            } else {
                0.
            },
        })
    }

    /// Returns the strip band, non-new card rects and band background color when the strip is visible.
    pub fn workspace_strip_backdrop(
        &self,
    ) -> Option<(Rectangle<f64, Logical>, Vec<Rectangle<f64, Logical>>, niri_config::Color)> {
        let cfg = &self.options.grid_overview;
        if !self.workspace_strip_enabled() {
            return None;
        }
        let (band, cards) = self.workspace_strip_layout()?;
        let rects = cards.into_iter().map(|(_, rect, _)| rect).collect();
        Some((band, rects, cfg.workspace_strip_background_color))
    }

    /// Computes the workspace strip band and card rects in monitor logical coords.
    ///
    /// Cards are `(workspace_idx, rect, empty)`.
    pub(super) fn workspace_strip_layout(
        &self,
    ) -> Option<(Rectangle<f64, Logical>, Vec<(usize, Rectangle<f64, Logical>, bool)>)> {
        use niri_config::WorkspaceStripAnchor;

        let cfg = &self.options.grid_overview;
        let wa = self.working_area;
        let thickness = cfg.workspace_strip_thickness.max(48.);
        let gap = cfg.workspace_strip_gap.max(0.);
        let pad = 12.;
        let count = self.workspaces.len();
        if count == 0 {
            return None;
        }

        let (band, is_horizontal) = match cfg.workspace_strip_anchor {
            WorkspaceStripAnchor::Left => (
                Rectangle::new(wa.loc, Size::from((thickness, wa.size.h))),
                false,
            ),
            WorkspaceStripAnchor::Right => (
                Rectangle::new(
                    Point::from((wa.loc.x + wa.size.w - thickness, wa.loc.y)),
                    Size::from((thickness, wa.size.h)),
                ),
                false,
            ),
            WorkspaceStripAnchor::Top => (
                Rectangle::new(wa.loc, Size::from((wa.size.w, thickness))),
                true,
            ),
        };

        let aspect = (self.view_size.w / self.view_size.h.max(1.)).clamp(0.5, 3.0);
        let mut cards = Vec::with_capacity(count);
        let card_gap = (gap * 0.5).clamp(8., 24.);

        if is_horizontal {
            let card_h = (band.size.h - pad * 2.).max(24.);
            let card_w = (card_h * aspect).min((band.size.w - pad * 2.) / count as f64 - card_gap).max(32.);
            let total_w = card_w * count as f64 + card_gap * (count.saturating_sub(1) as f64);
            let mut x = band.loc.x + ((band.size.w - total_w) / 2.).max(pad);
            let y = band.loc.y + (band.size.h - card_h) / 2.;
            for (idx, ws) in self.workspaces.iter().enumerate() {
                let rect = Rectangle::new(Point::from((x, y)), Size::from((card_w, card_h)));
                cards.push((idx, rect, !ws.has_windows()));
                x += card_w + card_gap;
            }
        } else {
            let card_w = (band.size.w - pad * 2.).max(32.);
            let card_h = (card_w / aspect).min((band.size.h - pad * 2.) / count as f64 - card_gap).max(24.);
            let total_h = card_h * count as f64 + card_gap * (count.saturating_sub(1) as f64);
            let x = band.loc.x + (band.size.w - card_w) / 2.;
            let mut y = band.loc.y + ((band.size.h - total_h) / 2.).max(pad);
            for (idx, ws) in self.workspaces.iter().enumerate() {
                let rect = Rectangle::new(Point::from((x, y)), Size::from((card_w, card_h)));
                cards.push((idx, rect, !ws.has_windows()));
                y += card_h + card_gap;
            }
        }

        Some((band, cards))
    }

    /// Whether `pos` is inside the workspace strip band (including gaps between cards).
    pub fn grid_workspace_strip_band_at(&self, pos: Point<f64, Logical>) -> bool {
        if !self.options.grid_overview.only_active_workspace || !self.grid_overview_open {
            return false;
        }
        self.workspace_strip_layout()
            .is_some_and(|(band, _)| band.contains(pos))
    }

    /// Returns the workspace index whose strip card contains `pos`, if the strip is active.
    ///
    /// The returned index may equal `workspaces.len()` for the trailing "+" new-workspace slot.
    pub fn grid_workspace_strip_at(&self, pos: Point<f64, Logical>) -> Option<usize> {
        if !self.options.grid_overview.only_active_workspace || !self.grid_overview_open {
            return None;
        }
        let (_band, cards) = self.workspace_strip_layout()?;
        cards
            .into_iter()
            .find_map(|(idx, rect, _empty)| rect.contains(pos).then_some(idx))
    }

    /// Switches the active workspace while keeping the grid overview open.
    ///
    /// Every workspace with windows keeps its grid open while the overview is open, so the
    /// switch animates between two preview layouts instead of restoring normal window sizes.
    pub fn switch_workspace_in_grid_overview(&mut self, idx: usize) {
        if idx >= self.workspaces.len() || idx == self.active_workspace_idx {
            return;
        }
        self.open_grid_for_workspace_if_needed(idx);
        self.activate_workspace(idx);
    }

    /// The grid window whose close button contains `pos` (monitor logical coords).
    pub fn grid_close_button_at(&self, pos: Point<f64, Logical>) -> Option<W::Id> {
        let cfg = &self.options.grid_overview;
        if !cfg.close_button_enabled {
            return None;
        }
        for (id, preview) in self.grid_overlay_items() {
            if let Some(rect) = super::grid_overview::close_button_rect(preview, cfg) {
                if rect.contains(pos) {
                    return Some(id);
                }
            }
        }
        None
    }

    pub(super) fn set_overview_progress(&mut self, progress: Option<&super::OverviewProgress>) {
        let prev_render_idx = self.workspace_render_idx();
        self.overview_progress = progress.map(OverviewProgress::from);
        let new_render_idx = self.workspace_render_idx();

        // If the view jumped (can happen when going from corrected to uncorrected render_idx, for
        // example when toggling the overview in the middle of an overview animation), then restart
        // the workspace switch to avoid jumps.
        if prev_render_idx != new_render_idx {
            if let Some(WorkspaceSwitch::Animation(anim)) = &mut self.workspace_switch {
                // FIXME: maintain velocity.
                *anim = anim.restarted(prev_render_idx, anim.to(), 0.);
            }
        }
    }

    pub(super) fn is_grid_overview_open(&self) -> bool {
        self.grid_overview_open
    }

    pub(super) fn set_grid_overview_open(&mut self, open: bool) {
        let changed = self.grid_overview_open != open;
        // Capture the current visual progress before flipping `grid_overview_open`,
        // otherwise `grid_overview_visual_progress()` falls back to the new state and
        // the animation starts already finished (bar would hide instantly).
        let visual_from = self.grid_overview_visual_progress();
        self.grid_overview_open = open;

        // Opening or closing the overview always resets the search state.
        if changed && (self.grid_search_active || !self.grid_search_query.is_empty()) {
            self.grid_search_active = false;
            self.grid_search_query.clear();
            self.grid_search_cursor = 0;
            for ws in &mut self.workspaces {
                ws.set_grid_search(false, "");
            }
        }

        if changed {
            let to = if open { 1. } else { 0. };
            self.grid_overview_visual = Some(Animation::new(
                self.clock.clone(),
                visual_from,
                to,
                0.,
                self.options.animations.grid_overview_open_close.0,
            ));
        }

        if open {
            // Open every workspace that has windows, even in only-active-workspace scope. Other
            // workspaces are offscreen, and keeping their grids open makes workspace switches
            // animate between previews instead of restoring normal window sizes.
            for ws in &mut self.workspaces {
                if ws.has_windows() {
                    ws.open_grid_overview();
                }
            }
        } else {
            for ws in &mut self.workspaces {
                ws.activate_grid_focused_window_before_close();
                ws.close_grid_overview();
            }
        }
    }

    /// Opens or closes the grid of a workspace that came from elsewhere to match this monitor.
    fn sync_workspace_grid_overview(&mut self, workspace_idx: usize) {
        let open = self.grid_overview_open;
        let search_active = self.grid_search_active;
        let search_query = self.grid_search_query.clone();
        let Some(ws) = self.workspaces.get_mut(workspace_idx) else {
            return;
        };
        ws.set_grid_search(search_active, &search_query);
        if open {
            if ws.has_windows() {
                ws.open_grid_overview();
            }
        } else {
            ws.close_grid_overview();
        }
    }

    fn open_grid_for_workspace_if_needed(&mut self, workspace_idx: usize) {
        if !self.grid_overview_open {
            return;
        }
        let search_active = self.grid_search_active;
        let search_query = self.grid_search_query.clone();
        if let Some(ws) = self.workspaces.get_mut(workspace_idx) {
            ws.set_grid_search(search_active, &search_query);
            if ws.has_windows() {
                ws.open_grid_overview();
            }
        }
    }

    #[cfg(test)]
    pub(super) fn overview_progress_value(&self) -> Option<f64> {
        self.overview_progress.as_ref().map(|p| p.value())
    }

    pub fn workspace_render_idx(&self) -> f64 {
        // If workspace switch and overview progress are matching animations, then compute a
        // correction term to make the movement appear monotonic.
        if let (
            Some(WorkspaceSwitch::Animation(switch_anim)),
            Some(OverviewProgress::Animation(progress_anim)),
        ) = (&self.workspace_switch, &self.overview_progress)
        {
            if switch_anim.start_time() == progress_anim.start_time()
                && (switch_anim.duration().as_secs_f64() - progress_anim.duration().as_secs_f64())
                    .abs()
                    <= 0.001
            {
                #[rustfmt::skip]
                // How this was derived:
                //
                // - Assume we're animating a zoom + switch. Consider switch "from" and "to".
                //   These are render_idx values, so first workspace to second would have switch
                //   from = 0. and to = 1. regardless of the zoom level.
                //
                // - At the start, the point at "from" is at Y = 0. We're moving the point at "to"
                //   to Y = 0. We want this to be a monotonic motion in apparent coordinates (after
                //   zoom).
                //
                // - Height at the start:
                //   from_height = (size.h + gap) * from_zoom.
                //
                // - Current height:
                //   current_height = (size.h + gap) * zoom.
                //
                // - We're moving the "to" point to Y = 0:
                //   to_y = 0.
                //
                // - The initial position of the point we're moving:
                //   from_y = (to - from) * from_height.
                //
                // - We want this point to travel monotonically in apparent coordinates:
                //   current_y = from_y + (to_y - from_y) * progress,
                //   where progress is from 0 to 1, equals to the animation progress (switch and
                //   zoom are the same since they are synchronized).
                //
                // - Derive the Y of the first workspace from this:
                //   first_y = current_y - to * current_height.
                //
                // Now, let's substitute and rearrange the terms.
                //
                // - current_y = from_y + (0 - (to - from) * from_height) * progress
                // - progress = (switch_anim.value() - from) / (to - from)
                // - current_y = from_y - (to - from) * from_height * (switch_anim.value() - from) / (to - from)
                // - current_y = from_y - from_height * (switch_anim.value() - from)
                // - first_y = from_y - from_height * (switch_anim.value() - from) - to * current_height
                // - first_y = (to - from) * from_height - from_height * (switch_anim.value() - from) - to * current_height
                // - first_y = to * from_height - switch_anim.value() * from_height - to * current_height
                // - first_y = -switch_anim.value() * from_height + to * (from_height - current_height)
                let from = progress_anim.from();
                let from_zoom = compute_overview_zoom(&self.options, Some(from));
                let from_ws_height_with_gap = self.workspace_size_with_gap(from_zoom).h;

                let zoom = self.overview_zoom();
                let ws_height_with_gap = self.workspace_size_with_gap(zoom).h;

                let first_ws_y = -switch_anim.value() * from_ws_height_with_gap
                    + switch_anim.to() * (from_ws_height_with_gap - ws_height_with_gap);

                return -first_ws_y / ws_height_with_gap;
            }
        };

        if let Some(switch) = &self.workspace_switch {
            switch.current_idx()
        } else {
            self.active_workspace_idx as f64
        }
    }

    pub fn workspaces_render_geo(&self) -> impl Iterator<Item = Rectangle<f64, Logical>> {
        let scale = self.scale.fractional_scale();
        let zoom = self.overview_zoom();

        let ws_size = self.workspace_size(zoom);
        let gap = self.workspace_gap(zoom);
        let ws_height_with_gap = ws_size.h + gap;

        let static_offset = (self.view_size.to_point() - ws_size.to_point()).downscale(2.);
        let static_offset = static_offset
            .to_physical_precise_round(scale)
            .to_logical(scale);

        let first_ws_y = -self.workspace_render_idx() * ws_height_with_gap;
        let first_ws_y = round_logical_in_physical(scale, first_ws_y);

        // Return position for one-past-last workspace too.
        (0..=self.workspaces.len()).map(move |idx| {
            let y = first_ws_y + idx as f64 * ws_height_with_gap;
            let loc = Point::from((0., y)) + static_offset;

            // Even though all components that go into loc are rounded to physical pixels, the
            // floating point addition may lose precision. This can result for example in the
            // current workspace having y = 0.0000000000002 and thus missing pointer hits at the
            // monitor edge with y = 0. So, post-round the location too.
            let loc = loc.to_physical_precise_round(scale).to_logical(scale);

            Rectangle::new(loc, ws_size)
        })
    }

    pub fn workspaces_with_render_geo_cull(
        &self,
        cull: bool,
    ) -> impl Iterator<Item = (&Workspace<W>, Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.workspaces.iter(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(_ws, geo)| !cull || geo.intersection(output_geo).is_some())
    }

    pub fn workspaces_with_render_geo(
        &self,
    ) -> impl Iterator<Item = (&Workspace<W>, Rectangle<f64, Logical>)> {
        self.workspaces_with_render_geo_cull(true)
    }

    pub fn workspaces_with_render_geo_idx(
        &self,
    ) -> impl Iterator<Item = ((usize, &Workspace<W>), Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.workspaces.iter().enumerate(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(_ws, geo)| geo.intersection(output_geo).is_some())
    }

    pub fn workspaces_with_render_geo_mut(
        &mut self,
        cull: bool,
    ) -> impl Iterator<Item = (&mut Workspace<W>, Rectangle<f64, Logical>)> {
        let output_geo = Rectangle::from_size(self.view_size);

        let geo = self.workspaces_render_geo();
        zip(self.workspaces.iter_mut(), geo)
            // Cull out workspaces outside the output.
            .filter(move |(_ws, geo)| !cull || geo.intersection(output_geo).is_some())
    }

    pub fn workspace_under(
        &self,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<(&Workspace<W>, Rectangle<f64, Logical>)> {
        let (ws, geo) = self.workspaces_with_render_geo().find_map(|(ws, geo)| {
            // Extend width to entire output.
            let loc = Point::from((0., geo.loc.y));
            let size = Size::from((self.view_size.w, geo.size.h));
            let bounds = Rectangle::new(loc, size);

            bounds.contains(pos_within_output).then_some((ws, geo))
        })?;
        Some((ws, geo))
    }

    pub fn workspace_under_narrow(
        &self,
        pos_within_output: Point<f64, Logical>,
    ) -> Option<&Workspace<W>> {
        self.workspaces_with_render_geo()
            .find_map(|(ws, geo)| geo.contains(pos_within_output).then_some(ws))
    }

    pub fn window_under(&self, pos_within_output: Point<f64, Logical>) -> Option<(&W, HitType)> {
        let (ws, geo) = self.workspace_under(pos_within_output)?;

        if ws.is_grid_overview_open() {
            let zoom = self.overview_zoom();
            let pos_within_workspace = if self.overview_progress.is_some() {
                (pos_within_output - geo.loc).downscale(zoom)
            } else {
                pos_within_output - geo.loc
            };
            if let Some((win, hit)) = ws.ignored_floating_window_under(pos_within_workspace) {
                let hit = if self.overview_progress.is_some() {
                    hit.to_activate()
                } else {
                    hit.offset_win_pos(geo.loc)
                };
                return Some((win, hit));
            }
            if let Some(id) = ws.grid_window_at(pos_within_workspace) {
                let win = ws.windows().find(|w| *w.id() == id)?;
                return Some((
                    win,
                    HitType::Activate {
                        is_tab_indicator: false,
                    },
                ));
            }
            return None;
        }

        if self.overview_progress.is_some() {
            let zoom = self.overview_zoom();
            let pos_within_workspace = (pos_within_output - geo.loc).downscale(zoom);
            let (win, hit) = ws.window_under(pos_within_workspace)?;
            Some((win, hit.to_activate()))
        } else {
            let (win, hit) = ws.window_under(pos_within_output - geo.loc)?;
            Some((win, hit.offset_win_pos(geo.loc)))
        }
    }

    pub fn resize_edges_under(&self, pos_within_output: Point<f64, Logical>) -> Option<ResizeEdge> {
        if self.overview_progress.is_some() {
            return None;
        }

        let (ws, geo) = self.workspace_under(pos_within_output)?;
        ws.resize_edges_under(pos_within_output - geo.loc)
    }

    pub(super) fn insert_position(
        &self,
        pos_within_output: Point<f64, Logical>,
    ) -> (InsertWorkspace, Rectangle<f64, Logical>) {
        let mut iter = self.workspaces_with_render_geo_idx();

        let dummy = Rectangle::default();

        // Monitors always have at least one workspace.
        let ((idx, ws), geo) = iter.next().unwrap();

        // Check if above first.
        if pos_within_output.y < geo.loc.y {
            return (InsertWorkspace::NewAt(idx), dummy);
        }

        let contains = move |geo: Rectangle<f64, Logical>| {
            geo.loc.y <= pos_within_output.y && pos_within_output.y < geo.loc.y + geo.size.h
        };

        // Check first.
        if contains(geo) {
            return (InsertWorkspace::Existing(ws.id()), geo);
        }

        let mut last_geo = geo;
        let mut last_idx = idx;
        for ((idx, ws), geo) in iter {
            // Check gap above.
            let gap_loc = Point::from((last_geo.loc.x, last_geo.loc.y + last_geo.size.h));
            let gap_size = Size::from((geo.size.w, geo.loc.y - gap_loc.y));
            let gap_geo = Rectangle::new(gap_loc, gap_size);
            if contains(gap_geo) {
                return (InsertWorkspace::NewAt(idx), dummy);
            }

            // Check workspace itself.
            if contains(geo) {
                return (InsertWorkspace::Existing(ws.id()), geo);
            }

            last_geo = geo;
            last_idx = idx;
        }

        // Anything below.
        (InsertWorkspace::NewAt(last_idx + 1), dummy)
    }

    pub fn fullscreen_window_above_top_layer(&self) -> Option<&W> {
        // Render above the top layer only if the view is stationary.
        if self.workspace_switch.is_some() || self.overview_progress.is_some() {
            return None;
        }

        let ws = &self.workspaces[self.active_workspace_idx];
        ws.fullscreen_window_above_top_layer()
    }

    pub fn render_above_top_layer(&self) -> bool {
        self.fullscreen_window_above_top_layer().is_some()
    }

    pub fn render_insert_hint_between_workspaces<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        if self.options.layout.insert_hint.off {
            return;
        }
        let Some(render_loc) = self.insert_hint_render_loc else {
            return;
        };
        let InsertWorkspace::NewAt(_) = render_loc.workspace else {
            return;
        };

        self.insert_hint_element
            .render(renderer, render_loc.location, &mut |elem| {
                let elem = MonitorInnerRenderElement::UncroppedInsertHint(elem);
                let elem = OverviewRescaleRenderElement::from_element(elem, Point::default(), 1.);
                let elem =
                    RelocateRenderElement::from_element(elem, Point::default(), Relocate::Relative);
                push(elem);
            });
    }

    pub fn render_workspaces<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        focus_ring: bool,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) where
        UniversalTextureRenderElement: RenderElement<R>,
        LayoutElementRenderElement<R>: RenderElement<R>,
        R::Error: Send + Sync + 'static,
        TileRenderElement<R>: RenderElement<R>,
    {
        let _span = tracy_client::span!("Monitor::render_workspaces");

        let scale = self.scale.fractional_scale();
        // Ceil the height in physical pixels.
        let height = (self.view_size.h * scale).ceil() as i32;

        let zoom = self.overview_zoom();

        let insert_hint_render_loc = self
            .insert_hint_render_loc
            .filter(|_| !self.options.layout.insert_hint.off);

        let scale_relocate = move |geo: Rectangle<f64, Logical>, elem| {
            let elem = OverviewRescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
            RelocateRenderElement::from_element(
                elem,
                // The offset we get from workspaces_with_render_geo() is already
                // rounded to physical pixels, but it's in the logical coordinate
                // space, so we need to convert it to physical.
                geo.loc.to_physical_precise_round(scale),
                Relocate::Relative,
            )
        };

        // The grid overview renders in a dedicated first pass so that everything else draws
        // above it. When windows are flying between grid workspaces, grid items are queued
        // top-to-bottom in three monitor-wide passes:
        //
        // 1. Focused grid items of the active workspace (including its flying window).
        // 2. Non-focused flying windows (above the windows they cross).
        // 3. All other grid items, at the bottom.
        {
            let grid_crop_bounds = Rectangle::new(
                Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                Size::from((i32::MAX, i32::MAX)),
            );

            let geo_list: Vec<_> = self.workspaces_render_geo().collect();
            let has_flying = self.workspaces.iter().any(|ws| ws.has_flying_in_windows());

            macro_rules! render_grid_pass {
                ($pass:expr, $only_flying:expr, $render_insert_hint:expr) => {{
                    for (idx, ws) in self.workspaces.iter().enumerate() {
                        if $only_flying {
                            if !ws.has_flying_in_windows() {
                                continue;
                            }
                        } else if !ws.is_grid_overview_open() && !ws.is_grid_overview_animation() {
                            continue;
                        }

                        let geo = geo_list[idx];
                        let xray_pos = XrayPos::new(geo.loc, zoom);
                        let grid_focus_ring =
                            focus_ring && (!has_flying || idx == self.active_workspace_idx);
                        let is_active_workspace = idx == self.active_workspace_idx;

                        let grid_scale_relocate = move |elem| {
                            let elem = OverviewRescaleRenderElement::from_element(
                                elem,
                                Point::from((0, 0)),
                                zoom,
                            );
                            RelocateRenderElement::from_element(
                                elem,
                                geo.loc.to_physical_precise_round(scale),
                                Relocate::Relative,
                            )
                        };

                        if $render_insert_hint {
                            if let Some(loc) = insert_hint_render_loc {
                                if loc.workspace == InsertWorkspace::Existing(ws.id()) {
                                    let mut grid_hint_push = |elem| {
                                        let elem = CropRenderElement::from_element(
                                            elem,
                                            scale,
                                            grid_crop_bounds,
                                        );
                                        if let Some(elem) = elem {
                                            let elem = MonitorInnerRenderElement::from(elem);
                                            push(grid_scale_relocate(elem));
                                        }
                                    };
                                    self.insert_hint_element.render(
                                        ctx.renderer,
                                        loc.location,
                                        &mut grid_hint_push,
                                    );
                                }
                            }
                        }

                        let mut grid_push = |elem| {
                            let elem =
                                CropRenderElement::from_element(elem, scale, grid_crop_bounds);
                            if let Some(elem) = elem {
                                let elem = MonitorInnerRenderElement::from(elem);
                                push(grid_scale_relocate(elem));
                            }
                        };
                        ws.render_grid_overview(
                            ctx.r(),
                            &mut grid_push,
                            xray_pos,
                            grid_focus_ring,
                            is_active_workspace,
                            $pass,
                        );
                    }
                }};
            }

            if has_flying {
                // Elements are queued top-to-bottom: focused items first, then flying windows,
                // then non-focused items at the bottom.
                render_grid_pass!(GridRenderPass::Focused, false, false);
                render_grid_pass!(GridRenderPass::Flying, true, false);
                render_grid_pass!(GridRenderPass::NonFocused, false, true);
            } else {
                render_grid_pass!(GridRenderPass::All, false, true);
            }
        }

        // Draw the remaining layers in passes for correct Z ordering during window movement
        // between workspaces:
        // - floating windows moving between workspaces
        // - normal floating windows
        // - scrolling windows moving between workspaces
        // - normal scrolling windows
        for pass in 1..5 {
            // Don't cull when drawing windows moving between workspaces so that windows moving to
            // workspaces off-screen will still render.
            let cull = matches!(pass, 2 | 4);

            // Crop the elements to prevent them overflowing, currently visible during a workspace
            // switch.
            //
            // HACK: crop to infinite bounds at least horizontally where we
            // know there's no workspace joining or monitor bounds, otherwise
            // it will cut pixel shaders and mess up the coordinate space.
            // There's also a damage tracking bug which causes glitched
            // rendering for maximized GTK windows.
            //
            // FIXME: use proper bounds after fixing the Crop element.
            //
            // Also, check cull here to avoid cropping windows moving between workspaces.
            //
            // FIXME: for cull=true, it might be better visually to crop to a workspace-high region
            // anchored to the window/column as it moves between workspaces, to prevent overflowing
            // windows from appearing and disappearing.
            let crop_bounds =
                if cull && (self.workspace_switch.is_some() || self.overview_progress.is_some()) {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, 0)),
                        Size::from((i32::MAX, height)),
                    )
                } else {
                    Rectangle::new(
                        Point::from((-i32::MAX / 2, -i32::MAX / 2)),
                        Size::from((i32::MAX, i32::MAX)),
                    )
                };

            let output_geo = Rectangle::from_size(self.view_size);
            for (ws, geo) in self.workspaces.iter().zip(self.workspaces_render_geo()) {
                if cull && geo.intersection(output_geo).is_none() {
                    continue;
                }

                // Macro instead of closure because ws and insert hint have different elem types.
                macro_rules! push {
                    () => {{
                        &mut |elem| {
                            let elem = CropRenderElement::from_element(elem, scale, crop_bounds);
                            if let Some(elem) = elem {
                                let elem = MonitorInnerRenderElement::from(elem);
                                push(scale_relocate(geo, elem));
                            }
                        }
                    }};
                }

                let xray_pos = XrayPos::new(geo.loc, zoom);

                // The grid overview replaces the normal per-layer rendering for its workspace;
                // it rendered in the first pass above.
                if ws.is_grid_overview_open() || ws.is_grid_overview_animation() {
                    continue;
                }

                match pass {
                    1 => {
                        ws.render_floating(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::MovingBetweenWorkspaces,
                            push!(),
                        );
                    }
                    2 => {
                        let insert_hint_loc = insert_hint_render_loc
                            .filter(|loc| loc.workspace == InsertWorkspace::Existing(ws.id()));

                        // The insert hint goes above the scrolling windows. When scrolling tiles
                        // are above the floating windows, put the hint on top of them.
                        let tiles_above_floating = ws.tiles_above_floating();
                        if tiles_above_floating {
                            if let Some(loc) = insert_hint_loc {
                                self.insert_hint_element.render(
                                    ctx.renderer,
                                    loc.location,
                                    push!(),
                                );
                            }

                            ws.render_scrolling_above_floating(
                                ctx.r(),
                                xray_pos,
                                focus_ring,
                                push!(),
                            );
                        }

                        ws.render_floating(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::Normal,
                            push!(),
                        );

                        if !tiles_above_floating {
                            if let Some(loc) = insert_hint_loc {
                                self.insert_hint_element.render(
                                    ctx.renderer,
                                    loc.location,
                                    push!(),
                                );
                            }
                        }
                    }
                    3 => {
                        ws.render_scrolling(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::MovingBetweenWorkspaces,
                            push!(),
                        );
                    }
                    _ => {
                        ws.render_scrolling(
                            ctx.r(),
                            xray_pos,
                            focus_ring,
                            RenderLayer::Normal,
                            push!(),
                        );
                    }
                }
            }
        }
    }

    /// Renders live workspace thumbnails into the workspace-strip cards.
    ///
    /// Elements are pushed in reverse draw order: thumbnails first, then the strip band background
    /// (so the band sits beneath the thumbnails), while the caller pushes the chip overlay before
    /// this call so tints/borders land on top.
    pub fn render_workspace_strip_previews<R: NiriRenderer>(
        &self,
        mut ctx: RenderCtx<R>,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
        // Dragged preview window and the strip card index under the pointer, if any.
        drag: Option<(&W::Id, usize)>,
    ) where
        UniversalTextureRenderElement: RenderElement<R>,
        LayoutElementRenderElement<R>: RenderElement<R>,
        R::Error: Send + Sync + 'static,
        TileRenderElement<R>: RenderElement<R>,
    {
        if !self.workspace_strip_enabled() {
            return;
        }
        let Some((_band, cards)) = self.workspace_strip_layout() else {
            return;
        };

        let scale = self.scale.fractional_scale();
        let view = self.view_size;
        let crop_bounds = Rectangle::from_size(view).to_physical_precise_round(scale);

        for (idx, card, _empty) in cards {
            let Some(ws) = self.workspaces.get(idx) else {
                continue;
            };

            let thumb_scale = (card.size.w / view.w.max(1.)).min(card.size.h / view.h.max(1.));
            let off_x = card.loc.x + (card.size.w - view.w * thumb_scale) / 2.;
            let off_y = card.loc.y + (card.size.h - view.h * thumb_scale) / 2.;
            let loc_phys = Point::from((off_x, off_y)).to_physical_precise_round(scale);

            let xray_pos = XrayPos::default();
            let mut push_ws = |elem: WorkspaceRenderElement<R>| {
                let Some(elem) = CropRenderElement::from_element(elem, scale, crop_bounds) else {
                    return;
                };
                let elem = MonitorInnerRenderElement::from(elem);
                let elem =
                    OverviewRescaleRenderElement::from_element(elem, Point::from((0, 0)), thumb_scale);
                let elem =
                    RelocateRenderElement::from_element(elem, loc_phys, Relocate::Relative);
                push(elem);
            };
            if ws.has_windows() {
                ws.render_scrolling(ctx.r(), xray_pos, false, RenderLayer::Normal, &mut push_ws);
                ws.render_floating(ctx.r(), xray_pos, false, RenderLayer::Normal, &mut push_ws);
            }

            // Drop preview: draw the dragged window's real content inside the hovered card,
            // unless that card is the dragged window's own workspace (hymission).
            let drag_ws = drag.and_then(|(drag_window, _)| {
                self.workspaces
                    .iter()
                    .find_map(|w| w.has_window(drag_window).then(|| w.id()))
            });
            if drag.is_some_and(|(_, hovered)| hovered == idx) && drag_ws != Some(ws.id()) {
                if let Some((drag_window, _)) = drag {
                    let tile = self.workspaces.iter().find_map(|ws| {
                        ws.tiles_with_render_positions()
                            .find(|(tile, _, _)| tile.window().id() == drag_window)
                            .map(|(tile, pos, _)| (tile, pos))
                    });
                    if let Some((tile, tile_pos)) = tile {
                        let xray_pos = XrayPos::default();
                        tile.render(ctx.r(), tile_pos, xray_pos, false, &mut |elem| {
                            let elem: super::scrolling::ScrollingSpaceRenderElement<R> =
                                elem.into();
                            let elem: WorkspaceRenderElement<R> = elem.into();
                            push_ws(elem);
                        });
                    }
                }
            }
        }

    }

    pub fn render_workspace_shadows<R: NiriRenderer>(
        &self,
        renderer: &mut R,
        push: &mut dyn FnMut(MonitorRenderElement<R>),
    ) {
        let Some(progress) = self.overview_progress.as_ref().map(|p| p.clamped_value()) else {
            return;
        };
        let alpha = progress.clamp(0., 1.) as f32;

        let _span = tracy_client::span!("Monitor::render_workspace_shadows");

        let scale = self.scale.fractional_scale();
        let zoom = self.overview_zoom();

        for (ws, geo) in self.workspaces_with_render_geo() {
            ws.render_shadow(renderer, &mut |elem| {
                let elem = elem.with_alpha(alpha);
                let elem = MonitorInnerRenderElement::Shadow(elem);
                let elem =
                    OverviewRescaleRenderElement::from_element(elem, Point::from((0, 0)), zoom);
                let elem = RelocateRenderElement::from_element(
                    elem,
                    geo.loc.to_physical_precise_round(scale),
                    Relocate::Relative,
                );
                push(elem);
            });
        }
    }

    pub fn workspace_switch_gesture_begin(&mut self, is_touchpad: bool) {
        let center_idx = self.active_workspace_idx;
        let current_idx = self.workspace_render_idx();

        let gesture = WorkspaceSwitchGesture {
            center_idx,
            start_idx: current_idx,
            current_idx,
            animation: None,
            tracker: SwipeTracker::new(),
            is_touchpad,
            is_clamped: !self.overview_open,
            dnd_last_event_time: None,
            dnd_nonzero_start_time: None,
        };
        self.workspace_switch = Some(WorkspaceSwitch::Gesture(gesture));
    }

    pub fn dnd_scroll_gesture_begin(&mut self) {
        if let Some(WorkspaceSwitch::Gesture(WorkspaceSwitchGesture {
            dnd_last_event_time: Some(_),
            ..
        })) = &self.workspace_switch
        {
            // Already active.
            return;
        }

        if !self.overview_open {
            // This gesture is only for the overview.
            return;
        }

        let center_idx = self.active_workspace_idx;
        let current_idx = self.workspace_render_idx();

        let gesture = WorkspaceSwitchGesture {
            center_idx,
            start_idx: current_idx,
            current_idx,
            animation: None,
            tracker: SwipeTracker::new(),
            is_touchpad: false,
            is_clamped: false,
            dnd_last_event_time: Some(self.clock.now_unadjusted()),
            dnd_nonzero_start_time: None,
        };
        self.workspace_switch = Some(WorkspaceSwitch::Gesture(gesture));
    }

    pub fn workspace_switch_gesture_update(
        &mut self,
        delta_y: f64,
        timestamp: Duration,
        is_touchpad: bool,
    ) -> Option<bool> {
        let Some(WorkspaceSwitch::Gesture(gesture)) = &self.workspace_switch else {
            return None;
        };

        if gesture.is_touchpad != is_touchpad || gesture.dnd_last_event_time.is_some() {
            return None;
        }

        let zoom = self.overview_zoom();
        let total_height = if gesture.is_touchpad {
            WORKSPACE_GESTURE_MOVEMENT
        } else {
            self.workspace_size_with_gap(1.).h
        };

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return None;
        };

        // Reduce the effect of zoom on the touchpad somewhat.
        let delta_scale = if gesture.is_touchpad {
            (zoom - 1.) / 2.5 + 1.
        } else {
            zoom
        };

        let delta_y = delta_y / delta_scale;
        let mut rubber_band = WORKSPACE_GESTURE_RUBBER_BAND;
        rubber_band.limit /= zoom;

        gesture.tracker.push(delta_y, timestamp);

        let pos = gesture.tracker.pos() / total_height;

        let (min, max) = gesture.min_max(self.workspaces.len());
        let new_idx = gesture.start_idx + pos;
        let new_idx = rubber_band.clamp(min, max, new_idx);

        if gesture.current_idx == new_idx {
            return Some(false);
        }

        gesture.current_idx = new_idx;
        Some(true)
    }

    pub fn dnd_scroll_gesture_scroll(&mut self, pos: Point<f64, Logical>, speed: f64) -> bool {
        let zoom = self.overview_zoom();

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return false;
        };

        let Some(last_time) = gesture.dnd_last_event_time else {
            // Not a DnD scroll.
            return false;
        };

        let config = &self.options.gestures.dnd_edge_workspace_switch;
        let trigger_height = config.trigger_height;

        // Restrict the scrolling horizontally to the strip of workspaces to avoid unwanted trigger
        // after using the hot corner or during horizontal scroll.
        let width = self.view_size.w * zoom;
        let x = pos.x - (self.view_size.w - width) / 2.;

        // Consider the working area so layer-shell docks and such don't prevent scrolling.
        let y = pos.y - self.working_area.loc.y;
        let height = self.working_area.size.h;

        let y = y.clamp(0., height);
        let trigger_height = trigger_height.clamp(0., height / 2.);

        let delta = if x < 0. || width <= x {
            // Outside the bounds horizontally.
            0.
        } else if y < trigger_height {
            -(trigger_height - y)
        } else if height - y < trigger_height {
            trigger_height - (height - y)
        } else {
            0.
        };

        let delta = if trigger_height < 0.01 {
            // Sanity check for trigger-height 0 or small window sizes.
            0.
        } else {
            // Normalize to [0, 1].
            delta / trigger_height
        };
        let delta = delta * speed;

        let now = self.clock.now_unadjusted();
        gesture.dnd_last_event_time = Some(now);

        if delta == 0. {
            // We're outside the scrolling zone.
            gesture.dnd_nonzero_start_time = None;
            return false;
        }

        let nonzero_start = *gesture.dnd_nonzero_start_time.get_or_insert(now);

        // Delay starting the gesture a bit to avoid unwanted movement when dragging across
        // monitors.
        let delay = Duration::from_millis(u64::from(config.delay_ms));
        if now.saturating_sub(nonzero_start) < delay {
            return true;
        }

        let time_delta = now.saturating_sub(last_time).as_secs_f64();

        let delta = delta * time_delta * config.max_speed;

        gesture.tracker.push(delta, now);

        let total_height = WORKSPACE_DND_EDGE_SCROLL_MOVEMENT;
        let pos = gesture.tracker.pos() / total_height;
        let unclamped = gesture.start_idx + pos;

        let (min, max) = gesture.min_max(self.workspaces.len());
        let clamped = unclamped.clamp(min, max);

        // Make sure that DnD scrolling too much outside the min/max does not "build up".
        gesture.start_idx += clamped - unclamped;
        gesture.current_idx = clamped;

        true
    }

    pub fn workspace_switch_gesture_end(&mut self, is_touchpad: Option<bool>) -> bool {
        let Some(WorkspaceSwitch::Gesture(gesture)) = &self.workspace_switch else {
            return false;
        };

        if is_touchpad.is_some_and(|x| gesture.is_touchpad != x) {
            return false;
        }

        let zoom = self.overview_zoom();
        let total_height = if gesture.dnd_last_event_time.is_some() {
            WORKSPACE_DND_EDGE_SCROLL_MOVEMENT
        } else if gesture.is_touchpad {
            WORKSPACE_GESTURE_MOVEMENT
        } else {
            self.workspace_size_with_gap(1.).h
        };

        let Some(WorkspaceSwitch::Gesture(gesture)) = &mut self.workspace_switch else {
            return false;
        };

        // Take into account any idle time between the last event and now.
        let now = self.clock.now_unadjusted();
        gesture.tracker.push(0., now);

        let mut rubber_band = WORKSPACE_GESTURE_RUBBER_BAND;
        rubber_band.limit /= zoom;

        let mut velocity = gesture.tracker.velocity() / total_height;
        let current_pos = gesture.tracker.pos() / total_height;
        let pos = gesture.tracker.projected_end_pos() / total_height;

        let (min, max) = gesture.min_max(self.workspaces.len());
        let new_idx = gesture.start_idx + pos;

        let new_idx = new_idx.clamp(min, max);
        let new_idx = new_idx.round() as usize;

        velocity *= rubber_band.clamp_derivative(min, max, gesture.start_idx + current_pos);

        if self.active_workspace_idx != new_idx {
            self.previous_workspace_id = Some(self.workspaces[self.active_workspace_idx].id());
        }

        self.active_workspace_idx = new_idx;
        self.workspace_switch = Some(WorkspaceSwitch::Animation(Animation::new(
            self.clock.clone(),
            gesture.current_idx,
            new_idx as f64,
            velocity,
            self.options.animations.workspace_switch.0,
        )));

        true
    }

    pub fn dnd_scroll_gesture_end(&mut self) {
        if !matches!(
            self.workspace_switch,
            Some(WorkspaceSwitch::Gesture(WorkspaceSwitchGesture {
                dnd_last_event_time: Some(_),
                ..
            }))
        ) {
            // Not a DnD scroll.
            return;
        };

        self.workspace_switch_gesture_end(None);
    }

    pub fn scale(&self) -> smithay::output::Scale {
        self.scale
    }

    pub fn view_size(&self) -> Size<f64, Logical> {
        self.view_size
    }

    pub fn working_area(&self) -> Rectangle<f64, Logical> {
        self.working_area
    }

    pub fn layout_config(&self) -> Option<&niri_config::LayoutPart> {
        self.layout_config.as_ref()
    }

    #[cfg(test)]
    pub(super) fn verify_invariants(&self) {
        use approx::assert_abs_diff_eq;

        let options =
            Options::clone(&self.base_options).with_merged_layout(self.layout_config.as_ref());
        assert_eq!(&*self.options, &options);

        assert!(
            !self.workspaces.is_empty(),
            "monitor must have at least one workspace"
        );
        assert!(self.active_workspace_idx < self.workspaces.len());

        for ws in &self.workspaces {
            if ws.is_grid_overview_open() {
                assert!(
                    self.grid_overview_open,
                    "a workspace grid overview can only be open on a monitor with an open grid"
                );
            } else if self.grid_overview_open {
                assert!(
                    !ws.has_windows(),
                    "on a monitor with an open grid, every workspace with windows must show it"
                );
            }
        }

        if let Some(WorkspaceSwitch::Animation(anim)) = &self.workspace_switch {
            let before_idx = anim.from() as usize;
            let after_idx = anim.to() as usize;

            assert!(before_idx < self.workspaces.len());
            assert!(after_idx < self.workspaces.len());
        }

        assert!(
            !self.workspaces.last().unwrap().has_windows(),
            "monitor must have an empty workspace in the end"
        );
        if self.options.layout.empty_workspace_above_first {
            assert!(
                !self.workspaces.first().unwrap().has_windows(),
                "first workspace must be empty when empty_workspace_above_first is set"
            )
        }

        assert!(
            self.workspaces.last().unwrap().name.is_none(),
            "monitor must have an unnamed workspace in the end"
        );
        if self.options.layout.empty_workspace_above_first {
            assert!(
                self.workspaces.first().unwrap().name.is_none(),
                "first workspace must be unnamed when empty_workspace_above_first is set"
            )
        }

        if self.options.layout.empty_workspace_above_first {
            assert!(
                self.workspaces.len() != 2,
                "if empty_workspace_above_first is set there must be just 1 or 3+ workspaces"
            )
        }

        // If there's no workspace switch in progress, there can't be any non-last non-active
        // empty workspaces. If empty_workspace_above_first is set then the first workspace
        // will be empty too.
        let pre_skip = if self.options.layout.empty_workspace_above_first {
            1
        } else {
            0
        };
        if self.workspace_switch.is_none() {
            for (idx, ws) in self
                .workspaces
                .iter()
                .enumerate()
                .skip(pre_skip)
                .rev()
                // skip last
                .skip(1)
            {
                if idx != self.active_workspace_idx {
                    assert!(
                        ws.has_windows_or_name(),
                        "non-active workspace can't be empty and unnamed except the last one"
                    );
                }
            }
        }

        for workspace in &self.workspaces {
            assert_eq!(self.clock, workspace.clock);

            assert_eq!(
                self.scale().integer_scale(),
                workspace.scale().integer_scale()
            );
            assert_eq!(
                self.scale().fractional_scale(),
                workspace.scale().fractional_scale()
            );
            assert_eq!(self.view_size, workspace.view_size());
            assert_eq!(self.working_area, workspace.working_area());

            assert_eq!(
                workspace.base_options, self.options,
                "workspace options must be synchronized with monitor"
            );
        }

        let scale = self.scale().fractional_scale();
        let iter = self.workspaces_with_render_geo();
        for (_ws, ws_geo) in iter {
            let pos = ws_geo.loc;
            let rounded_pos = pos.to_physical_precise_round(scale).to_logical(scale);

            // Workspace positions must be rounded to physical pixels.
            assert_abs_diff_eq!(pos.x, rounded_pos.x, epsilon = 1e-5);
            assert_abs_diff_eq!(pos.y, rounded_pos.y, epsilon = 1e-5);
        }
    }
}
