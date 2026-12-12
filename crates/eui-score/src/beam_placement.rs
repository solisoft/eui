//! Where a beam goes: the height of its two ends (score #1111).
//!
//! The rules come from engraving practice and are set out in
//! `docs/beams.md`; in short:
//!
//! 1. Each stem has a comfortable length (about an octave, a little more
//!    under several beams, at least to the middle line) and a shortest
//!    acceptable one.
//! 2. The slant is decided by the outer notes — their way, about half their
//!    distance, under a ceiling that grows with the beam's length — and is
//!    flat for equal outer notes or a group that bulges towards the beam.
//! 3. The beam is first put where that slant leaves the stems most
//!    comfortable, then every nearby pair of end heights that meets the
//!    staff lines cleanly (straddling, sitting on, hanging from a line, or
//!    in the middle of a space) is weighed: stems too short or uncomfortable,
//!    a slant other than the wanted one, a sliver of white between a beam's
//!    edge and a line, a flat beam floating in a space. The lightest wins.
//! 4. Boxes it must keep clear of ([`Keepout`]) make it look further away
//!    from its heads — never nearer — when the first choice comes too close.
//!
//! Lengths are in staff spaces, heights upwards, from whatever origin the
//! caller gives; a staff's lines are whole spaces from `origin`.

/// From a head's centre to the outer edge of the outermost beam, at ease:
/// a little under an octave for one beam (a beamed stem reads shorter than
/// a flagged one), then a quarter space more for each of the next two
/// beams, half a space for each beyond.
fn comfortable_reach(beams: i64) -> f64 {
    match beams {
        ..=1 => 3.25,
        2 => 3.5,
        n => 3.75 + 0.5 * (n - 3) as f64,
    }
}

/// … and the least it may be.
fn shortest_reach(beams: i64) -> f64 {
    match beams {
        ..=1 => 2.5,
        2 => 2.75,
        n => 3.25 + 0.5 * (n - 3) as f64,
    }
}

/// A space of a stem shorter than its least: worse than anything but a
/// beam drawn through something.
const SHORT_STEM_COST: f64 = 2500.0;
/// A space of a stem longer than comfortable, on average over its side
/// (a shorter one costs [`SHORTER_FACTOR`] times as much).
const STEM_COST: f64 = 6.0;
const SHORTER_FACTOR: f64 = 2.0;
/// A slant the wrong way, or one where the beam should be flat.
const WRONG_WAY_COST: f64 = 450.0;
/// A flat beam where the notes asked for at most this little slant.
const SLIGHT_SLANT: f64 = 0.26;
const FLAT_FOR_SLIGHT_COST: f64 = 6.0;
/// A space of slant beyond the wanted one, and short of it.
const STEEPER_COST: f64 = 40.0;
const FLATTER_COST: f64 = 14.0;
/// A space beyond the ceiling.
const PAST_CEILING_COST: f64 = 260.0;
/// A kneed beam's slant weighs that much more: it is read against two staves.
const KNEE_SLANT_FACTOR: f64 = 6.0;
/// White narrower than this between a beam's edge and a line is a sliver.
const SLIVER: f64 = 0.18;
const SLIVER_COST: f64 = 28.0;
/// A flat beam in the middle of a space inside the staff.
const FLOATING_COST: f64 = 90.0;
/// The white a beam wants between itself and a box, and what having none
/// costs (twice that once drawn through it, however deep).
const CLEARANCE: f64 = 0.5;
const KEEPOUT_COST: f64 = 900.0;
/// How far a beam looks for its place, either way, and how much further
/// away from its heads when something is in the way.
const SEARCH: f64 = 2.0;
const DETOUR: f64 = 5.0;
const TINY: f64 = 1e-9;

/// A stem under the beam.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BeamStem {
    /// Its x.
    pub x: f64,
    /// Its head nearest the beam's middle, y up.
    pub head: f64,
    /// 1: the beam is over it; -1: under it.
    pub dir: f64,
    /// How far its beams reach from the outermost one's middle towards its
    /// head, to their inner edge.
    pub stack: f64,
}

/// A box a beam keeps clear of, y up in the stems' frame.
#[derive(Debug, Clone, Copy)]
pub(crate) struct Keepout {
    /// Its left edge.
    pub x0: f64,
    /// Its right edge.
    pub x1: f64,
    /// Its bottom.
    pub y0: f64,
    /// Its top.
    pub y1: f64,
    /// How much coming near it matters: 1 for a head, a clef…; less for
    /// something the eye forgives a beam crossing (another beam's stem).
    pub weight: f64,
}

/// What shapes a beam besides its stems.
#[derive(Debug, Clone, Copy)]
pub(crate) struct BeamShape<'a> {
    /// The most beams it has.
    pub count: i64,
    /// Beams at its first stem and at its last.
    pub edge_counts: (i64, i64),
    /// A beam's thickness.
    pub thick: f64,
    /// From one beam's middle to the next's.
    pub step: f64,
    /// A staff line's thickness.
    pub line: f64,
    /// Lengths scaled so (a grace note's are shorter).
    pub scale: f64,
    /// `\override Beam.damping`: the slant divided by it, flat at infinity.
    pub damping: f64,
    /// A staff line's y: the beam's positions are measured from it.
    pub origin: f64,
    /// The staff lines a beam end may meet, y up.
    pub lines: &'a [f64],
    /// The staff's middle line and its outer lines (bottom, top), for a beam
    /// in one staff; none for a beam across two.
    pub staff: Option<(f64, f64, f64)>,
    /// What stands between its ends; none, and its stems alone place it.
    pub keepouts: &'a [Keepout],
}

/// Where one stem would have the beam, at the outermost beam's middle.
#[derive(Debug, Clone, Copy)]
struct Reach {
    /// At ease.
    comfortable: f64,
    /// At the least.
    shortest: f64,
}

/// The middle of the outermost beam at the first stem and at the last, y up.
pub(crate) fn place_beam(stems: &[BeamStem], shape: &BeamShape<'_>) -> (f64, f64) {
    let (Some(first), Some(last)) = (stems.first(), stems.last()) else { return (0.0, 0.0) };
    let reaches: Vec<Reach> = stems.iter().map(|s| reach(s, shape)).collect();
    let x0 = first.x;
    let width = last.x - x0;
    let along: Vec<f64> = stems.iter().map(|s| if width.abs() < TINY { 0.5 } else { (s.x - x0) / width }).collect();
    let knee = stems.iter().any(|s| s.dir != first.dir);
    let wanted = wanted_rise(stems, &reaches, shape, width, knee);
    let start = starting_height(stems, &reaches, &along, wanted, knee);
    let weigh = Weigher { stems, reaches: &reaches, along: &along, shape, wanted, ceiling: ceiling(width), knee };

    // Where the stems alone would have it.
    let free = best(&weigh, start, (start.0 - SEARCH, start.0 + SEARCH), (start.1 - SEARCH, start.1 + SEARCH), false, None);
    if knee || width < TINY || shape.keepouts.is_empty() || weigh.keepouts(free) <= 0.0 {
        return free;
    }
    // Something too near: further away from the heads, never nearer.
    let dir = first.dir;
    let range = |y: f64| if dir > 0.0 { (y, y + SEARCH + DETOUR) } else { (y - SEARCH - DETOUR, y) };
    best(&weigh, free, range(free.0), range(free.1), true, Some((free, dir)))
}

/// Where a stem would have the beam: comfortable, and at the least.
fn reach(stem: &BeamStem, shape: &BeamShape<'_>) -> Reach {
    let half = shape.thick / 2.0;
    let dir = stem.dir;
    // To the outermost beam's middle; the inner beams keep their free stem.
    let at_ease = (comfortable_reach(shape.count) * shape.scale - half).max(shortest_reach(shape.count) * shape.scale - half);
    let least = shortest_reach(shape.count) * shape.scale - half;
    let mut comfortable = stem.head + dir * at_ease;
    if let Some((middle, bottom, top)) = shape.staff {
        // A note far off the staff: its stem to the middle line at least,
        // the innermost beam reaching the staff.
        if dir > 0.0 {
            comfortable = comfortable.max(middle).max(bottom + stem.stack);
        } else {
            comfortable = comfortable.min(middle).min(top - stem.stack);
        }
    }
    Reach { comfortable, shortest: stem.head + dir * least }
}

/// The most a beam this wide may slant.
fn ceiling(width: f64) -> f64 {
    (0.6 + 0.12 * width.abs()).min(2.0)
}

/// The slant the music asks for, first stem to last.
fn wanted_rise(stems: &[BeamStem], reaches: &[Reach], shape: &BeamShape<'_>, width: f64, knee: bool) -> f64 {
    if shape.damping.is_infinite() || width < TINY {
        return 0.0;
    }
    let contour = if knee {
        shared_contour(stems, reaches) * width
    } else {
        let (Some(first), Some(last)) = (stems.first(), stems.last()) else { return 0.0 };
        if bulges(stems) {
            return 0.0;
        }
        let notes = last.head - first.head;
        // Stems stretched to the middle line: the comfortable ends hardly
        // slant, and the beam only a little more than they do.
        let (Some(a), Some(b)) = (reaches.first(), reaches.last()) else { return 0.0 };
        let stretched = (b.comfortable - a.comfortable).abs().max(2.0 * SLIGHT_SLANT);
        notes.signum() * notes.abs().min(stretched)
    };
    let rise = (contour / 2.0).clamp(-ceiling(width), ceiling(width));
    if shape.damping > 0.0 {
        rise / shape.damping
    } else {
        rise
    }
}

/// Whether an inner note pushes towards the beam beyond both outer notes.
fn bulges(stems: &[BeamStem]) -> bool {
    let [first, inner @ .., last] = stems else { return false };
    let dir = first.dir;
    let outer = (first.head * dir).max(last.head * dir);
    inner.iter().any(|s| s.head * dir > outer + TINY)
}

/// A knee's contour: the rise per unit of x of each side's comfortable
/// ends about that side's own mean, pooled.
fn shared_contour(stems: &[BeamStem], reaches: &[Reach]) -> f64 {
    let mut covariance = 0.0;
    let mut variance = 0.0;
    for up in [true, false] {
        let side: Vec<(f64, f64)> = stems.iter().zip(reaches).filter(|(s, _)| (s.dir > 0.0) == up).map(|(s, r)| (s.x, r.comfortable)).collect();
        if side.len() < 2 {
            continue;
        }
        let count = side.len() as f64;
        let mean_x = side.iter().map(|p| p.0).sum::<f64>() / count;
        let mean_y = side.iter().map(|p| p.1).sum::<f64>() / count;
        for (x, y) in side {
            covariance += (x - mean_x) * (y - mean_y);
            variance += (x - mean_x) * (x - mean_x);
        }
    }
    if variance < TINY {
        0.0
    } else {
        covariance / variance
    }
}

/// Where the wanted slant leaves the stems most comfortable: each side's
/// stems on average, a knee half way between its sides; no stem shorter
/// than its least.
fn starting_height(stems: &[BeamStem], reaches: &[Reach], along: &[f64], rise: f64, knee: bool) -> (f64, f64) {
    let side_mean = |up: bool| {
        let left: Vec<f64> = stems.iter().zip(reaches).zip(along).filter(|((s, _), _)| (s.dir > 0.0) == up).map(|((_, r), t)| r.comfortable - rise * t).collect();
        (!left.is_empty()).then(|| left.iter().sum::<f64>() / left.len() as f64)
    };
    let mut left = match (side_mean(true), side_mean(false)) {
        (Some(a), Some(b)) => (a + b) / 2.0,
        (Some(a), None) | (None, Some(a)) => a,
        (None, None) => 0.0,
    };
    if !knee {
        for ((s, r), t) in stems.iter().zip(reaches).zip(along) {
            let least = r.shortest - rise * t;
            left = if s.dir > 0.0 { left.max(least) } else { left.min(least) };
        }
    }
    (left, left + rise)
}

/// The heights an end may take between `low` and `high`: on a line, sitting
/// on it, in the middle of the space above, hanging from the next.
fn positions(shape: &BeamShape<'_>, (low, high): (f64, f64)) -> Vec<f64> {
    let sit = (shape.thick - shape.line) / 2.0;
    let from = (low - shape.origin).floor() as i64 - 1;
    let to = (high - shape.origin).ceil() as i64 + 1;
    (from..=to).flat_map(|k| [0.0, sit, 0.5, 1.0 - sit].map(|q| shape.origin + k as f64 + q)).filter(|y| *y >= low - TINY && *y <= high + TINY).collect()
}

/// The lightest pair of ends in the two ranges. `away`: only pairs no
/// nearer the heads than the given ends, the boxes weighed too.
fn best(weigh: &Weigher<'_>, start: (f64, f64), left: (f64, f64), right: (f64, f64), with_keepouts: bool, away: Option<((f64, f64), f64)>) -> (f64, f64) {
    let lefts = positions(weigh.shape, left);
    let rights = positions(weigh.shape, right);
    let mut found = (f64::INFINITY, start);
    for &l in &lefts {
        for &r in &rights {
            if let Some(((fl, fr), dir)) = away {
                if (l - fl) * dir < -TINY || (r - fr) * dir < -TINY {
                    continue;
                }
            }
            // All remaining penalties are nonnegative. Reject a losing
            // slant before walking every stem and staff line.
            let slant = weigh.slant_cost((l, r));
            if slant >= found.0 {
                continue;
            }
            let mut cost = weigh.stems_cost((l, r)) + slant;
            if cost >= found.0 {
                continue;
            }
            cost += weigh.lines_cost((l, r));
            if with_keepouts {
                cost += weigh.keepouts((l, r));
            }
            // Of equals, the nearer the start.
            cost += 1e-6 * ((l - start.0).abs() + (r - start.1).abs());
            if cost < found.0 {
                found = (cost, (l, r));
            }
        }
    }
    found.1
}

/// What a pair of ends costs.
struct Weigher<'a> {
    stems: &'a [BeamStem],
    reaches: &'a [Reach],
    along: &'a [f64],
    shape: &'a BeamShape<'a>,
    wanted: f64,
    ceiling: f64,
    knee: bool,
}

impl Weigher<'_> {
    /// Stems too short, and how far from comfortable each side's are on average.
    fn stems_cost(&self, (l, r): (f64, f64)) -> f64 {
        let mut short = 0.0;
        let mut sides = [(0.0, 0usize); 2];
        for ((s, reach), t) in self.stems.iter().zip(self.reaches).zip(self.along) {
            let y = l + (r - l) * t;
            short += (s.dir * (reach.shortest - y)).max(0.0);
            let off = s.dir * (y - reach.comfortable);
            let off = if off < 0.0 { -off * SHORTER_FACTOR } else { off };
            let side = &mut sides[usize::from(s.dir > 0.0)];
            side.0 += off + off * off / 2.0;
            side.1 += 1;
        }
        let comfort: f64 = sides.iter().filter(|s| s.1 > 0).map(|s| s.0 / s.1 as f64).sum();
        SHORT_STEM_COST * short + STEM_COST * comfort
    }

    /// The slant against the wanted one.
    fn slant_cost(&self, (l, r): (f64, f64)) -> f64 {
        let rise = r - l;
        let flat = rise.abs() < TINY;
        let wanted = self.wanted;
        let mut cost = 0.0;
        if wanted.abs() < TINY {
            if !flat {
                cost += WRONG_WAY_COST;
            }
        } else if flat {
            cost += if wanted.abs() <= SLIGHT_SLANT { FLAT_FOR_SLIGHT_COST } else { WRONG_WAY_COST };
        } else if rise.signum() != wanted.signum() {
            cost += WRONG_WAY_COST;
        }
        let more = rise.abs() - wanted.abs();
        cost += if more > 0.0 { STEEPER_COST * more } else { FLATTER_COST * -more };
        cost += PAST_CEILING_COST * (rise.abs() - self.ceiling).max(0.0);
        if self.knee {
            cost * KNEE_SLANT_FACTOR
        } else {
            cost
        }
    }

    /// Slivers of white at the ends, and a flat beam floating in a space.
    fn lines_cost(&self, (l, r): (f64, f64)) -> f64 {
        let shape = self.shape;
        let (Some(first), Some(last)) = (self.stems.first(), self.stems.last()) else { return 0.0 };
        let mut cost = 0.0;
        for (y, count, dir) in [(l, shape.edge_counts.0, first.dir), (r, shape.edge_counts.1, last.dir)] {
            for k in 0..count.max(1) {
                let middle = y - dir * k as f64 * shape.step;
                for &line in shape.lines {
                    let white = (line - middle).abs() - shape.thick / 2.0 - shape.line / 2.0;
                    if white > 0.0 && white < SLIVER {
                        cost += SLIVER_COST * (1.0 - white / SLIVER / 2.0);
                    }
                }
            }
        }
        if let Some((middle, bottom, top)) = shape.staff {
            let in_space = ((l - shape.origin) - (l - shape.origin).floor() - 0.5).abs() < 1e-3;
            if (r - l).abs() < TINY && in_space && (l - middle).abs() < (top - bottom) / 2.0 {
                cost += FLOATING_COST;
            }
        }
        cost
    }

    /// How near the boxes the beam's whole stack comes, measured at each
    /// box's edges (a straight beam is nearest a box at one of them).
    fn keepouts(&self, (l, r): (f64, f64)) -> f64 {
        let shape = self.shape;
        let (Some(first), Some(last)) = (self.stems.first(), self.stems.last()) else { return 0.0 };
        let (x0, width) = (first.x, last.x - first.x);
        if width < TINY {
            return 0.0;
        }
        let half = shape.thick / 2.0;
        let depth = half + (shape.count.max(1) - 1) as f64 * shape.step;
        // The stack's ink about the outermost beam's middle: towards the heads.
        let (below, above) = if first.dir > 0.0 { (depth, half) } else { (half, depth) };
        let mut cost = 0.0;
        for k in shape.keepouts.iter().filter(|k| k.x1 > x0 && k.x0 < last.x) {
            for x in [k.x0.max(x0), k.x1.min(last.x)] {
                let y = l + (r - l) * (x - x0) / width;
                let white = (k.y0 - (y + above)).max((y - below) - k.y1);
                // Through it is through it, however deep: twice touching it.
                cost += KEEPOUT_COST * k.weight * (CLEARANCE - white.max(-CLEARANCE)).max(0.0) / CLEARANCE;
            }
        }
        cost
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::indexing_slicing, clippy::arithmetic_side_effects)]
    use super::*;

    const LINES: [f64; 5] = [-2.0, -1.0, 0.0, 1.0, 2.0];
    const THICK: f64 = 0.48;
    const STEP: f64 = 0.75;

    fn shape(count: i64, keepouts: &[Keepout]) -> BeamShape<'_> {
        BeamShape { count, edge_counts: (count, count), thick: THICK, step: STEP, line: 0.1, scale: 1.0, damping: 1.0, origin: 0.0, lines: &LINES, staff: Some((0.0, -2.0, 2.0)), keepouts }
    }

    fn stems(heads: &[f64], dir: f64, count: i64) -> Vec<BeamStem> {
        heads.iter().enumerate().map(|(k, &head)| BeamStem { x: 3.0 * k as f64, head, dir, stack: THICK / 2.0 + (count - 1) as f64 * STEP }).collect()
    }

    /// Whether `y` is one of the positions against the lines.
    fn on_position(y: f64) -> bool {
        let sit = (THICK - 0.1) / 2.0;
        let f = y - y.floor();
        [0.0, sit, 0.5, 1.0 - sit, 1.0].iter().any(|q| (f - q).abs() < 1e-9)
    }

    type Case<'a> = (&'a [f64], f64, i64);
    const CASES: [Case<'static>; 8] = [
        (&[-3.0, -2.0], 1.0, 1),
        (&[-1.0, 0.5, 1.0, -0.5], 1.0, 1),
        (&[1.5, 2.5, 0.5], -1.0, 2),
        (&[-0.5, -1.0, -1.5, -2.0], 1.0, 2),
        (&[3.0, 0.0], -1.0, 1),
        (&[0.0, 0.0, 0.5], 1.0, 3),
        (&[-5.0, -4.0], 1.0, 1),
        (&[4.0, 5.5, 3.0, 4.5], -1.0, 2),
    ];

    /// Every end on a position, no stem short of its least, the slant the
    /// notes' way, flat for a bulge, never as steep as the notes.
    #[test]
    fn a_free_beam_keeps_the_rules() {
        for (heads, dir, count) in CASES {
            let st = stems(heads, dir, count);
            let (l, r) = place_beam(&st, &shape(count, &[]));
            assert!(on_position(l) && on_position(r), "{heads:?}: {l} {r}");
            for s in &st {
                let y = l + (r - l) * s.x / st.last().unwrap().x;
                let reach = dir * (y - s.head) + THICK / 2.0;
                assert!(reach >= shortest_reach(count) - 1e-9, "{heads:?}: a stem reaching {reach}");
            }
            let notes = heads[heads.len() - 1] - heads[0];
            let rise = r - l;
            if bulges(&st) || notes == 0.0 {
                assert!(rise.abs() < 1e-9, "{heads:?}: flat, not {rise}");
            } else {
                assert!(rise * notes > 0.0, "{heads:?}: the notes' way, not {rise}");
                assert!(rise.abs() < notes.abs(), "{heads:?}: {rise} as steep as the notes");
            }
            // Something far from it changes nothing.
            let far = [Keepout { x0: 1.0, x1: 2.0, y0: dir * -9.0 - 0.5, y1: dir * -9.0 + 0.5, weight: 1.0 }];
            assert_eq!(place_beam(&st, &shape(count, &far)), (l, r));
        }
    }

    /// Two notes far below the staff: stems to the middle line, and still a
    /// slight slant their way.
    #[test]
    fn two_notes_far_out_still_slant() {
        let (l, r) = place_beam(&stems(&[-6.0, -5.0], 1.0, 1), &shape(1, &[]));
        assert!(l.min(r) >= -1e-9, "to the middle line: {l} {r}");
        assert!(r > l && r - l <= 1.0, "{l} {r}");
    }

    /// No staff line leaves a sliver of white at a beam's end, nor does a
    /// flat beam float in a space.
    #[test]
    fn no_sliver_of_white_at_an_end() {
        for (heads, dir, count) in CASES {
            let st = stems(heads, dir, count);
            let (l, r) = place_beam(&st, &shape(count, &[]));
            for y in [l, r] {
                for k in 0..count {
                    let middle = y - dir * k as f64 * STEP;
                    for line in LINES {
                        let white = (line - middle).abs() - THICK / 2.0 - 0.05;
                        assert!(white <= 0.0 || white >= SLIVER, "{heads:?}: {white} of white by the line {line}");
                    }
                }
            }
            if l == r && l.abs() < 2.0 {
                assert!(((l - l.floor()) - 0.5).abs() > 1e-9, "{heads:?}: a flat beam floating at {l}");
            }
        }
    }

    /// A ceiling on the slant, and damping.
    #[test]
    fn the_slant_has_a_ceiling_and_damps() {
        let (l, r) = place_beam(&stems(&[-4.0, 2.0], 1.0, 1), &shape(1, &[]));
        assert!(r - l > 0.0 && r - l <= ceiling(3.0) + 0.5, "an octave and a half up: {}", r - l);
        let mut damped = shape(1, &[]);
        damped.damping = f64::INFINITY;
        let (l, r) = place_beam(&stems(&[-4.0, 2.0], 1.0, 1), &damped);
        assert_eq!(l, r);
    }

    /// A head in a beam's way: the beam goes past it, away from its own
    /// heads, half a space clear.
    #[test]
    fn a_beam_goes_past_a_head_in_its_way() {
        let head = [Keepout { x0: 1.0, x1: 2.2, y0: 0.0, y1: 1.0, weight: 1.0 }];
        let (l, r) = place_beam(&stems(&[-3.0, -2.0], 1.0, 1), &shape(1, &head));
        for x in [1.0, 2.2] {
            let bottom = l + (r - l) * x / 3.0 - THICK / 2.0;
            assert!(bottom >= 1.0 + CLEARANCE - 1e-9, "the beam's lower edge at {bottom}, the head's top at 1");
        }
        let head = [Keepout { x0: 1.0, x1: 2.2, y0: -1.0, y1: 0.0, weight: 1.0 }];
        let (l, r) = place_beam(&stems(&[3.0, 2.0], -1.0, 1), &shape(1, &head));
        for x in [1.0, 2.2] {
            let top = l + (r - l) * x / 3.0 + THICK / 2.0;
            assert!(top <= -1.0 - CLEARANCE + 1e-9, "the beam's upper edge at {top}, the head's bottom at -1");
        }
    }

    /// Two beams keep both clear, the inner one too; no stem is shorter for it.
    #[test]
    fn a_second_beam_clears_it_too_and_no_stem_is_shorter() {
        let head = [Keepout { x0: 0.5, x1: 1.7, y0: 0.6, y1: 1.6, weight: 1.0 }];
        let free = place_beam(&stems(&[-2.0, -2.0], 1.0, 2), &shape(2, &[]));
        let (l, r) = place_beam(&stems(&[-2.0, -2.0], 1.0, 2), &shape(2, &head));
        assert!(l >= free.0 && r >= free.1, "{l} {r}, without the head {free:?}");
        let inner = l.min(r) - THICK / 2.0 - STEP;
        assert!(inner >= 1.6 + CLEARANCE - 1e-9, "the inner beam's lower edge at {inner}, the head's top at 1.6");
    }

    /// A tall thing — a clef — in the way: the beam goes over it.
    #[test]
    fn a_beam_keeps_off_a_clef() {
        let clef = [Keepout { x0: 1.0, x1: 2.0, y0: -1.2, y1: 1.3, weight: 1.0 }];
        let (l, r) = place_beam(&stems(&[-3.0, -2.5], 1.0, 1), &shape(1, &clef));
        let bottom = l.min(r) - THICK / 2.0;
        assert!(bottom >= 1.3 + CLEARANCE - 0.1, "the beam's lower edge at {bottom}, the clef's top at 1.3");
    }

    /// A knee: between its two sides, each stem at least its least.
    #[test]
    fn a_knee_lies_between_its_sides() {
        let st = [
            BeamStem { x: 0.0, head: 4.0, dir: -1.0, stack: THICK / 2.0 },
            BeamStem { x: 3.0, head: -5.0, dir: 1.0, stack: THICK / 2.0 },
            BeamStem { x: 6.0, head: 4.5, dir: -1.0, stack: THICK / 2.0 },
            BeamStem { x: 9.0, head: -4.5, dir: 1.0, stack: THICK / 2.0 },
        ];
        let mut knee = shape(1, &[]);
        knee.staff = None;
        let (l, r) = place_beam(&st, &knee);
        assert!(r >= l, "both sides rise: {l} {r}");
        for s in &st {
            let y = l + (r - l) * s.x / 9.0;
            assert!(s.dir * (y - s.head) + THICK / 2.0 >= shortest_reach(1) - 1e-9, "{s:?} at {y}");
        }
    }
}
