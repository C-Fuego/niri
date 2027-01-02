//! Spatial pick-label routing, ported from hymission's `overview_logic.cpp`.
//!
//! Windows are assigned to keyboard "slots" (a key's center, or a key plus a neighbor
//! direction for chords) with a minimum-cost assignment, so the label shown on a preview
//! matches its physical position on the keyboard.

use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpatialPickDirection {
    Center,
    Left,
    Right,
    Up,
    Down,
}

#[derive(Debug, Clone, Copy, Default)]
pub struct SpatialPickPoint {
    pub x: f64,
    pub y: f64,
}

#[derive(Debug, Clone, Copy)]
pub struct SpatialPickKey {
    pub label: char,
    pub x: f64,
    pub y: f64,
}

pub fn spatial_pick_keys() -> &'static [SpatialPickKey] {
    static KEYS: OnceLock<Vec<SpatialPickKey>> = OnceLock::new();
    KEYS.get_or_init(|| {
        // Physical ANSI positions, including punctuation (same table as hymission).
        let mut keys = Vec::with_capacity(48);
        let mut push_row = |chars: &str, first_x: f64, step: f64, y: f64| {
            for (i, c) in chars.chars().enumerate() {
                keys.push(SpatialPickKey {
                    label: c,
                    x: (first_x + i as f64 * step) / 15.0,
                    y,
                });
            }
        };
        // Row 0: ` 1 2 3 4 5 6 7 8 9 0 - =
        push_row("`1234567890-=", 0.5, 1.0, 0.5 / 4.0);
        // Row 1: Q W E R T Y U I O P [ ] \
        push_row("QWERTYUIOP[]\\", 2.0, 1.0, 1.5 / 4.0);
        // Row 2: A S D F G H J K L ; '
        push_row("ASDFGHJKL;'", 2.25, 1.0, 2.5 / 4.0);
        // Row 3: Z X C V B N M , . /
        push_row("ZXCVBNM,./", 2.75, 1.0, 3.5 / 4.0);
        keys
    })
}

pub fn spatial_pick_key_index(label: char) -> Option<usize> {
    let label = label.to_ascii_uppercase();
    spatial_pick_keys()
        .iter()
        .position(|key| key.label == label)
}

pub fn spatial_pick_direction_for_keys(
    primary_key_index: usize,
    secondary_key_index: usize,
) -> Option<SpatialPickDirection> {
    let keys = spatial_pick_keys();
    if primary_key_index >= keys.len() || secondary_key_index >= keys.len() {
        return None;
    }
    if primary_key_index == secondary_key_index {
        return Some(SpatialPickDirection::Center);
    }

    let dx = keys[secondary_key_index].x - keys[primary_key_index].x;
    let dy = keys[secondary_key_index].y - keys[primary_key_index].y;
    const EPSILON: f64 = 1e-9;
    const KEY_X: f64 = 1.0 / 15.0;
    const KEY_Y: f64 = 1.0 / 4.0;

    if dy.abs() <= EPSILON && (dx.abs() - KEY_X).abs() <= EPSILON {
        return Some(if dx < 0.0 {
            SpatialPickDirection::Left
        } else {
            SpatialPickDirection::Right
        });
    }

    if (dy.abs() - KEY_Y).abs() <= EPSILON && dx.abs() <= 0.75 / 15.0 + EPSILON {
        return Some(if dy < 0.0 {
            SpatialPickDirection::Up
        } else {
            SpatialPickDirection::Down
        });
    }

    None
}

#[derive(Debug, Clone, Copy)]
struct SpatialPickSlot {
    primary_key_index: usize,
    direction: SpatialPickDirection,
    canonical_secondary_key_index: usize,
    x: f64,
    y: f64,
}

fn spatial_pick_slots() -> &'static [SpatialPickSlot] {
    static SLOTS: OnceLock<Vec<SpatialPickSlot>> = OnceLock::new();
    SLOTS.get_or_init(|| {
        let keys = spatial_pick_keys();
        let mut slots = Vec::with_capacity(keys.len() * 5);

        for primary in 0..keys.len() {
            slots.push(SpatialPickSlot {
                primary_key_index: primary,
                direction: SpatialPickDirection::Center,
                canonical_secondary_key_index: primary,
                x: keys[primary].x,
                y: keys[primary].y,
            });
        }

        let directions = [
            SpatialPickDirection::Left,
            SpatialPickDirection::Right,
            SpatialPickDirection::Up,
            SpatialPickDirection::Down,
        ];

        for primary in 0..keys.len() {
            for direction in directions {
                let mut canonical: Option<usize> = None;
                let mut best_distance = f64::INFINITY;
                for secondary in 0..keys.len() {
                    if spatial_pick_direction_for_keys(primary, secondary) != Some(direction) {
                        continue;
                    }
                    let dx = keys[secondary].x - keys[primary].x;
                    let dy = keys[secondary].y - keys[primary].y;
                    let distance = dx * dx + dy * dy;
                    if canonical.is_none()
                        || distance < best_distance
                        || (distance == best_distance && secondary < canonical.unwrap())
                    {
                        canonical = Some(secondary);
                        best_distance = distance;
                    }
                }

                let Some(secondary) = canonical else {
                    continue;
                };
                slots.push(SpatialPickSlot {
                    primary_key_index: primary,
                    direction,
                    canonical_secondary_key_index: secondary,
                    x: keys[secondary].x,
                    y: keys[secondary].y,
                });
            }
        }

        slots
    })
}

/// Hungarian algorithm (minimum-cost assignment) for `rows <= cols`.
/// Returns the assigned column for each row, or an empty vec on failure.
fn minimum_cost_assignment(costs: &[Vec<f64>]) -> Vec<usize> {
    if costs.is_empty() || costs[0].is_empty() || costs.len() > costs[0].len() {
        return Vec::new();
    }
    let rows = costs.len();
    let cols = costs[0].len();
    if costs
        .iter()
        .any(|row| row.len() != cols || row.iter().any(|v| !v.is_finite()))
    {
        return Vec::new();
    }

    let mut u = vec![0.0; rows + 1];
    let mut v = vec![0.0; cols + 1];
    let mut p = vec![0usize; cols + 1];
    let mut way = vec![0usize; cols + 1];

    for row in 1..=rows {
        p[0] = row;
        let mut current_column = 0usize;
        let mut min_value = vec![f64::INFINITY; cols + 1];
        let mut used = vec![false; cols + 1];

        let mut iterations = 0usize;
        loop {
            iterations += 1;
            if iterations > cols {
                return Vec::new();
            }
            used[current_column] = true;
            let current_row = p[current_column];
            let mut delta = f64::INFINITY;
            let mut next_column = 0usize;

            for column in 1..=cols {
                if used[column] {
                    continue;
                }
                let current = costs[current_row - 1][column - 1] - u[current_row] - v[column];
                if !current.is_finite() {
                    return Vec::new();
                }
                if current < min_value[column] {
                    min_value[column] = current;
                    way[column] = current_column;
                }
                if min_value[column] < delta
                    || (min_value[column] == delta && column < next_column)
                {
                    delta = min_value[column];
                    next_column = column;
                }
            }

            if next_column == 0 || !delta.is_finite() {
                return Vec::new();
            }

            for column in 0..=cols {
                if used[column] {
                    u[p[column]] += delta;
                    v[column] -= delta;
                } else {
                    min_value[column] -= delta;
                }
            }

            current_column = next_column;
            if p[current_column] == 0 {
                break;
            }
        }

        iterations = 0;
        loop {
            iterations += 1;
            if iterations > cols {
                return Vec::new();
            }
            let previous_column = way[current_column];
            p[current_column] = p[previous_column];
            current_column = previous_column;
            if current_column == 0 {
                break;
            }
        }
    }

    let mut assignment = vec![cols; rows];
    for column in 1..=cols {
        if p[column] != 0 {
            assignment[p[column] - 1] = column - 1;
        }
    }
    assignment
}

#[derive(Debug, Clone, Copy)]
pub struct SpatialPickRoute {
    pub window_index: usize,
    pub primary_key_index: usize,
    pub direction: SpatialPickDirection,
    pub canonical_secondary_key_index: usize,
}

#[derive(Debug, Clone, Default)]
pub struct SpatialPickMap {
    pub routes: Vec<SpatialPickRoute>,
    pub nearest_window_by_key: Vec<Option<usize>>,
}

pub fn compute_spatial_pick_map(window_centers: &[SpatialPickPoint]) -> SpatialPickMap {
    let finite_centers: Vec<SpatialPickPoint> = window_centers
        .iter()
        .copied()
        .filter(|p| p.x.is_finite() && p.y.is_finite())
        .collect();
    if finite_centers.len() != window_centers.len() {
        let indices: Vec<usize> = window_centers
            .iter()
            .enumerate()
            .filter(|(_, p)| p.x.is_finite() && p.y.is_finite())
            .map(|(i, _)| i)
            .collect();
        let mut result = compute_spatial_pick_map(&finite_centers);
        for route in &mut result.routes {
            route.window_index = indices[route.window_index];
        }
        for nearest in &mut result.nearest_window_by_key {
            if let Some(index) = nearest {
                *index = indices[*index];
            }
        }
        return result;
    }

    let keys = spatial_pick_keys();
    let mut result = SpatialPickMap {
        routes: Vec::new(),
        nearest_window_by_key: vec![None; keys.len()],
    };
    if window_centers.is_empty() {
        return result;
    }

    for (key_index, key) in keys.iter().enumerate() {
        let mut nearest: Option<usize> = None;
        let mut nearest_distance = f64::INFINITY;
        for (window_index, center) in window_centers.iter().enumerate() {
            let dx = center.x - key.x;
            let dy = center.y - key.y;
            let distance = dx * dx + dy * dy;
            if distance < nearest_distance {
                nearest = Some(window_index);
                nearest_distance = distance;
            }
        }
        result.nearest_window_by_key[key_index] = nearest;
    }

    let slots = spatial_pick_slots();
    if slots.is_empty() {
        return result;
    }

    let route_cost = |window_index: usize, slot_index: usize| {
        let dx = window_centers[window_index].x - slots[slot_index].x;
        let dy = window_centers[window_index].y - slots[slot_index].y;
        let direction_penalty = if slots[slot_index].direction == SpatialPickDirection::Center {
            0.0
        } else {
            4.0
        };
        direction_penalty
            + dx * dx
            + dy * dy
            + slot_index as f64 * 1e-10
            + window_index as f64 * 1e-12
    };

    let mut slot_for_window: Vec<Option<usize>> = vec![None; window_centers.len()];
    if window_centers.len() <= slots.len() {
        let costs: Vec<Vec<f64>> = (0..window_centers.len())
            .map(|window_index| {
                (0..slots.len())
                    .map(|slot_index| route_cost(window_index, slot_index))
                    .collect()
            })
            .collect();
        let assignment = minimum_cost_assignment(&costs);
        for (window_index, &slot_index) in assignment.iter().enumerate() {
            slot_for_window[window_index] = Some(slot_index);
        }
    } else {
        let costs: Vec<Vec<f64>> = (0..slots.len())
            .map(|slot_index| {
                (0..window_centers.len())
                    .map(|window_index| route_cost(window_index, slot_index))
                    .collect()
            })
            .collect();
        let assignment = minimum_cost_assignment(&costs);
        for (slot_index, &window_index) in assignment.iter().enumerate() {
            slot_for_window[window_index] = Some(slot_index);
        }
    }

    for (window_index, slot) in slot_for_window.iter().enumerate() {
        let Some(slot_index) = *slot else {
            continue;
        };
        let slot = slots[slot_index];
        result.routes.push(SpatialPickRoute {
            window_index,
            primary_key_index: slot.primary_key_index,
            direction: slot.direction,
            canonical_secondary_key_index: slot.canonical_secondary_key_index,
        });
    }

    result
}

pub fn spatial_pick_route_count(map: &SpatialPickMap, primary_key_index: usize) -> usize {
    map.routes
        .iter()
        .filter(|route| route.primary_key_index == primary_key_index)
        .count()
}

/// Resolve a primary key: one route -> that window; several routes -> `None` (chord needed);
/// no route -> nearest window to that key.
pub fn resolve_spatial_pick_primary(map: &SpatialPickMap, primary_key_index: usize) -> Option<usize> {
    let mut route = None;
    let mut route_count = 0usize;
    for candidate in &map.routes {
        if candidate.primary_key_index != primary_key_index {
            continue;
        }
        route = Some(candidate.window_index);
        route_count += 1;
    }

    if route_count == 1 {
        return route;
    }
    if route_count > 1 {
        return None;
    }
    map.nearest_window_by_key.get(primary_key_index).copied().flatten()
}

pub fn resolve_spatial_pick_chord(
    map: &SpatialPickMap,
    primary_key_index: usize,
    secondary_key_index: usize,
) -> Option<usize> {
    let direction = spatial_pick_direction_for_keys(primary_key_index, secondary_key_index)?;
    map.routes
        .iter()
        .find(|candidate| {
            candidate.primary_key_index == primary_key_index && candidate.direction == direction
        })
        .map(|route| route.window_index)
}

/// Display label for a route: the primary key's label, plus the canonical secondary key's
/// label when several windows share that primary key (a chord).
pub fn spatial_pick_label(map: &SpatialPickMap, route: &SpatialPickRoute) -> String {
    let keys = spatial_pick_keys();
    let Some(primary) = keys.get(route.primary_key_index) else {
        return String::new();
    };
    let mut label = primary.label.to_string();
    let group_size = spatial_pick_route_count(map, route.primary_key_index);
    if group_size > 1 {
        if let Some(secondary) = keys.get(route.canonical_secondary_key_index) {
            label.push(secondary.label);
        }
    }
    label
}
