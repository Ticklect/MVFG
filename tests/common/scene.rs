// SPDX-License-Identifier: GPL-3.0-or-later
//! A small moving scene, drawn on the processor by casting rays: ground, houses, thin poles and a ball that rolls
//! across, seen from a camera that drives forward and turns. It gives what a game would: picture, depth, motion vectors
//! and camera; and, unlike a game, the true picture of any moment between two frames.

pub const NEAR: f32 = 0.1;
pub const FAR: f32 = 1000.0;
/// The time from one frame to the next, s.
pub const STEP: f32 = 1.0 / 30.0;

type V3 = [f32; 3];
type M4 = [[f32; 4]; 4];
fn add(a: V3, b: V3, by: f32) -> V3 {
    [0, 1, 2].map(|i| a[i] + b[i] * by)
}
fn dot(a: V3, b: V3) -> f32 {
    a[0] * b[0] + a[1] * b[1] + a[2] * b[2]
}

#[derive(Clone, Copy)]
pub struct Scene {
    /// How fast the camera drives (m/s) and turns (radians/s).
    pub speed: f32,
    pub turn: f32,
    /// How fast the ball rolls (m/s).
    pub ball: f32,
}

/// One frame as a game gives it.
pub struct Rendered {
    /// RGBA, 8 bits each.
    pub color: Vec<u8>,
    pub depth: Vec<u8>,
    /// Two floats a texel: how far it was, in render pixels, in the frame before.
    pub motion: Vec<u8>,
    pub jitter: [f32; 2],
}

struct Hit {
    /// The distance along the view's axis, the place, and how fast it moves.
    z: f32,
    at: V3,
    velocity: V3,
    color: V3,
}

fn hash(x: i32, y: i32) -> f32 {
    let mut n = (x as u32).wrapping_mul(374_761_393).wrapping_add((y as u32).wrapping_mul(668_265_263));
    n = (n ^ (n >> 13)).wrapping_mul(1_274_126_177);
    ((n ^ (n >> 16)) & 0xFFFF) as f32 / 65535.0
}
/// Soft noise, 0 to 1, about one feature to a unit.
fn noise(x: f32, y: f32) -> f32 {
    let (fx, fy) = (x.floor(), y.floor());
    let (u, v) = (x - fx, y - fy);
    let (u, v) = (u * u * (3.0 - 2.0 * u), v * v * (3.0 - 2.0 * v));
    let h = |i, j| hash(fx as i32 + i, fy as i32 + j);
    (h(0, 0) * (1.0 - u) + h(1, 0) * u) * (1.0 - v) + (h(0, 1) * (1.0 - u) + h(1, 1) * u) * v
}
/// A surface's look at (x, y) metres of it. Its details fade before they get as small as a pixel.
fn look(x: f32, y: f32, distance: f32) -> f32 {
    [(0.6, 0.30), (2.0, 0.25), (7.0, 0.20)].iter().fold(0.55, |sum, &(often, much)| {
        let fade = (60.0 / (often * distance) - 0.5).clamp(0.0, 1.0);
        sum + (noise(x * often, y * often) - 0.5) * much * fade
    })
}

/// Houses and poles: the middle, half the size, the colour.
const BOXES: [(V3, V3, V3); 8] = [
    ([-9.0, 3.0, 22.0], [3.0, 3.0, 4.0], [0.95, 0.75, 0.55]),
    ([9.0, 4.0, 30.0], [3.5, 4.0, 5.0], [0.60, 0.75, 0.95]),
    ([-11.0, 5.0, 48.0], [4.0, 5.0, 5.0], [0.80, 0.90, 0.65]),
    ([13.0, 6.0, 60.0], [5.0, 6.0, 6.0], [0.90, 0.60, 0.60]),
    ([-3.5, 2.5, 12.0], [0.06, 2.5, 0.06], [0.35, 0.35, 0.40]),
    ([4.0, 2.5, 15.0], [0.06, 2.5, 0.06], [0.35, 0.35, 0.40]),
    ([-3.5, 2.5, 26.0], [0.06, 2.5, 0.06], [0.35, 0.35, 0.40]),
    ([2.2, 0.5, 9.0], [0.5, 0.5, 0.5], [0.90, 0.35, 0.25]),
];
const BALL: f32 = 0.9;

impl Scene {
    pub const DRIVE: Scene = Scene { speed: 8.0, turn: 0.35, ball: 5.0 };

    fn eye(&self, time: f32) -> (V3, f32) {
        ([0.0, 1.6, self.speed * time], self.turn * time)
    }
    fn ball(&self, time: f32) -> V3 {
        [-2.5 + self.ball * time, BALL, 11.0]
    }

    /// The world to clip space, for row vectors; the depth is inverted.
    pub fn view_projection(&self, time: f32, aspect: f32) -> M4 {
        let (eye, yaw) = self.eye(time);
        let (s, c) = yaw.sin_cos();
        let (sx, sy) = (1.2 / aspect, 1.2);
        let (a, b) = (-NEAR / (FAR - NEAR), NEAR * FAR / (FAR - NEAR));
        // (To the right (c, 0, -s), up, ahead (s, 0, c).)
        let row = |v: V3, w: f32| [(v[0] * c - v[2] * s) * sx, v[1] * sy, a * (v[0] * s + v[2] * c) + b * w, v[0] * s + v[2] * c];
        [row([1.0, 0.0, 0.0], 0.0), row([0.0, 1.0, 0.0], 0.0), row([0.0, 0.0, 1.0], 0.0), row([-eye[0], -eye[1], -eye[2]], 1.0)]
    }

    /// What is seen in the direction of `x`, `y` (-1 to 1, y up).
    fn cast(&self, time: f32, aspect: f32, x: f32, y: f32) -> (Hit, V3) {
        let (eye, yaw) = self.eye(time);
        let (s, c) = yaw.sin_cos();
        let (vx, vy) = (x * aspect / 1.2, y / 1.2);
        let dir = [vx * c + s, vy, -vx * s + c]; // (1 along the view's axis, so that distances are depths)
        let still = [0.0; 3];
        let haze = (0.5 + 0.5 * y).clamp(0.0, 1.0);
        let cloud = noise((yaw + vx) * 6.0, vy * 9.0);
        let sky = [0.55 - 0.25 * haze + 0.2 * cloud, 0.7 - 0.2 * haze + 0.15 * cloud, 0.95];
        let mut hit = Hit { z: f32::INFINITY, at: dir, velocity: still, color: sky };
        if dir[1] < 0.0 {
            let z = -eye[1] / dir[1];
            let at = add(eye, dir, z);
            if z < 400.0 {
                let line = at[0].abs() < 0.12 && at[2].rem_euclid(4.0) < 2.0 && z < 60.0;
                let g = look(at[0], at[2], z);
                hit = Hit { z, at, velocity: still, color: if line { [0.95, 0.95, 0.85] } else { [g * 0.8, g * 0.8, g * 0.82] } };
            }
        }
        for (mid, half, color) in BOXES {
            let (mut enter, mut leave, mut side) = (f32::MIN, f32::MAX, 0);
            for i in 0..3 {
                let (a, b) = ((mid[i] - half[i] - eye[i]) / dir[i], (mid[i] + half[i] - eye[i]) / dir[i]);
                if a.min(b) > enter {
                    (enter, side) = (a.min(b), i);
                }
                leave = leave.min(a.max(b));
            }
            if enter > NEAR && enter < leave && enter < hit.z {
                let at = add(eye, dir, enter);
                let light = [0.75, 1.0, 0.95][side] * (0.45 + look(at[0] + at[2], at[1] * 1.3, enter));
                hit = Hit { z: enter, at, velocity: still, color: color.map(|v| v * light) };
            }
        }
        let (from, dd) = (add(eye, self.ball(time), -1.0), dot(dir, dir));
        let half = dot(from, dir) / dd;
        let inside = half * half - (dot(from, from) - BALL * BALL) / dd;
        if inside > 0.0 {
            let z = -half - inside.sqrt();
            if z > NEAR && z < hit.z {
                let at = add(eye, dir, z);
                // (It slides: the look goes with it.)
                let on = add(at, self.ball(time), -1.0);
                let light = 0.55 + 0.45 * (on[1] / BALL * 0.8 - on[0] / BALL * 0.5).clamp(-0.6, 1.0);
                let spot = if noise(on[0] * 3.0 + 9.0, on[1] * 3.0) > 0.5 { [0.2, 0.75, 0.45] } else { [0.95, 0.9, 0.3] };
                hit = Hit { z, at, velocity: [self.ball, 0.0, 0.0], color: spot.map(|v| v * light) };
            }
        }
        (hit, dir)
    }

    /// The picture at a moment, RGBA of 8 bits, nine rays to a pixel.
    pub fn picture(&self, time: f32, size: [u32; 2]) -> Vec<u8> {
        let aspect = size[0] as f32 / size[1] as f32;
        rows(size, |x, y, out| {
            let mut sum = [0.0f32; 3];
            for k in 0..9 {
                let (px, py) = (x as f32 + ((k % 3) as f32 + 0.5) / 3.0, y as f32 + ((k / 3) as f32 + 0.5) / 3.0);
                let (hit, _) = self.cast(time, aspect, px / size[0] as f32 * 2.0 - 1.0, 1.0 - py / size[1] as f32 * 2.0);
                sum = add(sum, hit.color, 1.0 / 9.0);
            }
            out.extend(sum.map(|v| (v.clamp(0.0, 1.0) * 255.0).round() as u8));
            out.push(255);
        })
    }

    /// Frame `n`: the picture at `size`, depth and motion at `render`.
    pub fn frame(&self, n: u32, size: [u32; 2], render: [u32; 2]) -> Rendered {
        let time = n as f32 * STEP;
        let aspect = size[0] as f32 / size[1] as f32;
        // (Halton's sequence, as upscalers use it.)
        let halton = |base: u32| {
            let (mut i, mut f, mut r) = (n % 16 + 1, 1.0f32, 0.0f32);
            while i > 0 {
                f /= base as f32;
                r += f * (i % base) as f32;
                i /= base;
            }
            r - 0.5
        };
        let jitter = [halton(2), halton(3)];
        let before = self.view_projection(time - STEP, aspect);
        let [w, h] = render.map(|v| v as f32);
        let texels = rows(render, |x, y, out: &mut Vec<[f32; 3]>| {
            let (px, py) = (x as f32 + 0.5 - jitter[0], y as f32 + 0.5 - jitter[1]);
            let (hit, dir) = self.cast(time, aspect, px / w * 2.0 - 1.0, 1.0 - py / h * 2.0);
            // Where it was: a place that may move, or for the sky a direction.
            let (at, one) = if hit.z.is_finite() { (add(hit.at, hit.velocity, -STEP), 1.0) } else { (dir, 0.0) };
            let to = |c: usize| (0..3).map(|r| at[r] * before[r][c]).sum::<f32>() + one * before[3][c];
            let (was_x, was_y) = ((to(0) / to(3) * 0.5 + 0.5) * w, (0.5 - to(1) / to(3) * 0.5) * h);
            let depth = if hit.z.is_finite() { NEAR * (FAR - hit.z) / (hit.z * (FAR - NEAR)) } else { 0.0 };
            out.push([depth, was_x - px, was_y - py]);
        });
        Rendered {
            color: self.picture(time, size),
            depth: texels.iter().flat_map(|t| t[0].to_le_bytes()).collect(),
            motion: texels.iter().flat_map(|t| [t[1], t[2]]).flat_map(f32::to_le_bytes).collect(),
            jitter,
        }
    }
}

/// Each pixel's part, made on half of the processor's threads.
fn rows<T: Send>([w, h]: [u32; 2], pixel: impl Fn(u32, u32, &mut Vec<T>) + Sync) -> Vec<T> {
    let threads = std::thread::available_parallelism().map_or(4, |n| (n.get() as u32 / 2).max(1));
    let band = h.div_ceil(threads);
    std::thread::scope(|scope| {
        let pixel = &pixel;
        let bands: Vec<_> = (0..threads)
            .map(|k| {
                scope.spawn(move || {
                    let mut out = Vec::new();
                    for y in (k * band).min(h)..((k + 1) * band).min(h) {
                        (0..w).for_each(|x| pixel(x, y, &mut out));
                    }
                    out
                })
            })
            .collect();
        bands.into_iter().flat_map(|b| b.join().unwrap()).collect()
    })
}

/// The mean difference of two pictures, 0 to 255, without the alpha.
pub fn difference(a: &[u8], b: &[u8]) -> f64 {
    let sum: u64 = a.iter().zip(b).enumerate().filter(|(i, _)| i % 4 != 3).map(|(_, (a, b))| u64::from(a.abs_diff(*b))).sum();
    sum as f64 / (a.len() / 4 * 3) as f64
}

/// Two pictures over one another, what every frame generator has to be better than.
pub fn blend(a: &[u8], b: &[u8], t: f32) -> Vec<u8> {
    a.iter().zip(b).map(|(&a, &b)| (f32::from(a) * (1.0 - t) + f32::from(b) * t).round() as u8).collect()
}
