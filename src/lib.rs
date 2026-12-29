// SPDX-License-Identifier: GPL-3.0-or-later
//! MVFG: frame generation from a game's own motion vectors and depth, for Direct3D 12.
//!
//! [`FrameGenerator::record`] is called once for each frame the game renders. It writes into the command list given to
//! it the work that makes pictures for any moments between the frame before and this one. [`Pacer`] says which moments,
//! for a multiplier or a number of pictures a second; it is plain arithmetic and can be left out.
//!
//! Presenting the pictures, each at its time, is up to the caller.
//!
//! From LumeGX-RDNA1 1.0.17. README.md and NOTICE say who wrote what.

mod camera;
mod generator;
mod rate;

pub use camera::Camera;
pub use generator::{Config, Error, Frame, FrameGenerator, MAX_IN_FLIGHT, MAX_OUTPUTS, Output};
pub use rate::{Moments, Pacer, Rate};

/// (The README's code is compiled with the tests.)
#[cfg(doctest)]
#[doc = include_str!("../README.md")]
struct Readme;
