// SPDX-License-Identifier: GPL-3.0-or-later
// From LumeGX-RDNA1 1.0.17, crates/larp-gpu/src/fgrate.rs (Copyright (C) 2026 the LumeGX contributors), changed for this
// project. NOTICE has the authors and the additional terms.
//! At which moments between two of the game's frames a picture is needed: a multiplier from 1.1x to 4x, or as many
//! pictures a second as asked for. Plain arithmetic, no graphics card.
//!
//! Adding a picture to some frames only would show the motion in uneven steps. So the pictures lie at even steps of
//! their own over the game's frames, and each is made for its own moment. The game's own picture is shown where one
//! falls on it.

use std::time::Duration;

/// The most pictures shown to one of the game's frames.
const MOST: usize = 4;

/// Nearer than this to the game's own picture, that one is shown.
const OWN: f64 = 0.98;

/// A target this little over the game's rate adds no pictures.
const NEARLY: f64 = 1.03;

/// How many pictures are to be shown.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Rate {
    /// So many tenths of a picture to each of the game's frames, its own among them: 20 is 2x, 25 is 2.5x. 10 to 40.
    Tenths(u32),
    /// So many pictures a second. A game that is faster is shown as it is; a slow one gets no more than [`Rate::most`].
    PerSecond(u32),
}

impl Rate {
    /// The most pictures shown to one frame. A target is held down to about 15 of the game's frames a second; below,
    /// there is too little to make pictures from.
    pub fn most(self) -> u32 {
        match self {
            Rate::Tenths(n) => n.div_ceil(10),
            Rate::PerSecond(n) => n.div_ceil(15),
        }
        .clamp(2, MOST as u32)
    }
}

/// The moments of the pictures shown for one frame, in parts of the way from the game's picture before (0) to this one
/// (1), rising.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct Moments {
    at: [f32; MOST],
    n: usize,
    /// The last is the game's own picture.
    own: bool,
}

impl Moments {
    /// All of them, the game's own picture (1) among them if it is shown.
    pub fn all(&self) -> &[f32] {
        &self.at[..self.n]
    }

    /// Those to generate.
    pub fn generated(&self) -> &[f32] {
        &self.at[..self.n - usize::from(self.own)]
    }

    /// Whether the game's own picture is shown, after the generated ones.
    pub fn shows_real_frame(&self) -> bool {
        self.own
    }
}

/// How far the next picture is moved, in steps between pictures. Where two pictures (or three to two frames) go with each
/// of the game's, as at 20 frames and a target of 40, all of the game's own can be among them; a late frame puts them out
/// of step for good. They go back a little with each frame, too little to be seen.
fn back_in_step(owed: f64, times: f64) -> f64 {
    let Some(parts) = [1.0, 2.0].into_iter().find(|parts| times > NEARLY && (times * parts - (times * parts).round()).abs() < 0.005 * times * parts) else { return 0.0 };
    ((owed * parts).round() / parts - owed).clamp(-0.03, 0.03)
}

/// Says for one frame after another which pictures to show.
#[derive(Debug)]
pub struct Pacer {
    /// The steps between pictures from the game's last picture to the next one shown.
    owed: f64,
    /// The time between the game's frames, ms: a mean that keeps the sum of them, so
    /// that a target is met over time.
    frame: Option<f64>,
}

impl Default for Pacer {
    fn default() -> Self {
        Self::new()
    }
}

impl Pacer {
    pub fn new() -> Pacer {
        Pacer { owed: 1.0, frame: None }
    }

    /// To be called when the game's picture is shown alone (a cut, a pause): the next pictures follow it.
    pub fn restart(&mut self) {
        self.owed = 1.0;
    }

    /// The pictures of a frame that came `step` after the one before. (`step` counts for [`Rate::PerSecond`] only.)
    pub fn next(&mut self, rate: Rate, step: Duration) -> Moments {
        let step = step.as_secs_f64() * 1e3;
        let frame = self.frame.map_or(step, |was| was + (step - was) / 4.0);
        self.frame = Some(frame);
        let mut times = match rate {
            Rate::Tenths(n) => f64::from(n) / 10.0,
            Rate::PerSecond(n) => f64::from(n) * frame / 1e3,
        }
        .min(f64::from(rate.most()));
        if times < NEARLY {
            // One to each, and in a few frames the game's own: no picture is made for nothing.
            times = 1.0;
            self.owed = (self.owed + 0.05).min(1.0);
        }
        let mut moments = Moments::default();
        // (Also one due just after the game's own is that one: made in the next frame it would be the same picture again.)
        let early = times * (1.0 - OWN);
        // (Not so far back that the next is the picture before it over again.)
        self.owed = (self.owed + back_in_step(self.owed, times)).max(self.owed.min(early));
        while self.owed <= times + early + 1e-6 && moments.n < rate.most() as usize {
            let t = (self.owed / times).clamp(0.0, 1.0);
            moments.own = t >= OWN;
            moments.at[moments.n] = if moments.own { 1.0 } else { t as f32 };
            moments.n += 1;
            self.owed += 1.0;
        }
        self.owed = (self.owed - times).clamp(0.0, 1.0 + early);
        moments
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ms(ms: f64) -> Duration {
        Duration::from_secs_f64(ms / 1e3)
    }

    #[test]
    fn the_most_pictures_to_a_frame() {
        let rates = [Rate::Tenths(11), Rate::Tenths(25), Rate::Tenths(39), Rate::PerSecond(30), Rate::PerSecond(40), Rate::PerSecond(60)];
        assert_eq!(rates.map(Rate::most), [2, 3, 4, 2, 3, 4]);
    }

    /// A whole multiplier gives each frame its even parts and its own picture, always.
    #[test]
    fn a_whole_multiplier_gives_even_parts_and_the_games_own_picture() {
        for each in 2..=4u32 {
            let mut pacer = Pacer::new();
            for _ in 0..1000 {
                let m = pacer.next(Rate::Tenths(each * 10), ms(40.0));
                let want: Vec<f32> = (1..each).map(|k| k as f32 / each as f32).collect();
                assert!(m.shows_real_frame() && m.generated().len() == want.len(), "{each}x: {m:?}");
                assert!(m.generated().iter().zip(&want).all(|(a, b)| (a - b).abs() < 1e-6), "{each}x: {m:?}");
            }
        }
    }

    /// Every multiplier shows that many pictures, each the same step on from the one before.
    #[test]
    fn a_multiplier_moves_in_even_steps() {
        for tenths in (11..40).filter(|n| n % 10 != 0) {
            let rate = Rate::Tenths(tenths);
            let mut pacer = Pacer::new();
            let mut all = Vec::new();
            for n in 0..1000 {
                let p = pacer.next(rate, ms(40.0));
                assert!((1..=rate.most() as usize).contains(&p.all().len()), "{rate:?}: {p:?}");
                all.extend(p.all().iter().map(|&t| f64::from(n) + f64::from(t)));
            }
            assert!((all.len() as f64 / 1000.0 - f64::from(tenths) / 10.0).abs() < 0.005, "{rate:?}: {}", all.len());
            let even = 10.0 / f64::from(tenths);
            // (Next to the game's own picture that one is shown.)
            assert!(all.windows(2).all(|w| (w[1] - w[0] - even).abs() < 1.0 - OWN + 1e-3), "{rate:?}");
        }
    }

    /// A cap that goes evenly into the target: late frames do not keep the game's own pictures out for long, and the
    /// pictures stay even.
    #[test]
    fn the_games_own_pictures_come_back_after_a_late_frame() {
        // (Of the game's frames at the cap, how many are shown.)
        for (cap, target, part) in [(20, 40, 1.0), (15, 30, 1.0), (30, 60, 1.0), (20, 60, 1.0), (20, 30, 0.5)] {
            let mut pacer = Pacer::new();
            let even = 1000.0 / f64::from(cap);
            let (mut time, mut own, mut all) = (0.0, 0, Vec::new());
            for n in 0..4000 {
                let step = if n % 100 == 50 { even + 7.0 } else { even };
                let moments = pacer.next(Rate::PerSecond(target), Duration::from_secs_f64(step / 1e3));
                own += u32::from(moments.own);
                all.extend(moments.at[..moments.n].iter().map(|t| time + f64::from(*t) * step));
                time += step;
            }
            let share = f64::from(own) / 4000.0;
            assert!(share > 0.6 * part, "{cap} to {target}: {share}");
            let want = 1000.0 / f64::from(target);
            let off = all.windows(2).filter(|w| (w[1] - w[0] - want).abs() > 0.06 * want).count();
            assert!((off as f64) < 0.06 * all.len() as f64, "{cap} to {target}: {off} of {} uneven", all.len());
        }
    }

    /// 22 to 28 of the game's frames a second, 30 shown.
    #[test]
    fn a_target_is_met_however_the_games_rate_moves() {
        for (low, high) in [(22.0, 28.0), (18.0, 29.0), (25.0, 25.0)] {
            let mut pacer = Pacer::new();
            let (mut time, mut shown) = (0.0, 0);
            for n in 0..2000 {
                let rate = low + (high - low) * (0.5 + 0.5 * (f64::from(n) / 23.0).sin());
                // Uneven frames too.
                let frame = 1e3 / rate * if n % 3 == 0 { 1.15 } else { 0.925 };
                let p = pacer.next(Rate::PerSecond(30), ms(frame));
                assert!(p.all().len() <= Rate::PerSecond(30).most() as usize);
                // None is made that is the game's picture before it over again.
                assert!(p.generated().iter().all(|&t| t > 0.015), "{low} to {high}: {p:?}");
                shown += p.all().len() as u32;
                time += frame / 1e3;
            }
            assert!((f64::from(shown) / time - 30.0).abs() < 0.2, "{low} to {high}: {}", f64::from(shown) / time);
        }
    }

    /// A game at the target or over it gets no generated pictures.
    #[test]
    fn a_game_fast_enough_is_shown_as_it_is() {
        for rate in [30.0, 30.4, 45.0] {
            let mut pacer = Pacer::new();
            pacer.owed = 0.3;
            let last = (0..40).map(|_| pacer.next(Rate::PerSecond(30), ms(1e3 / rate))).last().unwrap();
            assert!(last.all().len() == 1 && last.generated().is_empty(), "{rate}: {last:?}");
        }
    }

    /// A steady cap under a target: the pictures a second that are the game's own, and
    /// the longest and shortest step between two pictures, ms. `late`: one frame in 100 comes 7 ms late.
    fn capped(cap: u32, target: u32, late: bool) -> (f64, f64, f64, f64) {
        let mut pacer = Pacer::new();
        let (mut time, mut own, mut all) = (0.0, 0, Vec::new());
        let frames = cap * 200;
        for n in 0..frames {
            let frame = f64::from((1_000_000 + cap / 2) / cap) / 1e3 + if late && n % 100 == 50 { 7.0 } else { 0.0 };
            let p = pacer.next(Rate::PerSecond(target), ms(frame));
            all.extend(p.all().iter().map(|&t| time + f64::from(t) * frame));
            own += u32::from(p.own);
            time += frame;
        }
        let gaps: Vec<f64> = all.windows(2).skip(20).map(|w| w[1] - w[0]).collect();
        let (short, long) = gaps.iter().fold((f64::MAX, 0.0f64), |(a, b), &g| (a.min(g), b.max(g)));
        (all.len() as f64 / time * 1e3, f64::from(own) / time * 1e3, short, long)
    }

    /// The target is met in even steps; how many are the game's own goes by the two rates. What a late frame
    /// does to that is for the steps to say; from 15 to 30 it does nothing.
    #[test]
    fn what_a_steady_cap_gives_with_a_target() {
        for target in [30, 40, 60] {
            for cap in 15..=60 {
                let ((shown, own, short, long), late) = (capped(cap, target, false), capped(cap, target, true));
                // (A cap just under the target is shown as it is.)
                let want = if f64::from(target) < f64::from(cap) * NEARLY { cap } else { target };
                assert!((shown - f64::from(want)).abs() < 0.1, "{cap} to {target}: {shown}");
                assert!(long - short < 3.0 * (1.0 - OWN) * 1e3 / f64::from(cap), "{cap} to {target}: {short} to {long}");
                match (cap, target) {
                    (25, 30) => assert!((own - 5.0).abs() < 0.1, "{own}"),
                    (20, 30) => assert!((own - 10.0).abs() < 0.1, "{own}"),
                    (15, 30) => assert!((own - 15.0).abs() < 0.1 && (late.1 - 15.0).abs() < 0.1, "{own}"),
                    (20, 40) => assert!((own - 20.0).abs() < 0.1, "{own}"),
                    _ => {}
                }
                println!("cap {cap} to {target}: {shown:.1} shown, {own:.1} own, steps {short:.1} to {long:.1} ms; with late frames {:.1} own of {:.1}", late.1, late.0);
            }
        }
    }
}
