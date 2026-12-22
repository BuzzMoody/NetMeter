//! What the chart shows: a row of points and a window onto them.
//!
//! The 1-minute chart scrolls all the time (`scroll`). The others hold still until their
//! data changes, about once a minute, and then glide to it (`follow`): the window slides
//! on to let a new point in, or widens, while heights that changed move to their new
//! values. Positions are point indices; the flyout turns them into pixels.

use crate::anim::lerp;
use crate::history::View;

/// Seconds a glide takes.
const GLIDE: f32 = 0.6;

#[derive(Default)]
pub struct Curve {
    /// `pts[i]` covers the time from `t0 + i·dt`. Those outside the window are off-screen.
    pub pts: Vec<(f32, f32)>,
    pub t0: f64,
    pub dt: f64,
    /// Index at the chart's left edge, and the number of steps across the chart.
    pub left: f32,
    pub span: f32,
    from: Pose,
    to: Pose,
    goal: View,
    /// Progress of the glide; 1 = arrived.
    p: f32,
}

#[derive(Default)]
struct Pose {
    pts: Vec<(f32, f32)>,
    left: f32,
    span: f32,
}

#[derive(PartialEq, Debug)]
pub enum Step {
    /// Nothing changed since the last call.
    Still,
    Moved,
    /// The new data has nothing in common with the old: it was swapped, not glided to.
    Cut,
}

impl Curve {
    pub fn clear(&mut self) {
        *self = Self::default();
    }

    pub fn gliding(&self) -> bool {
        !self.pts.is_empty() && self.p < 1.0
    }

    /// Continuous scrolling: `phase` is the progress (0..1) towards the next point. The
    /// newest one slides in from beyond the right edge, so the line never jumps.
    pub fn scroll(&mut self, v: &View, phase: f32) {
        self.pts.clone_from(&v.pts);
        (self.t0, self.dt) = (v.t0, v.dt);
        self.span = v.pts.len() as f32 - 2.0;
        self.left = phase;
        self.p = 1.0;
    }

    /// Moves on by `dt` seconds towards `v`.
    pub fn follow(&mut self, v: &View, dt: f32) -> Step {
        if *v != self.goal {
            let first = self.pts.is_empty();
            self.goal = v.clone();
            if first || !self.aim() {
                self.arrive();
                return if first { Step::Moved } else { Step::Cut };
            }
        } else if self.p >= 1.0 {
            return Step::Still;
        }
        self.p += dt / GLIDE;
        if self.p >= 1.0 {
            self.arrive();
            return Step::Moved;
        }
        let e = self.p * self.p * (3.0 - 2.0 * self.p);
        let (a, b) = (&self.from, &self.to);
        self.pts.clear();
        self.pts.extend(a.pts.iter().zip(&b.pts).map(|(a, b)| (lerp(a.0, b.0, e), lerp(a.1, b.1, e))));
        self.left = lerp(a.left, b.left, e);
        self.span = lerp(a.span, b.span, e);
        Step::Moved
    }

    /// Shows exactly the goal, dropping points that have left.
    fn arrive(&mut self) {
        self.pts.clone_from(&self.goal.pts);
        (self.t0, self.dt) = (self.goal.t0, self.goal.dt);
        (self.left, self.span) = window(&self.goal);
        self.p = 1.0;
    }

    /// Sets up a glide from what is on show now to the goal, over all the points either
    /// has. False if they don't share a row of points.
    fn aim(&mut self) -> bool {
        let v = &self.goal;
        let ahead = (v.t0 - self.t0) / v.dt;
        let off = ahead.round();
        if v.dt != self.dt || (ahead - off).abs() > 0.01 || off < 0.0 || off >= self.pts.len() as f64 {
            return false;
        }
        let off = off as usize;
        let mut from = self.pts.clone();
        // New points start in line with the last two, which leaves the curve on show
        // exactly as it was, and find their height on the way in. (Such a line may well run
        // below zero, so a point's height only means something once it is in the window.)
        let last = from[from.len() - 1];
        let prev = from[from.len().saturating_sub(2)];
        for k in 1..=(off + v.pts.len()).saturating_sub(from.len()) {
            let on = |prev: f32, last: f32| last + (last - prev) * k as f32;
            from.push((on(prev.0, last.0), on(prev.1, last.1)));
        }
        let mut to = from.clone();
        to[off..off + v.pts.len()].copy_from_slice(&v.pts);
        let (left, span) = window(v);
        self.to = Pose { pts: to, left: left + off as f32, span };
        self.from = Pose { pts: from, left: self.left, span: self.span };
        self.p = 0.0;
        true
    }
}

/// The window that shows all of `v` but its lead-in.
fn window(v: &View) -> (f32, f32) {
    (v.lead as f32, (v.pts.len() - 1 - v.lead) as f32)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Points `from..to` of an endless row of made-up heights, the first one a lead-in.
    fn view(from: usize, to: usize) -> View {
        let pts = (from..to).map(|i| ((i * 7919 % 50) as f32, (i * 104_729 % 50) as f32)).collect();
        View { pts, t0: from as f64 * 60.0, dt: 60.0, lead: 1 }
    }
    fn settled(v: &View) -> Curve {
        let mut c = Curve::default();
        c.follow(v, 0.01);
        c
    }
    /// Where the point covering time `t` is, in steps from the left edge.
    fn place(c: &Curve, t: f64) -> f32 {
        ((t - c.t0) / c.dt) as f32 - c.left
    }

    #[test]
    fn a_new_point_glides_in_and_then_it_rests() {
        let (a, b) = (view(10, 71), view(11, 72));
        let mut c = settled(&a);
        assert_eq!(c.follow(&a, 0.01), Step::Still);
        let t = 40.0 * 60.0;
        let mut was = place(&c, t);
        let (start, value) = (was, c.pts[30]);
        let mut frames = 0;
        while c.follow(&b, 0.01) != Step::Still {
            let at = place(&c, t);
            assert!(at <= was && was - at < 0.05, "jumped from {was} to {at}");
            assert_eq!(c.pts[((t - c.t0) / c.dt) as usize], value);
            was = at;
            frames += 1;
        }
        assert!((start - was - 1.0).abs() < 1e-4);
        assert!((60..=61).contains(&frames), "took {frames} frames of 10 ms");
        assert!(!c.gliding() && c.pts == b.pts);
    }

    #[test]
    fn a_glide_starts_from_what_is_on_show() {
        let (a, mut b) = (view(10, 71), view(10, 72)); // a month: only the end moves
        b.pts[60].0 += 9.0;
        let mut c = settled(&a);
        c.follow(&b, 0.0);
        assert_eq!((c.left, c.span), window(&a));
        assert_eq!(c.pts[..61], a.pts[..]);
        assert_eq!(c.pts[61].1, 2.0 * a.pts[60].1 - a.pts[59].1); // in line with the last two
        // Data that changes again on the way doesn't make it jump.
        c.follow(&b, 0.3);
        let (left, span, pts) = (c.left, c.span, c.pts.clone());
        c.follow(&view(11, 73), 0.0);
        assert_eq!((c.left, c.span), (left, span));
        assert_eq!(c.pts[..62], pts[..]);
    }

    #[test]
    fn unrelated_data_is_swapped() {
        let mut c = settled(&view(10, 71));
        assert_eq!(c.follow(&view(500, 561), 0.01), Step::Cut); // hours asleep
        assert!(!c.gliding());
        let coarser = View { dt: 120.0, ..view(500, 561) };
        assert_eq!(c.follow(&coarser, 0.01), Step::Cut);
        assert_eq!(c.follow(&View { t0: coarser.t0 + 60.0, ..coarser.clone() }, 0.01), Step::Cut); // off the grid
        assert_eq!(c.follow(&view(400, 461), 0.01), Step::Cut); // the clock went back
        assert_eq!(c.pts, view(400, 461).pts);
    }
}
