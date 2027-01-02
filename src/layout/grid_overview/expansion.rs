//! Preview expansion geometry for hovered/selected grid cells.
//!
//! Ported from hymission's `overview_expansion.hpp`: the selected preview scales up around its
//! center, nearby peers are pushed radially away while preserving their relative order and never
//! overlapping, and if the preferred scale doesn't fit, a binary search finds the largest that
//! does.

use smithay::utils::{Logical, Point, Rectangle, Size};

pub struct Result {
    pub targets: Vec<Rectangle<f64, Logical>>,
    pub applied_scale: f64,
}

type Rect = Rectangle<f64, Logical>;

fn make_rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rectangle::new(Point::from((x, y)), Size::from((w.max(1.), h.max(1.))))
}

fn center(rect: &Rect) -> Point<f64, Logical> {
    Point::from((
        rect.loc.x + rect.size.w / 2.,
        rect.loc.y + rect.size.h / 2.,
    ))
}

fn translate(rect: &Rect, dx: f64, dy: f64) -> Rect {
    make_rect(rect.loc.x + dx, rect.loc.y + dy, rect.size.w, rect.size.h)
}

fn scale_around_center(rect: &Rect, scale: f64) -> Rect {
    let s = scale.max(0.);
    let w = rect.size.w * s;
    let h = rect.size.h * s;
    let c = center(rect);
    make_rect(c.x - w * 0.5, c.y - h * 0.5, w, h)
}

fn clamp_inside(rect: &Rect, bounds: &Rect) -> Rect {
    let w = rect.size.w.min(bounds.size.w);
    let h = rect.size.h.min(bounds.size.h);
    let mut x = rect.loc.x;
    let mut y = rect.loc.y;
    if x < bounds.loc.x {
        x = bounds.loc.x;
    }
    if x + w > bounds.loc.x + bounds.size.w {
        x = bounds.loc.x + bounds.size.w - w;
    }
    if y < bounds.loc.y {
        y = bounds.loc.y;
    }
    if y + h > bounds.loc.y + bounds.size.h {
        y = bounds.loc.y + bounds.size.h - h;
    }
    make_rect(x, y, w, h)
}

fn fits_inside(rect: &Rect, bounds: &Rect) -> bool {
    const EPSILON: f64 = 0.5;
    rect.loc.x >= bounds.loc.x - EPSILON
        && rect.loc.y >= bounds.loc.y - EPSILON
        && rect.loc.x + rect.size.w <= bounds.loc.x + bounds.size.w + EPSILON
        && rect.loc.y + rect.size.h <= bounds.loc.y + bounds.size.h + EPSILON
}

fn max_centered_scale_for_bounds(rect: &Rect, bounds: &Rect) -> f64 {
    if rect.size.w <= 1. || rect.size.h <= 1. {
        return 1.;
    }
    let c = center(rect);
    let half_w = 0f64.max((c.x - bounds.loc.x).min(bounds.loc.x + bounds.size.w - c.x));
    let half_h = 0f64.max((c.y - bounds.loc.y).min(bounds.loc.y + bounds.size.h - c.y));
    ((half_w * 2.) / rect.size.w)
        .min((half_h * 2.) / rect.size.h)
        .max(1.)
}

fn max_centered_scale_for_per_side_growth(rect: &Rect, grow_x: f64, grow_y: f64) -> f64 {
    if rect.size.w <= 1. || rect.size.h <= 1. {
        return 1.;
    }
    let sx = 1. + grow_x.max(0.) * 2. / rect.size.w;
    let sy = 1. + grow_y.max(0.) * 2. / rect.size.h;
    sx.min(sy).max(1.)
}

fn edge_motion_affinity(rect: &Rect, bounds: &Rect) -> (f64, f64, f64) {
    if bounds.size.w <= 1. || bounds.size.h <= 1. {
        return (0., 0., 0.);
    }
    let c = center(rect);
    let left = 0f64.max(c.x - bounds.loc.x);
    let right = 0f64.max(bounds.loc.x + bounds.size.w - c.x);
    let top = 0f64.max(c.y - bounds.loc.y);
    let bottom = 0f64.max(bounds.loc.y + bounds.size.h - c.y);
    let vertical_edge = (1. - left.min(right) / 1f64.max(bounds.size.w * 0.24)).clamp(0., 1.);
    let horizontal_edge = (1. - top.min(bottom) / 1f64.max(bounds.size.h * 0.24)).clamp(0., 1.);
    (vertical_edge, horizontal_edge, vertical_edge * horizontal_edge)
}

fn edge_aware_motion_distance2(source: &Rect, target: &Rect, bounds: &Rect) -> f64 {
    let (vertical_edge, horizontal_edge, corner) = edge_motion_affinity(source, bounds);
    let sc = center(source);
    let tc = center(target);
    let dx = tc.x - sc.x;
    let dy = tc.y - sc.y;
    let x_weight = 1. + vertical_edge * 7. + corner * 10.;
    let y_weight = 1. + horizontal_edge * 7. + corner * 10.;
    dx * dx * x_weight + dy * dy * y_weight
}

fn inflate(rect: &Rect, amount_x: f64, amount_y: f64) -> Rect {
    make_rect(
        rect.loc.x - amount_x,
        rect.loc.y - amount_y,
        rect.size.w + amount_x * 2.,
        rect.size.h + amount_y * 2.,
    )
}

fn overlaps(a: &Rect, b: &Rect) -> bool {
    a.loc.x < b.loc.x + b.size.w
        && a.loc.x + a.size.w > b.loc.x
        && a.loc.y < b.loc.y + b.size.h
        && a.loc.y + a.size.h > b.loc.y
}

fn overlap_exit_distance(
    moving: &Rect,
    obstacle: &Rect,
    dir_x: f64,
    dir_y: f64,
) -> Option<f64> {
    if !overlaps(moving, obstacle) {
        return Some(0.);
    }
    let mut exit: Option<f64> = None;
    let mut consider = |candidate: f64| {
        if candidate < 0. {
            return;
        }
        let candidate = candidate + 0.5;
        exit = Some(match exit {
            Some(e) => e.min(candidate),
            None => candidate,
        });
    };
    if dir_x > 0.001 {
        consider((obstacle.loc.x + obstacle.size.w - moving.loc.x) / dir_x);
    } else if dir_x < -0.001 {
        consider((moving.loc.x + moving.size.w - obstacle.loc.x) / -dir_x);
    }
    if dir_y > 0.001 {
        consider((obstacle.loc.y + obstacle.size.h - moving.loc.y) / dir_y);
    } else if dir_y < -0.001 {
        consider((moving.loc.y + moving.size.h - obstacle.loc.y) / -dir_y);
    }
    exit
}

fn preserves_pair_order(a: &Rect, b: &Rect, x: &Rect, y: &Rect) -> bool {
    const EPSILON: f64 = 1e-7;
    let ordered = |before: f64, after: f64| {
        if before > EPSILON {
            after >= 0.
        } else if before < -EPSILON {
            after <= 0.
        } else {
            true
        }
    };
    let ac = center(a);
    let bc = center(b);
    let xc = center(x);
    let yc = center(y);
    if !ordered(ac.x - bc.x, xc.x - yc.x) || !ordered(ac.y - bc.y, xc.y - yc.y) {
        return false;
    }
    if a.loc.x + a.size.w <= b.loc.x + EPSILON && x.loc.x + x.size.w > y.loc.x + EPSILON {
        return false;
    }
    if b.loc.x + b.size.w <= a.loc.x + EPSILON && y.loc.x + y.size.w > x.loc.x + EPSILON {
        return false;
    }
    if a.loc.y + a.size.h <= b.loc.y + EPSILON && x.loc.y + x.size.h > y.loc.y + EPSILON {
        return false;
    }
    if b.loc.y + b.size.h <= a.loc.y + EPSILON && y.loc.y + y.size.h > x.loc.y + EPSILON {
        return false;
    }
    true
}

fn preserves_order(reference: &[Rect], targets: &[Rect]) -> bool {
    if reference.len() != targets.len() {
        return false;
    }
    for i in 0..reference.len() {
        for j in 0..i {
            if !preserves_pair_order(&reference[i], &reference[j], &targets[i], &targets[j]) {
                return false;
            }
        }
    }
    true
}

struct Peer {
    index: usize,
    base: Rect,
    distance: f64,
}

struct ScaleContext<'a> {
    base_targets: &'a [Rect],
    order_targets: &'a [Rect],
    current_index: usize,
    peers: &'a [Peer],
    bounds: Rect,
    min_gap_x: f64,
    min_gap_y: f64,
    pressure_center: Point<f64, Logical>,
    ripple_radius: f64,
}

impl ScaleContext<'_> {
    fn try_apply_scale(&self, scale: f64) -> Option<(Vec<Rect>, f64)> {
        let mut out_targets = self.base_targets.to_vec();
        let mut max_shift = 0.;
        if scale <= 1. {
            return Some((out_targets, max_shift));
        }

        let selected_base = self.base_targets[self.current_index];
        let selected_target = scale_around_center(&selected_base, scale);
        if !fits_inside(&selected_target, &self.bounds) {
            return None;
        }
        out_targets[self.current_index] = selected_target;

        let pressure_gap = 1f64.max(self.min_gap_x).max(self.min_gap_y);
        let radial_pressure = pressure_gap.max(
            (selected_target.size.w - selected_base.size.w)
                .hypot(selected_target.size.h - selected_base.size.h)
                * 0.5
                + pressure_gap,
        );

        let mut placed: Vec<usize> = Vec::with_capacity(self.peers.len() + 1);
        placed.push(self.current_index);

        for peer in self.peers {
            let pc = center(&peer.base);
            let mut direction_x = pc.x - self.pressure_center.x;
            let mut direction_y = pc.y - self.pressure_center.y;
            let direction_length = direction_x.hypot(direction_y);
            if direction_length > 0.001 {
                direction_x /= direction_length;
                direction_y /= direction_length;
            } else {
                direction_x = if pc.x >= self.pressure_center.x { 1. } else { -1. };
                direction_y = if pc.y >= self.pressure_center.y { 1. } else { -1. };
                let fallback = direction_x.hypot(direction_y);
                if fallback <= 0.001 {
                    return None;
                }
                direction_x /= fallback;
                direction_y /= fallback;
            }

            let influence = (1. - peer.distance / 1f64.max(self.ripple_radius)).clamp(0., 1.);
            let eased_influence = influence * influence;
            let mut target = translate(
                &peer.base,
                direction_x * radial_pressure * eased_influence,
                direction_y * radial_pressure * eased_influence,
            );
            target = clamp_inside(&target, &self.bounds);

            let mut resolved: Option<Rect> = None;
            let mut resolved_score = f64::MAX;
            for (candidate_dir_x, candidate_dir_y) in
                self.motion_directions(peer, direction_x, direction_y)
            {
                let mut candidate = self.resolve_along_bearing(
                    target,
                    candidate_dir_x,
                    candidate_dir_y,
                    &placed,
                    &out_targets,
                );
                if candidate.is_none() {
                    candidate = self.resolve_along_bearing(
                        clamp_inside(&peer.base, &self.bounds),
                        candidate_dir_x,
                        candidate_dir_y,
                        &placed,
                        &out_targets,
                    );
                }
                let Some(candidate) = candidate else {
                    continue;
                };
                let keeps_order = placed.iter().all(|&obstacle_index| {
                    preserves_pair_order(
                        &self.order_targets[peer.index],
                        &self.order_targets[obstacle_index],
                        &candidate,
                        &out_targets[obstacle_index],
                    )
                });
                if !keeps_order {
                    continue;
                }
                let score = edge_aware_motion_distance2(&peer.base, &candidate, &self.bounds);
                if resolved.is_none() || score < resolved_score {
                    resolved = Some(candidate);
                    resolved_score = score;
                }
            }

            let resolved = resolved?;
            out_targets[peer.index] = resolved;
            placed.push(peer.index);
            max_shift = max_shift.max(
                (center(&resolved).x - pc.x).hypot(center(&resolved).y - pc.y),
            );
        }

        if !preserves_order(self.order_targets, &out_targets) {
            return None;
        }
        Some((out_targets, max_shift))
    }

    fn resolves_ok(&self, target: &Rect, placed: &[usize], out_targets: &[Rect]) -> bool {
        fits_inside(target, &self.bounds)
            && !placed.iter().any(|&obstacle| {
                overlaps(
                    target,
                    &inflate(&out_targets[obstacle], self.min_gap_x, self.min_gap_y),
                )
            })
    }

    fn resolve_along_bearing(
        &self,
        mut target: Rect,
        mut dir_x: f64,
        mut dir_y: f64,
        placed: &[usize],
        out_targets: &[Rect],
    ) -> Option<Rect> {
        for _ in 0..6 {
            let mut changed = false;
            for &obstacle_index in placed {
                let obstacle =
                    inflate(&out_targets[obstacle_index], self.min_gap_x, self.min_gap_y);
                if !overlaps(&target, &obstacle) {
                    continue;
                }
                if dir_x.abs() < 0.001 && dir_y.abs() < 0.001 {
                    dir_x = if center(&target).x >= self.pressure_center.x {
                        1.
                    } else {
                        -1.
                    };
                    dir_y = if center(&target).y >= self.pressure_center.y {
                        1.
                    } else {
                        -1.
                    };
                    let length = dir_x.hypot(dir_y);
                    if length <= 0.001 {
                        return None;
                    }
                    dir_x /= length;
                    dir_y /= length;
                }
                let exit = overlap_exit_distance(&target, &obstacle, dir_x, dir_y)?;
                target = translate(&target, dir_x * exit, dir_y * exit);
                target = clamp_inside(&target, &self.bounds);
                changed = true;
            }
            if !changed {
                break;
            }
        }
        if !self.resolves_ok(&target, placed, out_targets) {
            return None;
        }
        Some(target)
    }

    fn motion_directions(
        &self,
        peer: &Peer,
        radial_x: f64,
        radial_y: f64,
    ) -> Vec<(f64, f64)> {
        let mut directions: Vec<(f64, f64)> = Vec::with_capacity(10);
        let mut append = |dx: f64, dy: f64| {
            let length = dx.hypot(dy);
            if length <= 0.001 {
                return;
            }
            let dx = dx / length;
            let dy = dy / length;
            let duplicate = directions
                .iter()
                .any(|(ex, ey)| (ex - dx).abs() <= 0.001 && (ey - dy).abs() <= 0.001);
            if !duplicate {
                directions.push((dx, dy));
            }
        };

        let (vertical_edge, horizontal_edge, _) = edge_motion_affinity(&peer.base, &self.bounds);
        let pc = center(&peer.base);
        let away_x = if radial_x.abs() > 0.001 {
            radial_x
        } else if pc.x >= self.pressure_center.x {
            1.
        } else {
            -1.
        };
        let away_y = if radial_y.abs() > 0.001 {
            radial_y
        } else if pc.y >= self.pressure_center.y {
            1.
        } else {
            -1.
        };

        if vertical_edge > 0.15 {
            append(0., away_y);
            append(0., 1.);
            append(0., -1.);
        }
        if horizontal_edge > 0.15 {
            append(away_x, 0.);
            append(1., 0.);
            append(-1., 0.);
        }

        append(radial_x, radial_y);
        append(radial_x, 0.);
        append(0., radial_y);
        append(1., 0.);
        append(-1., 0.);
        append(0., 1.);
        append(0., -1.);
        directions
    }
}

/// Compute expanded targets. `base_targets` is the unexpanded layout, `order_targets` the frozen
/// slot order used to preserve relative placement, and `current_index` the entry to expand.
pub fn compute(
    base_targets: &[Rect],
    order_targets: &[Rect],
    current_index: usize,
    peer_indices: &[usize],
    bounds: Rect,
    preferred_scale: f64,
    gap: f64,
) -> Result {
    if base_targets.is_empty() || current_index >= base_targets.len() {
        return Result {
            targets: base_targets.to_vec(),
            applied_scale: 1.,
        };
    }

    let min_gap_x = (gap * 0.25).max(0.);
    let min_gap_y = (gap * 0.25).max(0.);
    let max_growth_x_per_side = (gap * 2.).max(0.);
    let max_growth_y_per_side = (gap * 2.).max(0.);

    let selected_base = base_targets[current_index];
    let scale_cap_by_growth = max_centered_scale_for_per_side_growth(
        &selected_base,
        max_growth_x_per_side,
        max_growth_y_per_side,
    );
    let scale_cap_by_bounds = max_centered_scale_for_bounds(&selected_base, &bounds);
    let scale_cap = preferred_scale
        .min(scale_cap_by_growth)
        .min(scale_cap_by_bounds)
        .max(1.);

    let pressure_center = center(&selected_base);
    let ripple_radius = (selected_base.size.w.hypot(selected_base.size.h) * 2.5)
        .max(bounds.size.w.hypot(bounds.size.h) * 0.55);

    let mut peers: Vec<Peer> = peer_indices
        .iter()
        .filter(|&&index| index != current_index && index < base_targets.len())
        .map(|&index| {
            let base = base_targets[index];
            let c = center(&base);
            Peer {
                index,
                base,
                distance: (c.x - pressure_center.x).hypot(c.y - pressure_center.y),
            }
        })
        .collect();
    peers.sort_by(|a, b| {
        a.distance
            .total_cmp(&b.distance)
            .then_with(|| a.index.cmp(&b.index))
    });

    let ctx = ScaleContext {
        base_targets,
        order_targets,
        current_index,
        peers: &peers,
        bounds,
        min_gap_x,
        min_gap_y,
        pressure_center,
        ripple_radius,
    };

    if let Some((targets, _)) = ctx.try_apply_scale(scale_cap) {
        return Result {
            targets,
            applied_scale: scale_cap,
        };
    }

    let mut best_targets = base_targets.to_vec();
    let mut applied_scale = 1.;
    let mut low = 1.;
    let mut high = scale_cap;
    for _ in 0..12 {
        if high - low <= 0.001 {
            break;
        }
        let mid = (low + high) * 0.5;
        if let Some((targets, _)) = ctx.try_apply_scale(mid) {
            applied_scale = mid;
            best_targets = targets;
            low = mid;
        } else {
            high = mid;
        }
    }

    Result {
        targets: best_targets,
        applied_scale,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
        make_rect(x, y, w, h)
    }

    #[test]
    fn expands_without_overlap_and_preserves_order() {
        let base = vec![rect(0., 0., 100., 80.), rect(120., 0., 100., 80.), rect(240., 0., 100., 80.)];
        let bounds = rect(-50., -50., 500., 300.);
        let result = compute(&base, &base, 1, &[0, 2], bounds, 1.18, 20.);

        assert!(result.applied_scale > 1.001, "scale {}", result.applied_scale);
        let selected = result.targets[1];
        assert!(selected.size.w > base[1].size.w + 0.5);
        // No pair overlaps.
        for i in 0..result.targets.len() {
            for j in 0..i {
                assert!(!overlaps(&result.targets[i], &result.targets[j]), "{i} overlaps {j}");
            }
        }
        // Center order is preserved.
        let cx = |r: &Rect| center(r).x;
        assert!(cx(&result.targets[0]) < cx(&result.targets[1]));
        assert!(cx(&result.targets[1]) < cx(&result.targets[2]));
    }

    #[test]
    fn scale_one_is_identity() {
        let base = vec![rect(0., 0., 100., 80.), rect(120., 0., 100., 80.)];
        let bounds = rect(-50., -50., 500., 300.);
        let result = compute(&base, &base, 0, &[1], bounds, 1.0, 20.);
        assert_eq!(result.applied_scale, 1.0);
        assert_eq!(result.targets[0].loc, base[0].loc);
        assert_eq!(result.targets[0].size, base[0].size);
        assert_eq!(result.targets[1].loc, base[1].loc);
    }
}
