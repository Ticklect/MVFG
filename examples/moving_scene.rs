// SPDX-License-Identifier: GPL-3.0-or-later
//! Generates a picture between two frames of a small synthetic scene, writes PNGs into `out` and says how far it is from
//! the scene's true picture of that moment.
//!
//! `cargo run --release --example moving_scene -- [--software] [WIDTHxHEIGHT]`

#[path = "../tests/common/mod.rs"]
mod common;

use common::gpu::Gpu;
use common::scene::{FAR, NEAR, STEP, Scene, blend, difference};
use mvfg::{Camera, Config, Frame, FrameGenerator, Output};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

fn save(name: &str, size: [u32; 2], rgba: &[u8]) -> Result<(), Box<dyn std::error::Error>> {
    let file = std::io::BufWriter::new(std::fs::File::create(format!("out/{name}.png"))?);
    let mut png = png::Encoder::new(file, size[0], size[1]);
    png.set_color(png::ColorType::Rgba);
    png.set_depth(png::BitDepth::Eight);
    png.write_header()?.write_image_data(rgba)?;
    Ok(())
}

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let software = std::env::args().any(|a| a == "--software");
    let asked = std::env::args().find_map(|a| a.split_once('x').and_then(|(w, h)| Some([w.parse().ok()?, h.parse().ok()?])));
    let size: [u32; 2] = asked.unwrap_or([1280, 720]);
    // (As with an upscaler: depth and motion are smaller than the picture.)
    let render = size.map(|s| (s * 2 / 3).max(1));
    let gpu = Gpu::new(software);
    println!("{}: pictures of {}x{}, depth and motion vectors of {}x{}", gpu.name, size[0], size[1], render[0], render[1]);

    let started = std::time::Instant::now();
    let format = DXGI_FORMAT_R8G8B8A8_UNORM;
    let mut generator = FrameGenerator::new(&gpu.device, Config { size, format, max_render_size: render })?;
    println!("made in {:.1} s", started.elapsed().as_secs_f64());

    let scene = Scene::DRIVE;
    let aspect = size[0] as f32 / size[1] as f32;
    let output = gpu.output(size, format);
    const FRAMES: u32 = 8;
    let (mut before, mut last, mut times) = (Vec::new(), Vec::new(), Vec::new());
    println!("frame  generated  two frames blended   (mean difference from the true picture, of 255)");
    for n in 0..FRAMES {
        let f = scene.frame(n, size, render);
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let color = gpu.upload(size, format, &f.color, read);
        let depth = gpu.upload(render, DXGI_FORMAT_R32_FLOAT, &f.depth, read);
        let motion = gpu.upload(render, DXGI_FORMAT_R32G32_FLOAT, &f.motion, read);
        let time = n as f32 * STEP;
        let frame = Frame {
            color: &color,
            color_with_ui: None,
            depth: &depth,
            motion: &motion,
            render_size: render,
            motion_size: render,
            motion_scale: [1.0, 1.0],
            jitter: f.jitter,
            near: NEAR,
            far: FAR,
            depth_inverted: true,
            camera: Camera::from_view_projection(&scene.view_projection(time, aspect), &scene.view_projection(time - STEP, aspect)),
            color_is_without_ui: true,
            letterbox_rows: 0,
            reset: n == 0,
        };
        let mut result = Ok(());
        // SAFETY: the textures are this device's, in the states asked for, and `run` waits for the card.
        let ms = gpu.run(|list| result = unsafe { generator.record(list, &frame, &[Output { texture: &output, time: 0.5 }]) });
        result?;
        if n > 0 {
            times.push(ms);
            let truth = scene.picture(time - 0.5 * STEP, size);
            let generated = gpu.download(&output);
            println!("{n:5}  {:9.2}  {:18.2}", difference(&generated, &truth), difference(&blend(&before, &f.color, 0.5), &truth));
            last = vec![("1_real_frame_before", before), ("2_generated", generated), ("3_real_frame", f.color.clone()), ("4_true_picture", truth)];
        }
        before = f.color;
    }
    times.sort_by(f64::total_cmp);
    println!("the card took {:.2} ms for one generated picture (the median of {})", times[times.len() / 2], times.len());

    std::fs::create_dir_all("out")?;
    let off: Vec<u8> = (last[1].1.iter().zip(&last[3].1).enumerate())
        .map(|(i, (a, b))| if i % 4 == 3 { 255 } else { a.abs_diff(*b).saturating_mul(4) })
        .collect();
    last.push(("5_difference_4_times", off));
    for (name, picture) in &last {
        save(name, size, picture)?;
    }
    println!("the pictures of the last frame are in the folder `out`");
    Ok(())
}
