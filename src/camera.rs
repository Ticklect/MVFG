// SPDX-License-Identifier: GPL-3.0-or-later
// From LumeGX-RDNA1 1.0.17, crates/larp-gpu/src/mvfg.rs (Copyright (C) 2026 the LumeGX contributors), changed for this
// project. NOTICE has the authors and the additional terms.
//! The camera's way from one frame to the next, and where it is at a moment between them.

/// The game's camera in two frames, as matrices from clip space to clip space, both without jitter. Row vectors: a point
/// is `[x, y, depth, 1] * m`, with Direct3D's clip space (y up) and the depth as it is in the depth texture.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Camera {
    /// From this frame's clip space to that of the frame before.
    pub to_previous: [[f32; 4]; 4],
    /// And back.
    pub from_previous: [[f32; 4]; 4],
}

impl Camera {
    /// From the view-projection matrices of this frame and of the one before (row vectors, no jitter: `world * m`).
    /// `None` if one has no inverse. In a large world take both relative to a point near the camera: 32 bits are
    /// too few for far coordinates.
    pub fn from_view_projection(current: &[[f32; 4]; 4], previous: &[[f32; 4]; 4]) -> Option<Camera> {
        let [now, before] = [current, previous].map(|m| m.map(|r| r.map(f64::from)));
        let single = |m: M4| m.map(|r| r.map(|v| v as f32));
        Some(Camera { to_previous: single(mul(&inverse(&now)?, &before)), from_previous: single(mul(&inverse(&before)?, &now)) })
    }
}

/// Whether the camera (`to_earlier`, [`packed`]) turned by more than a tenth of the picture since the frame before,
/// about something close and without going far: only then may the vectors be lost. Driving on, the car would split.
pub(crate) fn turned(to_earlier: &[[f32; 4]; 3], render: [u32; 2], planes: [f32; 2], depth_inverted: bool) -> bool {
    let [x, y, w] = to_earlier;
    let far = if depth_inverted { 0.0 } else { 1.0 };
    let of = |row: &[f32; 4]| row[2] * far + row[3];
    let near = planes[0].min(planes[1]);
    // (The middle of the picture, and half of it is one in clip space. Turned right round, it is behind the camera.)
    let turn = (of(x) / of(w) * render[0] as f32).hypot(of(y) / of(w) * render[1] as f32) / 2.0;
    (of(w) < 1e-4 || turn > 0.1 * render[0] as f32) && x[2].hypot(y[2]) * near < 4.0 * x[3].hypot(y[3]) && w[2].abs() * near < 3.0
}

/// Of a matrix for row vectors the columns of x, y and w (z is not used; the root signature has room for just this).
pub(crate) type Packed = [[f32; 4]; 3];
pub(crate) fn packed(m: &[[f32; 4]; 4]) -> Packed {
    [0, 1, 3].map(|c| [0, 1, 2, 3].map(|r| m[r][c]))
}

pub(crate) type M4 = [[f64; 4]; 4];
const ONE: M4 = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 1.0, 0.0], [0.0, 0.0, 0.0, 1.0]];
pub(crate) fn mul(a: &M4, b: &M4) -> M4 {
    [0, 1, 2, 3].map(|r| [0, 1, 2, 3].map(|c| (0..4).map(|k| a[r][k] * b[k][c]).sum()))
}
pub(crate) fn inverse(m: &M4) -> Option<M4> {
    let mut a = *m;
    let mut out = ONE;
    for i in 0..4 {
        let pivot = (i..4).max_by(|&x, &y| a[x][i].abs().total_cmp(&a[y][i].abs()))?;
        a.swap(i, pivot);
        out.swap(i, pivot);
        let d = a[i][i];
        if !d.is_finite() || d.abs() < 1e-14 {
            return None;
        }
        for c in 0..4 {
            a[i][c] /= d;
            out[i][c] /= d;
        }
        for r in (0..4).filter(|&r| r != i) {
            let f = a[r][i];
            for c in 0..4 {
                a[r][c] -= f * a[i][c];
                out[r][c] -= f * out[i][c];
            }
        }
    }
    Some(out)
}
/// The way from one frame's camera to another's: the matrix's logarithm, a power of the matrix being the camera on its way
/// there, turning evenly about what it turns about. None: it has no such way.
#[derive(Clone, Copy)]
pub(crate) struct Way(M4);
/// How often [`Way`] takes the root of a matrix before what is left is as good as straight.
const ROOTS: i32 = 14;
impl Way {
    pub(crate) fn new(m: &[[f32; 4]; 4]) -> Option<Way> {
        let mut whole = m.map(|r| r.map(f64::from));
        for _ in 0..ROOTS {
            // (Denman and Beavers' iteration.)
            let (mut y, mut z) = (whole, ONE);
            for _ in 0..12 {
                let (iy, iz) = (inverse(&y)?, inverse(&z)?);
                let mean = |a: &M4, b: &M4| [0, 1, 2, 3].map(|r| [0, 1, 2, 3].map(|c| (a[r][c] + b[r][c]) * 0.5));
                (y, z) = (mean(&y, &iz), mean(&z, &iy));
            }
            let (back, most) = (mul(&y, &y), whole.as_flattened().iter().fold(0.0f64, |a, v| a.max(v.abs())));
            let near = |(a, b): (&f64, &f64)| (a - b).abs() < 1e-4 * most;
            if !back.as_flattened().iter().zip(whole.as_flattened()).all(near) {
                return None;
            }
            whole = y;
        }
        let little = add(&whole, &ONE, -1.0);
        Some(Way(add(&little, &mul(&little, &little), -0.5).map(|r| r.map(|v| v * 2f64.powi(ROOTS)))))
    }
    /// The camera at `t`, 0 to 1, of the way, `bend` ([`bend`]) added.
    pub(crate) fn at(&self, t: f32, bend: &M4) -> M4 {
        let t = f64::from(t).clamp(0.0, 1.0);
        let part = 2f64.powi(-ROOTS);
        let little = add(&[[0.0; 4]; 4], &self.0, t * part);
        let little = add(&little, bend, t * (t - 1.0) * 0.5 * part);
        let mut m = add(&add(&ONE, &little, 1.0), &mul(&little, &little), 0.5);
        for _ in 0..ROOTS {
            m = mul(&m, &m);
        }
        m
    }
    /// Where it moves some points of the picture, near and far, each at first.
    fn moves(m: &M4, planes: [f32; 2], inverted: bool) -> [f64; 36] {
        let near = f64::from(planes[0].min(planes[1]));
        std::array::from_fn(|i| {
            let (x, y) = ([-0.7, 0.0, 0.7][i / 2 % 3], [-0.7, 0.7][i / 6 % 2]);
            let rz = [near / 6.0, near / 20.0, 0.0][i / 12];
            let p = [x, y, if inverted { rz } else { 1.0 - rz }, 1.0];
            let to = |c: usize| (0..4).map(|r| p[r] * m[r][c]).sum::<f64>();
            // (Its w is 1 on the far side of the projection's matrix, whatever its distance.)
            if i % 2 == 0 { to(0) - x * to(3) } else { to(1) - y * to(3) }
        })
    }
}
fn add(a: &M4, b: &M4, by: f64) -> M4 {
    [0, 1, 2, 3].map(|r| [0, 1, 2, 3].map(|c| a[r][c] + b[r][c] * by))
}
/// The way before, and what [`bend`] found of it: how it bent, and how much faster it was than the one before that.
#[derive(Clone, Copy)]
pub(crate) struct Before {
    pub way: Way,
    pub bends: M4,
    pub faster: f64,
}
/// How the camera's way bends: what this way has that the one before had not. A camera that shakes bends back at once: only
/// as far as it went on bending as before. Likewise what it is faster or slower (the frames' times say little of that alone).
/// And what the next is to know, and whether the way is a curve, and goes on as one.
pub(crate) fn bend(way: &Way, before: &Before, planes: [f32; 2], inverted: bool) -> (M4, Before, bool) {
    let dot = |a: &[f64; 36], b: &[f64; 36]| a.iter().zip(b).map(|(a, b)| a * b).sum::<f64>();
    let seen = |m: &M4| Way::moves(m, planes, inverted);
    let (now, then) = (seen(&way.0), seen(&before.way.0));
    let faster = dot(&now, &then) / dot(&then, &then);
    let nothing = [[0.0; 4]; 4];
    if !(faster > 0.4 && faster < 2.5) {
        return (nothing, Before { way: *way, bends: nothing, faster: 1.0 }, false);
    }
    let bends = add(&way.0, &before.way.0, -faster);
    let (new, old) = (seen(&bends), seen(&before.bends));
    let share = dot(&new, &old) / dot(&new, &new);
    let share = if share.is_finite() { share.clamp(0.0, 1.0) } else { 0.0 };
    // (Not of a flick: there one frame says nothing of the next.)
    let (a, b) = (faster - 1.0, before.faster - 1.0);
    let sure = ((0.5 - a.abs()) / 0.2).clamp(0.0, 1.0);
    let bent = add(&nothing, &bends, share * sure);
    let quicker = if a * b > 0.0 { sure * a.signum() * a.abs().min(b.abs()) } else { 0.0 };
    // (Of the picture's half: a bend to be seen at all.)
    let much = dot(&new, &new) > 36.0 * 0.002 * 0.002;
    (add(&bent, &before.way.0, quicker), Before { way: *way, bends, faster }, much && share > 0.5)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A camera turned by `angle` to the side and moved by `by` along its look, near plane 0.05, depth inverted.
    fn camera(angle: f32, aside: f32, ahead: f32) -> [[f32; 4]; 3] {
        let (s, c) = angle.sin_cos();
        // View space looks down -z; clip: x, y scaled, z the near plane, w = -z.
        let (near, half) = (0.05, [1.0, 16.0 / 9.0]);
        let from_clip = [[1.0 / half[0], 0.0, 0.0, 0.0], [0.0, 1.0 / half[1], 0.0, 0.0], [0.0, 0.0, 0.0, 1.0 / near], [0.0, 0.0, -1.0, 0.0]];
        let moved = [[c, 0.0, s, 0.0], [0.0, 1.0, 0.0, 0.0], [-s, 0.0, c, 0.0], [aside, 0.0, ahead, 1.0]];
        let to_clip = [[half[0], 0.0, 0.0, 0.0], [0.0, half[1], 0.0, 0.0], [0.0, 0.0, 0.0, -1.0], [0.0, 0.0, near, 0.0]];
        let mul = |a: &[[f32; 4]; 4], b: &[[f32; 4]; 4]| -> [[f32; 4]; 4] {
            std::array::from_fn(|i| std::array::from_fn(|j| (0..4).map(|k| a[i][k] * b[k][j]).sum()))
        };
        packed(&mul(&mul(&from_clip, &moved), &to_clip))
    }

    #[test]
    fn only_a_hard_turn_about_something_close_is_looked_at() {
        let hard = |angle, aside, ahead| turned(&camera(angle, aside, ahead), [1920, 1080], [10000.0, 0.05], true);
        assert!(!hard(0.0, 0.0, 0.0), "standing still");
        assert!(!hard(0.05, 0.1, 0.0), "a slow turn");
        assert!(hard(0.5, 0.8, 0.2), "a flick");
        assert!(hard(-0.5, -0.8, 0.2), "and the other way");
        assert!(hard(2.5, 1.0, 1.0), "right round");
        assert!(!hard(0.5, 0.8, 5.0), "going far, as in a car");
        assert!(!hard(0.5, 6.0, 0.0), "going far to the side");
    }

    /// A turn about something in front of the camera, halfway: half the turn, on the arc. And what no camera makes is refused.
    #[test]
    fn the_way_between_two_cameras_is_an_arc() {
        // (A row vector times it: a turn by `a` about the vertical axis through z = 4.)
        let turn = |a: f32| {
            let (s, c) = a.sin_cos();
            [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [-4.0 * s, 0.0, 4.0 - 4.0 * c, 1.0]]
        };
        let way = Way::new(&turn(0.4)).expect("a way");
        for t in [0.0f32, 0.25, 0.5, 0.8, 1.0] {
            let (got, want) = (way.at(t, &[[0.0; 4]; 4]), turn(0.4 * t));
            for (g, w) in got.as_flattened().iter().zip(want.as_flattened()) {
                assert!((g - f64::from(*w)).abs() < 1e-3, "at {t}: {got:?}, not {want:?}");
            }
        }
        assert!(Way::new(&[[f32::NAN; 4]; 4]).is_none());
        assert!(Way::new(&[[0.0; 4]; 4]).is_none());
    }

    /// A camera that turns while it goes straight on, as beside a car: the way it bent before says where it is halfway. One that
    /// shakes goes the even way.
    #[test]
    fn the_way_bends_on_as_before() {
        // (From its space at the moment `a` to that at `b`: a turn of 0.2 a frame, 2 to the side and 1 on.)
        let at = |k: f64| {
            let (s, c) = (0.2 * k).sin_cos();
            [[c, 0.0, -s, 0.0], [0.0, 1.0, 0.0, 0.0], [s, 0.0, c, 0.0], [2.0 * k, 0.0, k, 1.0]]
        };
        // (Clip space: as wide as deep, and depth 0.1 over the distance.)
        let lens = [[1.0, 0.0, 0.0, 0.0], [0.0, 1.0, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [0.0, 0.0, 0.1, 0.0]];
        let between = |a: f64, b: f64| {
            let to = |k: f64| mul(&inverse(&lens).expect("an inverse"), &at(k));
            mul(&to(a), &inverse(&to(b)).expect("an inverse"))
        };
        let way = |a: f64| Way::new(&between(a, a + 1.0).map(|r| r.map(|v| v as f32))).expect("a way");
        let nothing = [[0.0; 4]; 4];
        let first = Before { way: way(0.0), bends: nothing, faster: 1.0 };
        let (_, before, _) = bend(&way(1.0), &first, [0.1, 1000.0], true);
        let (bent, _, curve) = bend(&way(2.0), &before, [0.1, 1000.0], true);
        assert!(curve);
        let off = |bend: &M4| {
            let (got, want) = (way(2.0).at(0.5, bend), between(2.0, 2.5));
            got.as_flattened().iter().zip(want.as_flattened()).map(|(a, b)| (a - b).abs()).fold(0.0, f64::max)
        };
        assert!(off(&bent) < 0.3 * off(&nothing), "{} of {}", off(&bent), off(&nothing));
        let shaken = Before { bends: add(&nothing, &before.bends, -1.0), faster: 2.0 - before.faster, ..before };
        let (bent, _, curve) = bend(&way(2.0), &shaken, [0.1, 1000.0], true);
        assert!(!curve && off(&bent) == off(&nothing));
    }

    #[test]
    fn two_view_projections_give_the_way_between_them() {
        // (Row vectors, looking down +z, near plane 0.1, inverted depth; the second camera is 1 to the right.)
        let at = |x: f32| [[1.0, 0.0, 0.0, 0.0], [0.0, 1.5, 0.0, 0.0], [0.0, 0.0, 0.0, 1.0], [-x, 0.0, 0.1, 0.0]];
        let camera = Camera::from_view_projection(&at(1.0), &at(0.0)).expect("a camera");
        // What is straight ahead now, 10 deep (0.1 / 10), was 1 to the right of the middle: 0.1 of its depth.
        let p = [0.0, 0.0, 0.01, 1.0f32];
        let to: [f32; 4] = std::array::from_fn(|c| (0..4).map(|r| p[r] * camera.to_previous[r][c]).sum());
        assert!((to[0] / to[3] - 0.1).abs() < 1e-6 && (to[2] / to[3] - 0.01).abs() < 1e-6, "{to:?}");
        assert_eq!(Camera::from_view_projection(&at(1.0), &[[0.0; 4]; 4]), None);
    }
}
