//! Natural layout engine, ported from hymission's `natural_layout.hpp` (cold solve).
//!
//! Two candidates are tried at the largest feasible common scale:
//! * A (affine): when the real windows don't overlap, shrink their real geometry as a whole,
//!   preserving relative positions.
//! * B (rows): group columns as units, cut them into rows with a DP at the largest feasible
//!   scale, then place each row with isotonic regression towards the real x positions.
//!
//! If the result misses the quality thresholds, the solver degrades: split columns, shrink the
//! spacing down to a floor, then accept what fits.

use smithay::utils::{Logical, Point, Rectangle, Size};

type Rect = Rectangle<f64, Logical>;

const K_POSITION_FIDELITY: f64 = 0.0;
const K_MIN_AFFINE_SHORT_EDGE: f64 = 48.0;
const K_MAX_STACK_GAP: f64 = 64.0;
const K_COLUMN_X_TOLERANCE: f64 = 24.0;
const K_COLUMN_WIDTH_TOLERANCE: f64 = 2.0;
const K_OVERLAP_SHARE: f64 = 0.02;
const K_SPLIT_COLUMN_GAIN: f64 = 1.15;
const K_SPACING_FLOOR_SHARE: f64 = 0.25;
const K_SPACING_FLOOR: f64 = 4.0;

pub struct NaturalConfig {
    pub outer_padding_left: f64,
    pub outer_padding_right: f64,
    pub outer_padding_top: f64,
    pub outer_padding_bottom: f64,
    pub column_spacing: f64,
    pub row_spacing: f64,
    pub min_window_length: f64,
    pub min_preview_short_edge: f64,
    pub small_window_boost: f64,
    pub max_preview_scale: f64,
    pub min_slot_scale: f64,
    pub layout_scale_weight: f64,
    pub layout_space_weight: f64,
}

pub struct NaturalInput {
    /// Real geometry on the workspace.
    pub natural: Rect,
    pub floating: bool,
    /// Scrolling column identity, if this window belongs to a column.
    pub column_id: Option<u64>,
    pub column_index: usize,
    pub column_member_index: usize,
    /// Members side by side (vertical scrolling). niri columns stack vertically, so false.
    pub horizontal_stack: bool,
    pub row_group: usize,
    pub index: usize,
}

#[derive(Clone)]
pub struct NaturalSlot {
    pub target: Rect,
    pub scale: f64,
}

fn make_rect(x: f64, y: f64, w: f64, h: f64) -> Rect {
    Rectangle::new(Point::from((x, y)), Size::from((w, h)))
}

fn center(r: &Rect) -> Point<f64, Logical> {
    Point::from((r.loc.x + r.size.w / 2., r.loc.y + r.size.h / 2.))
}

fn inset_area(area: Rect, c: &NaturalConfig) -> Rect {
    make_rect(
        area.loc.x + c.outer_padding_left,
        area.loc.y + c.outer_padding_top,
        area.size.w - c.outer_padding_left - c.outer_padding_right,
        area.size.h - c.outer_padding_top - c.outer_padding_bottom,
    )
}

fn layout_length(v: f64, c: &NaturalConfig) -> f64 {
    v.max(c.min_window_length)
}

fn boost_for(w: &NaturalInput, inner: Rect, c: &NaturalConfig) -> f64 {
    // hymission measures the window's height against the content height. niri's tiled columns
    // are full-height with varying widths, so use the area share instead: it captures both
    // narrow columns and short floating windows while staying 1.0 for full-content windows.
    let w_len = layout_length(w.natural.size.w, c);
    let h_len = layout_length(w.natural.size.h, c);
    let inner_area = (inner.size.w * inner.size.h).max(1.0);
    let ratio = (w_len * h_len / inner_area).clamp(0., 1.);
    let boost = c.small_window_boost + (1. - c.small_window_boost) * ratio;
    boost.max(1e-3)
}

fn group_of(w: &NaturalInput) -> usize {
    w.row_group
}

fn sources_overlap(a: &Rect, b: &Rect) -> bool {
    let w = (a.loc.x + a.size.w).min(b.loc.x + b.size.w) - a.loc.x.max(b.loc.x);
    let h = (a.loc.y + a.size.h).min(b.loc.y + b.size.h) - a.loc.y.max(b.loc.y);
    w > 1.0 && h > 1.0 && w * h > K_OVERLAP_SHARE * (a.size.w * a.size.h).min(b.size.w * b.size.h)
}

fn identity(w: &NaturalInput) -> (usize, usize) {
    (w.index, w.index)
}

#[derive(Clone)]
struct Member {
    input: usize,
    w: f64,
    h: f64,
}

#[derive(Clone)]
struct Unit {
    members: Vec<Member>,
    horizontal_stack: bool,
    nat: Rect,
    group: usize,
    w: f64,
    h: f64,
    fixed_w: f64,
    fixed_h: f64,
    max_boost: f64,
    column_id: Option<u64>,
}

#[derive(Clone, Copy)]
struct Spacing {
    column: f64,
    row: f64,
}

fn finalize_unit(u: &mut Unit, wins: &[NaturalInput], sp: Spacing) {
    u.w = 0.;
    u.h = 0.;
    u.max_boost = 0.;
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for m in &u.members {
        let r = &wins[m.input].natural;
        min_x = min_x.min(r.loc.x);
        min_y = min_y.min(r.loc.y);
        max_x = max_x.max(r.loc.x + r.size.w);
        max_y = max_y.max(r.loc.y + r.size.h);
        if u.horizontal_stack {
            u.w += m.w;
            u.h = u.h.max(m.h);
        } else {
            u.w = u.w.max(m.w);
            u.h += m.h;
        }
    }
    let gaps = u.members.len().saturating_sub(1) as f64;
    u.fixed_w = if u.horizontal_stack { gaps * sp.column } else { 0. };
    u.fixed_h = if u.horizontal_stack { 0. } else { gaps * sp.row };
    u.nat = make_rect(min_x, min_y, max_x - min_x, max_y - min_y);
}

fn build_units(
    wins: &[NaturalInput],
    boost: &[f64],
    c: &NaturalConfig,
    sp: Spacing,
    split_columns: bool,
) -> Vec<Unit> {
    let mut units: Vec<Unit> = Vec::new();
    let member = |i: usize| Member {
        input: i,
        w: layout_length(wins[i].natural.size.w, c) * boost[i],
        h: layout_length(wins[i].natural.size.h, c) * boost[i],
    };
    let can_stack = |w: &NaturalInput| !split_columns && !w.floating;

    // 1. explicit column metadata
    let mut by_column: Vec<((usize, u64), Vec<usize>)> = Vec::new();
    let mut rest: Vec<usize> = Vec::new();
    for i in 0..wins.len() {
        if let Some(col) = wins[i].column_id.filter(|_| can_stack(&wins[i])) {
            let key = (group_of(&wins[i]), col);
            if let Some((_, idxs)) = by_column.iter_mut().find(|(k, _)| *k == key) {
                idxs.push(i);
            } else {
                by_column.push((key, vec![i]));
            }
        } else {
            rest.push(i);
        }
    }
    by_column.sort_by_key(|(k, _)| *k);
    for ((group, col), mut idxs) in by_column {
        idxs.sort_by_key(|&i| (wins[i].column_member_index, identity(&wins[i])));
        let horizontal = wins[idxs[0]].horizontal_stack;
        let members: Vec<Member> = idxs.iter().map(|&i| member(i)).collect();
        units.push(Unit {
            members,
            horizontal_stack: horizontal,
            nat: make_rect(0., 0., 1., 1.),
            group,
            w: 0.,
            h: 0.,
            fixed_w: 0.,
            fixed_h: 0.,
            max_boost: 1.,
            column_id: Some(col),
        });
    }

    // 2. geometric fallback: same x/width, vertically adjacent
    rest.sort_by(|&a, &b| {
        let (wa, wb) = (&wins[a], &wins[b]);
        let ka = (group_of(wa), wa.natural.loc.y, wa.natural.loc.x, identity(wa));
        let kb = (group_of(wb), wb.natural.loc.y, wb.natural.loc.x, identity(wb));
        ka.partial_cmp(&kb).unwrap()
    });
    let mut used = vec![false; wins.len()];
    for &i in &rest {
        if used[i] {
            continue;
        }
        used[i] = true;
        let mut u = Unit {
            members: vec![member(i)],
            horizontal_stack: false,
            nat: make_rect(0., 0., 1., 1.),
            group: group_of(&wins[i]),
            w: 0.,
            h: 0.,
            fixed_w: 0.,
            fixed_h: 0.,
            max_boost: 1.,
            column_id: None,
        };
        if can_stack(&wins[i]) && wins[i].column_id.is_none() {
            loop {
                let last = wins[u.members.last().unwrap().input].natural;
                let mut next: Option<usize> = None;
                for &j in &rest {
                    if used[j] || !can_stack(&wins[j]) {
                        continue;
                    }
                    if group_of(&wins[j]) != u.group || wins[j].row_group != wins[i].row_group {
                        continue;
                    }
                    let r = wins[j].natural;
                    let gap = r.loc.y - (last.loc.y + last.size.h);
                    if (r.loc.x - last.loc.x).abs() > K_COLUMN_X_TOLERANCE
                        || (r.size.w - last.size.w).abs() > K_COLUMN_WIDTH_TOLERANCE
                        || gap < -16.0
                        || gap > K_MAX_STACK_GAP
                    {
                        continue;
                    }
                    let better = match next {
                        None => true,
                        Some(n) => {
                            (r.loc.y, identity(&wins[j]))
                                < (wins[n].natural.loc.y, identity(&wins[n]))
                        }
                    };
                    if better {
                        next = Some(j);
                    }
                }
                let Some(j) = next else { break };
                used[j] = true;
                u.members.push(member(j));
            }
        }
        units.push(u);
    }

    for u in &mut units {
        finalize_unit(u, wins, sp);
        u.max_boost = u
            .members
            .iter()
            .map(|m| boost[m.input])
            .fold(1.0_f64, f64::max);
    }
    units
}

fn group_order(
    units: &[Unit],
    ids: &[usize],
    wins: &[NaturalInput],
    y_order: bool,
) -> Vec<usize> {
    let key = |i: usize| identity(&wins[units[i].members[0].input]);
    let mut ord = ids.to_vec();
    let all_columns = ord.iter().all(|&i| units[i].column_id.is_some());
    if all_columns {
        ord.sort_by_key(|&a| (wins[units[a].members[0].input].column_index, key(a)));
        return ord;
    }
    ord.sort_by(|&a, &b| {
        let na = &units[a].nat;
        let nb = &units[b].nat;
        (na.loc.y, na.loc.x, key(a))
            .partial_cmp(&(nb.loc.y, nb.loc.x, key(b)))
            .unwrap()
    });
    if y_order {
        return ord;
    }
    let mut bands: Vec<Vec<usize>> = Vec::new();
    let mut top = 0.0;
    let mut bottom = 0.0;
    for &i in &ord {
        let r = &units[i].nat;
        if bands.is_empty() {
            bands.push(vec![i]);
            top = r.loc.y;
            bottom = r.loc.y + r.size.h;
            continue;
        }
        let overlap = (bottom.min(r.loc.y + r.size.h) - top.max(r.loc.y)).max(0.);
        let smaller = (bottom - top).min(r.size.h).max(1e-9);
        if overlap / smaller >= 0.5 {
            bands.last_mut().unwrap().push(i);
            top = top.min(r.loc.y);
            bottom = bottom.max(r.loc.y + r.size.h);
        } else {
            bands.push(vec![i]);
            top = r.loc.y;
            bottom = r.loc.y + r.size.h;
        }
    }
    let mut out = Vec::new();
    for mut b in bands {
        b.sort_by(|&a, &c| {
            let ca = center(&units[a].nat);
            let cc = center(&units[c].nat);
            (ca.x, key(a)).partial_cmp(&(cc.x, key(c))).unwrap()
        });
        out.extend(b);
    }
    out
}

fn unit_w(u: &Unit, s: f64) -> f64 {
    u.w * s + u.fixed_w
}

fn unit_h(u: &Unit, s: f64) -> f64 {
    u.h * s + u.fixed_h
}

fn cut_rows(
    u: &[Unit],
    ord: &[usize],
    s: f64,
    inn: &Rect,
    sp: Spacing,
    mut rows: Option<&mut Vec<Vec<usize>>>,
) -> bool {
    let n = ord.len();
    let mut best = vec![f64::INFINITY; n + 1];
    let mut from = vec![0usize; n + 1];
    best[0] = 0.;
    for j in 1..=n {
        let mut width = 0.;
        let mut height = 0f64;
        for i in (0..j).rev() {
            if u[ord[i]].group != u[ord[j - 1]].group {
                break;
            }
            width += unit_w(&u[ord[i]], s) + if i + 1 < j { sp.column } else { 0. };
            if width > inn.size.w + 1e-6 {
                break;
            }
            height = height.max(unit_h(&u[ord[i]], s));
            let cand = best[i] + height + if i > 0 { sp.row } else { 0. };
            if cand < best[j] - 1e-9 {
                best[j] = cand;
                from[j] = i;
            }
        }
    }
    if !(best[n] <= inn.size.h + 1e-6) {
        return false;
    }
    if let Some(rows) = rows.as_deref_mut() {
        rows.clear();
        let mut j = n;
        while j > 0 {
            rows.push(ord[from[j]..j].to_vec());
            j = from[j];
        }
        rows.reverse();
    }
    true
}

fn isotonic(v: &[f64], lo: f64, hi: f64) -> Vec<f64> {
    let mut st: Vec<(f64, f64)> = Vec::new();
    for &x in v {
        st.push((x, 1.0));
        while st.len() > 1 {
            let a = st[st.len() - 2];
            let b = st[st.len() - 1];
            if a.0 / a.1 > b.0 / b.1 {
                st.pop();
                st.last_mut().unwrap().0 += b.0;
                st.last_mut().unwrap().1 += b.1;
            } else {
                break;
            }
        }
    }
    let mut out = Vec::new();
    for (sum, count) in st {
        let val = if hi < lo {
            (lo + hi) / 2.
        } else {
            (sum / count).clamp(lo, hi)
        };
        for _ in 0..count as usize {
            out.push(val);
        }
    }
    out
}

fn place_in_order(len: &[f64], anchor: &[f64], l: f64, r: f64, g: f64) -> Vec<f64> {
    let n = len.len();
    let mut offset = vec![0.; n];
    let mut shifted = vec![0.; n];
    for i in 1..n {
        offset[i] = offset[i - 1] + len[i - 1] / 2. + g + len[i] / 2.;
    }
    for i in 0..n {
        shifted[i] = anchor[i] - offset[i];
    }
    let base = isotonic(&shifted, l + len[0] / 2., r - len[n - 1] / 2. - offset[n - 1]);
    (0..n).map(|i| base[i] + offset[i]).collect()
}

fn scale_cap(units: &[Unit], inn: &Rect, c: &NaturalConfig) -> f64 {
    let mut cap = f64::INFINITY;
    for u in units {
        cap = cap.min(c.max_preview_scale / u.max_boost);
        cap = cap.min((inn.size.w - u.fixed_w).max(0.) / u.w.max(1e-9));
        cap = cap.min((inn.size.h - u.fixed_h).max(0.) / u.h.max(1e-9));
    }
    cap.max(0.)
}

struct Placement {
    slots: Vec<NaturalSlot>,
    coverage: f64,
    scale: f64,
}

fn rows_placement(
    wins: &[NaturalInput],
    boost: &[f64],
    inn: &Rect,
    c: &NaturalConfig,
    sp: Spacing,
    split_columns: bool,
) -> Option<Placement> {
    let units = build_units(wins, boost, c, sp, split_columns);
    let mut groups: Vec<(usize, Vec<usize>)> = Vec::new();
    for (i, u) in units.iter().enumerate() {
        if let Some((_, ids)) = groups.iter_mut().find(|(g, _)| *g == u.group) {
            ids.push(i);
        } else {
            groups.push((u.group, vec![i]));
        }
    }
    groups.sort_by_key(|(g, _)| *g);

    let mut order: Vec<usize> = Vec::new();
    let mut group_y_order: Vec<(usize, bool)> = Vec::new();
    for (g, ids) in &groups {
        let mut overlapping = false;
        'outer: for a in 0..ids.len() {
            for b in a + 1..ids.len() {
                for ma in &units[ids[a]].members {
                    for mb in &units[ids[b]].members {
                        if sources_overlap(&wins[ma.input].natural, &wins[mb.input].natural) {
                            overlapping = true;
                            break 'outer;
                        }
                    }
                }
            }
        }
        let any_floating = ids.iter().any(|&i| {
            units[i]
                .members
                .iter()
                .any(|m| wins[m.input].floating)
        });
        let y_order = overlapping || any_floating;
        group_y_order.push((*g, y_order));
        order.extend(group_order(&units, ids, wins, y_order));
    }

    let cap = scale_cap(&units, inn, c);
    let mut lo = 0.;
    let mut hi = cap;
    if cut_rows(&units, &order, hi, inn, sp, None) {
        lo = hi;
    } else {
        if !cut_rows(&units, &order, 0., inn, sp, None) {
            return None;
        }
        for _ in 0..40 {
            let mid = (lo + hi) / 2.;
            if cut_rows(&units, &order, mid, inn, sp, None) {
                lo = mid;
            } else {
                hi = mid;
            }
        }
    }
    let s = lo;
    if !(s > 0.) {
        return None;
    }
    let mut rows: Vec<Vec<usize>> = Vec::new();
    if !cut_rows(&units, &order, s, inn, sp, Some(&mut rows)) {
        return None;
    }
    for row in &mut rows {
        let y_order = group_y_order
            .iter()
            .find(|(g, _)| *g == units[row[0]].group)
            .is_some_and(|(_, y)| *y);
        if !y_order {
            continue;
        }
        row.sort_by(|&a, &b| {
            let ca = center(&units[a].nat);
            let cb = center(&units[b].nat);
            (ca.x, identity(&wins[units[a].members[0].input]))
                .partial_cmp(&(cb.x, identity(&wins[units[b].members[0].input])))
                .unwrap()
        });
    }

    let mut slots: Vec<Option<NaturalSlot>> = vec![None; wins.len()];
    let mut row_h: Vec<f64> = Vec::new();
    let mut total = rows.len().saturating_sub(1) as f64 * sp.row;
    for row in &rows {
        let mut h = 0f64;
        for &i in row {
            h = h.max(unit_h(&units[i], s));
        }
        row_h.push(h);
        total += h;
    }
    let mut y = inn.loc.y + (inn.size.h - total) / 2.;
    let mut area = 0.;
    for (r, row) in rows.iter().enumerate() {
        let mut min_x = f64::INFINITY;
        let mut max_x = f64::NEG_INFINITY;
        let mut row_w = row.len().saturating_sub(1) as f64 * sp.column;
        for &i in row {
            min_x = min_x.min(units[i].nat.loc.x);
            max_x = max_x.max(units[i].nat.loc.x + units[i].nat.size.w);
            row_w += unit_w(&units[i], s);
        }
        let mut len = Vec::with_capacity(row.len());
        let mut anchor = Vec::with_capacity(row.len());
        let mut x = inn.loc.x + (inn.size.w - row_w) / 2.;
        for &i in row {
            let l = unit_w(&units[i], s);
            let centered = x + l / 2.;
            x += l + sp.column;
            let mapped = inn.loc.x
                + (center(&units[i].nat).x - min_x) / (max_x - min_x).max(1.0) * inn.size.w;
            len.push(l);
            anchor.push(centered + K_POSITION_FIDELITY * (mapped - centered));
        }
        let centers = place_in_order(&len, &anchor, inn.loc.x, inn.loc.x + inn.size.w, sp.column);

        for (k, &i) in row.iter().enumerate() {
            let unit = &units[i];
            let cw = unit_w(unit, s);
            let ch = unit_h(unit, s);
            let cx = centers[k] - cw / 2.;
            let cy = y + (row_h[r] - ch) / 2.;
            let mut mx = cx;
            let mut my = cy;
            for m in &unit.members {
                let w = &wins[m.input];
                let mw = m.w * s;
                let mh = m.h * s;
                let alloc = if unit.horizontal_stack {
                    make_rect(mx, cy + (ch - mh) / 2., mw, mh)
                } else {
                    make_rect(cx + (cw - mw) / 2., my, mw, mh)
                };
                let sc = c.max_preview_scale.min(boost[m.input] * s);
                let ac = center(&alloc);
                let t = make_rect(
                    ac.x - w.natural.size.w * sc / 2.,
                    ac.y - w.natural.size.h * sc / 2.,
                    w.natural.size.w * sc,
                    w.natural.size.h * sc,
                );
                slots[m.input] = Some(NaturalSlot { target: t, scale: sc });
                area += t.size.w * t.size.h;
                if unit.horizontal_stack {
                    mx += mw + sp.column;
                } else {
                    my += mh + sp.row;
                }
            }
        }
        y += row_h[r] + sp.row;
    }

    let slots: Vec<NaturalSlot> = slots.into_iter().map(|s| s.unwrap()).collect();
    Some(Placement {
        slots,
        coverage: area / (inn.size.w * inn.size.h).max(1.0),
        scale: s,
    })
}

fn affine_placement(
    wins: &[NaturalInput],
    boost: &[f64],
    inn: &Rect,
    c: &NaturalConfig,
    sp: Spacing,
) -> Option<Placement> {
    if wins.is_empty() {
        return None;
    }
    // niri adaptation: apply each window's small-window boost to its natural rect first, so the
    // affine candidate does not ignore the boost (hymission's affine does). If the boosted rects
    // overlap their neighbours, this returns None and the rows candidate handles the boost.
    let mut boosted: Vec<Rect> = Vec::with_capacity(wins.len());
    for (i, w) in wins.iter().enumerate() {
        if w.natural.size.w <= 0. || w.natural.size.h <= 0. {
            return None;
        }
        let b = boost[i];
        let c0 = center(&w.natural);
        let bw = w.natural.size.w * b;
        let bh = w.natural.size.h * b;
        boosted.push(make_rect(c0.x - bw / 2., c0.y - bh / 2., bw, bh));
    }
    for i in 0..wins.len() {
        for j in i + 1..wins.len() {
            if group_of(&wins[i]) != group_of(&wins[j]) || sources_overlap(&boosted[i], &boosted[j]) {
                return None;
            }
        }
    }
    let mut min_x = f64::INFINITY;
    let mut min_y = f64::INFINITY;
    let mut max_x = f64::NEG_INFINITY;
    let mut max_y = f64::NEG_INFINITY;
    for r in &boosted {
        min_x = min_x.min(r.loc.x);
        min_y = min_y.min(r.loc.y);
        max_x = max_x.max(r.loc.x + r.size.w);
        max_y = max_y.max(r.loc.y + r.size.h);
    }
    let bounds = make_rect(min_x, min_y, max_x - min_x, max_y - min_y);
    let s = (inn.size.w / bounds.size.w).min(inn.size.h / bounds.size.h);
    let mut k = 1.0f64;
    for i in 0..wins.len() {
        for j in i + 1..wins.len() {
            let a = &boosted[i];
            let b = &boosted[j];
            let kx = ((center(a).x - center(b).x).abs() * s - sp.column)
                / ((a.size.w + b.size.w) * s / 2.);
            let ky = ((center(a).y - center(b).y).abs() * s - sp.row)
                / ((a.size.h + b.size.h) * s / 2.);
            k = k.min(kx.max(ky));
        }
    }
    k = k.min(c.max_preview_scale / (s * boost.iter().copied().fold(1.0_f64, f64::max)));
    if !(k > 0.) {
        return None;
    }
    let ox = inn.loc.x + (inn.size.w - bounds.size.w * s) / 2.;
    let oy = inn.loc.y + (inn.size.h - bounds.size.h * s) / 2.;
    let mut slots: Vec<NaturalSlot> = Vec::with_capacity(wins.len());
    let mut area = 0.;
    for (i, r) in boosted.iter().enumerate() {
        let cx = ox + (center(r).x - min_x) * s;
        let cy = oy + (center(r).y - min_y) * s;
        let t = make_rect(
            cx - r.size.w * s * k / 2.,
            cy - r.size.h * s * k / 2.,
            r.size.w * s * k,
            r.size.h * s * k,
        );
        if t.size.w.min(t.size.h) < K_MIN_AFFINE_SHORT_EDGE {
            return None;
        }
        slots.push(NaturalSlot {
            target: t,
            scale: s * k * boost[i],
        });
        area += t.size.w * t.size.h;
    }
    Some(Placement {
        slots,
        coverage: area / (inn.size.w * inn.size.h).max(1.0),
        scale: s * k,
    })
}

fn meets_quality(p: &Placement, c: &NaturalConfig) -> bool {
    let mut ok = true;
    for s in &p.slots {
        let sc = s.scale;
        let short = s.target.size.w.min(s.target.size.h);
        let capped = sc >= c.max_preview_scale - 1e-6;
        if !capped && (sc < c.min_slot_scale - 1e-9 || short < c.min_preview_short_edge - 1e-6) {
            ok = false;
        }
    }
    ok
}

fn solve_cold(wins: &[NaturalInput], inn: &Rect, c: &NaturalConfig) -> Option<Placement> {
    let boost: Vec<f64> = wins.iter().map(|w| boost_for(w, *inn, c)).collect();
    let full = Spacing {
        column: c.column_spacing,
        row: c.row_spacing,
    };
    let best = |sp: Spacing, split: bool| -> Option<Placement> {
        let b = rows_placement(wins, &boost, inn, c, sp, split);
        let a = if split {
            None
        } else {
            affine_placement(wins, &boost, inn, c, sp)
        };
        match (a, b) {
            (Some(a), Some(b)) => {
                // hymission: score = layoutScale * scaleWeight + space * spaceWeight.
                let score = |p: &Placement| {
                    p.scale * c.layout_scale_weight + p.coverage * c.layout_space_weight
                };
                if score(&a) >= score(&b) {
                    Some(a)
                } else {
                    Some(b)
                }
            }
            (Some(a), None) => Some(a),
            (None, b) => b,
        }
    };

    // level 0: configured spacing, structure kept
    let mut p = best(full, false);
    if p.as_ref().is_some_and(|p| meets_quality(p, c)) {
        return p;
    }
    // level 1: split columns when required or clearly better
    let mut split = false;
    if let Some(q) = best(full, true) {
        let take = match &p {
            None => true,
            Some(p) => q.scale >= K_SPLIT_COLUMN_GAIN * p.scale || !meets_quality(p, c),
        };
        if take && (p.is_none() || meets_quality(&q, c) || q.scale > p.as_ref().unwrap().scale) {
            p = Some(q);
            split = true;
        }
    }
    if p.as_ref().is_some_and(|p| meets_quality(p, c)) {
        return p;
    }
    // level 2: shrink both gaps down to the floor
    let base = c.column_spacing.max(c.row_spacing);
    let floor_share = if base <= 0. {
        1.0
    } else {
        (K_SPACING_FLOOR / base).max(K_SPACING_FLOOR_SHARE).min(1.0)
    };
    let at = |f: f64| Spacing {
        column: c.column_spacing * f,
        row: c.row_spacing * f,
    };
    if let Some(q) = best(at(floor_share), split) {
        if meets_quality(&q, c) {
            let mut lo = floor_share;
            let mut hi = 1.0;
            let mut good = q;
            for _ in 0..16 {
                let mid = (lo + hi) / 2.;
                if let Some(r) = best(at(mid), split) {
                    if meets_quality(&r, c) {
                        lo = mid;
                        good = r;
                        continue;
                    }
                }
                hi = mid;
            }
            return Some(good);
        }
    }
    // level 3: floor spacing, accept what fits
    if let Some(q) = best(at(floor_share), split) {
        return Some(q);
    }
    // level 4: emergency, shrink gaps further
    let mut lo = 0.0;
    let mut hi = floor_share;
    let mut good = best(at(0.0), true)?;
    for _ in 0..16 {
        let mid = (lo + hi) / 2.;
        if let Some(r) = best(at(mid), true) {
            lo = mid;
            good = r;
        } else {
            hi = mid;
        }
    }
    Some(good)
}

/// Computes the natural layout. Returns `None` when no positive layout exists.
pub fn compute(
    inputs: &[NaturalInput],
    area: Rect,
    c: &NaturalConfig,
) -> Option<Vec<NaturalSlot>> {
    let inn = inset_area(area, c);
    if inn.size.w <= 0. || inn.size.h <= 0. || c.max_preview_scale <= 0. {
        return None;
    }
    if inputs.is_empty() {
        return Some(Vec::new());
    }
    solve_cold(inputs, &inn, c).map(|p| p.slots)
}
