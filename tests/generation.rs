// SPDX-License-Identifier: GPL-3.0-or-later
//! Pictures of the synthetic scene, on the graphics card; with MVFG_TEST_ON=software on Windows' software adapter.

mod common;

use common::gpu::Gpu;
use common::scene::{FAR, NEAR, Rendered, STEP, Scene, blend, difference};
use mvfg::{Camera, Config, Frame, FrameGenerator, MAX_IN_FLIGHT, Output};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SIZE: [u32; 2] = [480, 270];
const RENDER: [u32; 2] = [320, 180];
const RGBA8: DXGI_FORMAT = DXGI_FORMAT_R8G8B8A8_UNORM;

struct Stage {
    gpu: Gpu,
    generator: FrameGenerator,
    format: DXGI_FORMAT,
    outputs: Vec<ID3D12Resource>,
    /// The size of the depth and motion vectors given.
    render: [u32; 2],
}

/// What a test changes about a frame.
#[derive(Default)]
struct Extras<'a> {
    with_ui: Option<&'a [u8]>,
    letterbox_rows: u32,
    no_camera: bool,
    reset: bool,
}

impl Stage {
    fn new(format: DXGI_FORMAT) -> Stage {
        let gpu = Gpu::new(std::env::var("MVFG_TEST_ON").as_deref() == Ok("software"));
        let generator = FrameGenerator::new(&gpu.device, Config { size: SIZE, format, max_render_size: RENDER }).expect("a generator");
        let outputs = (0..3).map(|_| gpu.output(SIZE, format)).collect();
        Stage { gpu, generator, format, outputs, render: RENDER }
    }

    /// Gives frame `n` with this picture and takes the pictures for the moments `times`.
    fn frame(&mut self, scene: &Scene, n: u32, f: &Rendered, color: &[u8], times: &[f32], extras: &Extras) -> Vec<Vec<u8>> {
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let picture = |data: &[u8]| self.gpu.upload(SIZE, self.format, data, read);
        let (color, with_ui) = (picture(color), extras.with_ui.map(picture));
        let depth = self.gpu.upload(self.render, DXGI_FORMAT_R32_FLOAT, &f.depth, read);
        let motion = self.gpu.upload(self.render, DXGI_FORMAT_R32G32_FLOAT, &f.motion, read);
        let aspect = SIZE[0] as f32 / SIZE[1] as f32;
        let at = |n: f32| scene.view_projection(n * STEP, aspect);
        let frame = Frame {
            color: &color,
            color_with_ui: with_ui.as_ref(),
            depth: &depth,
            motion: &motion,
            render_size: self.render,
            motion_size: self.render,
            motion_scale: [1.0, 1.0],
            jitter: f.jitter,
            near: NEAR,
            far: FAR,
            depth_inverted: true,
            camera: Camera::from_view_projection(&at(n as f32), &at(n as f32 - 1.0)).filter(|_| !extras.no_camera),
            color_is_without_ui: false,
            letterbox_rows: extras.letterbox_rows,
            reset: extras.reset,
        };
        let outputs: Vec<Output> = self.outputs.iter().zip(times).map(|(texture, &time)| Output { texture, time }).collect();
        let mut result = Ok(());
        // SAFETY: this device's textures, in the states asked for; `run` waits for the card.
        self.gpu.run(|list| result = unsafe { self.generator.record(list, &frame, &outputs) });
        result.expect("a generated frame");
        assert_eq!(self.gpu.complaints(), Vec::<String>::new());
        outputs.iter().map(|o| self.gpu.download(o.texture)).collect()
    }
}

#[test]
fn the_pictures_between_are_near_the_true_ones() {
    let (scene, mut stage) = (Scene::DRIVE, Stage::new(RGBA8));
    let times = [0.25, 0.5, 0.75];
    let mut before = Vec::new();
    for n in 0..4 {
        let f = scene.frame(n, SIZE, RENDER);
        let made = stage.frame(&scene, n, &f, &f.color, &times, &Extras::default());
        for (t, made) in times.iter().zip(&made) {
            if n == 0 {
                assert_eq!(*made, f.color, "with no frame before it is the frame itself");
                continue;
            }
            let truth = scene.picture((n as f32 - 1.0 + t) * STEP, SIZE);
            let (off, blended) = (difference(made, &truth), difference(&blend(&before, &f.color, *t), &truth));
            println!("frame {n}, moment {t}: {off:.3}, two frames blended {blended:.3}");
            assert!(off < 1.0 && off < 0.3 * blended, "frame {n}, moment {t}: {off:.3}, two frames blended {blended:.3}");
        }
        before = f.color;
    }
}

#[test]
fn where_nothing_moves_nothing_changes() {
    let (scene, mut stage) = (Scene { speed: 0.0, turn: 0.0, ball: 0.0 }, Stage::new(RGBA8));
    for n in 0..3 {
        let f = scene.frame(n, SIZE, RENDER);
        let made = stage.frame(&scene, n, &f, &f.color, &[0.5], &Extras::default());
        let most = made[0].iter().zip(&f.color).map(|(a, b)| a.abs_diff(*b)).max();
        assert!(most <= Some(1), "frame {n}: off by {most:?}");
    }
}

#[test]
fn a_cut_shows_the_new_frame_and_the_next_one_moves_again() {
    let (scene, mut stage) = (Scene::DRIVE, Stage::new(RGBA8));
    for n in [0, 1, 30, 31] {
        let f = scene.frame(n, SIZE, RENDER);
        let made = stage.frame(&scene, n, &f, &f.color, &[0.5], &Extras { reset: n == 30, ..Default::default() });
        if n == 30 {
            assert_eq!(made[0], f.color);
        } else if n > 0 {
            let off = difference(&made[0], &scene.picture((n as f32 - 0.5) * STEP, SIZE));
            assert!(off < 1.0, "frame {n}: {off:.3}");
        }
    }
}

#[test]
fn it_works_without_the_camera_but_worse() {
    let scene = Scene::DRIVE;
    let off = [false, true].map(|no_camera| {
        let mut stage = Stage::new(RGBA8);
        let made = [0, 1, 2].map(|n| {
            let f = scene.frame(n, SIZE, RENDER);
            stage.frame(&scene, n, &f, &f.color, &[0.5], &Extras { no_camera, ..Default::default() }).remove(0)
        });
        difference(&made[2], &scene.picture(1.5 * STEP, SIZE))
    });
    println!("with the camera {:.3}, without {:.3}", off[0], off[1]);
    assert!(off[0] < off[1] && off[1] < 2.0, "with the camera {:.3}, without {:.3}", off[0], off[1]);
}

#[test]
fn the_interface_stays_where_it_is() {
    let (scene, mut stage) = (Scene::DRIVE, Stage::new(RGBA8));
    let panel = |x: usize, y: usize| (30..130).contains(&x) && (190..240).contains(&y);
    for n in 0..3 {
        let f = scene.frame(n, SIZE, RENDER);
        let mut shown = f.color.clone();
        for (i, p) in shown.chunks_exact_mut(4).enumerate().filter(|(i, _)| panel(i % SIZE[0] as usize, i / SIZE[0] as usize)) {
            p[..3].copy_from_slice(if i / 3 % 2 == 0 { &[255, 0, 255] } else { &[0, 255, 0] });
        }
        let made = stage.frame(&scene, n, &f, &f.color, &[0.5], &Extras { with_ui: Some(&shown), ..Default::default() });
        for (i, (got, want)) in made[0].chunks_exact(4).zip(shown.chunks_exact(4)).enumerate() {
            let (x, y) = (i % SIZE[0] as usize, i / SIZE[0] as usize);
            if panel(x, y) {
                assert_eq!(got, want, "frame {n}, at {x}, {y}");
            }
        }
        if n > 0 {
            let mut truth = scene.picture((n as f32 - 0.5) * STEP, SIZE);
            for (i, p) in truth.chunks_exact_mut(4).enumerate().filter(|(i, _)| panel(i % SIZE[0] as usize, i / SIZE[0] as usize)) {
                p.copy_from_slice(&shown[i * 4..i * 4 + 4]);
            }
            let off = difference(&made[0], &truth);
            assert!(off < 1.0, "frame {n}: {off:.3}, the interface was moved with the scene");
        }
    }
}

#[test]
fn black_bars_stay_and_do_not_get_into_the_picture() {
    const ROWS: usize = 30;
    let row = SIZE[0] as usize * 4;
    let bars = |mut p: Vec<u8>| {
        let end = p.len() - ROWS * row;
        for range in [0..ROWS * row, end..p.len()] {
            p[range].chunks_exact_mut(4).for_each(|p| p[..3].fill(0));
        }
        p
    };
    let (scene, mut stage) = (Scene::DRIVE, Stage::new(RGBA8));
    for n in 0..3 {
        let f = scene.frame(n, SIZE, RENDER);
        let color = bars(f.color.clone());
        let made = stage.frame(&scene, n, &f, &color, &[0.5], &Extras { letterbox_rows: ROWS as u32, ..Default::default() });
        assert_eq!(made[0][..ROWS * row], color[..ROWS * row], "frame {n}");
        assert_eq!(made[0][color.len() - ROWS * row..], color[color.len() - ROWS * row..], "frame {n}");
        if n > 0 {
            let off = difference(&made[0], &bars(scene.picture((n as f32 - 0.5) * STEP, SIZE)));
            assert!(off < 1.0, "frame {n}: {off:.3}");
        }
    }
}

/// Each format gives the same picture, but for its own steps.
#[test]
fn the_formats_agree() {
    let half = |v: f32| -> u16 {
        // (0 or 2^-14 to 1: normal halves.)
        if v < 6.2e-5 { 0 } else { (((v.to_bits() >> 23) - 112) << 10 | (v.to_bits() >> 13 & 0x3FF)) as u16 }
    };
    let whole = |h: u16| if h == 0 { 0.0 } else { f32::from_bits((u32::from(h >> 10) + 112) << 23 | u32::from(h & 0x3FF) << 13) };
    let scene = Scene::DRIVE;
    let run = |format: DXGI_FORMAT, to: &dyn Fn(&[u8]) -> Vec<u8>, back: &dyn Fn(&[u8]) -> [u8; 4]| {
        let mut stage = Stage::new(format);
        let made = [0, 1, 2].map(|n| {
            let f = scene.frame(n, SIZE, RENDER);
            let color: Vec<u8> = f.color.chunks_exact(4).flat_map(to).collect();
            stage.frame(&scene, n, &f, &color, &[0.5], &Extras::default()).remove(0)
        });
        let texel = made[2].len() / (SIZE[0] * SIZE[1]) as usize;
        made[2].chunks_exact(texel).flat_map(back).collect::<Vec<u8>>()
    };
    let four = |p: &[u8]| [p[0], p[1], p[2], p[3]];
    let plain = run(RGBA8, &|p| p.to_vec(), &four);
    let bgra = run(DXGI_FORMAT_B8G8R8A8_UNORM, &|p| vec![p[2], p[1], p[0], p[3]], &|p| [p[2], p[1], p[0], p[3]]);
    let ten = run(
        DXGI_FORMAT_R10G10B10A2_UNORM,
        &|p| {
            let v = |i: usize| (u32::from(p[i]) * 1023 + 127) / 255;
            (v(0) | v(1) << 10 | v(2) << 20 | 3 << 30).to_le_bytes().to_vec()
        },
        &|p| {
            let v = u32::from_le_bytes(four(p));
            [0, 10, 20].map(|s| (((v >> s & 1023) * 255 + 511) / 1023) as u8).into_iter().chain([255]).collect::<Vec<_>>().try_into().unwrap()
        },
    );
    // Linear light, white at 1.
    let hdr = run(
        DXGI_FORMAT_R16G16B16A16_FLOAT,
        &|p| [p[0], p[1], p[2], 255].iter().flat_map(|&v| half((f32::from(v) / 255.0).powf(2.2)).to_le_bytes()).collect(),
        &|p| {
            let v = |i: usize| (whole(u16::from_le_bytes([p[i], p[i + 1]])).clamp(0.0, 1.0).powf(1.0 / 2.2) * 255.0).round() as u8;
            [v(0), v(2), v(4), 255]
        },
    );
    let truth = scene.picture(1.5 * STEP, SIZE);
    let off = [&plain, &bgra, &ten, &hdr].map(|p| difference(p, &truth));
    println!("RGBA8 {:.3}, BGRA8 {:.3}, 10 bits {:.3}, linear HDR {:.3}", off[0], off[1], off[2], off[3]);
    assert!(difference(&plain, &bgra) < 0.02 && difference(&plain, &ten) < 0.5, "{off:?}");
    assert!(off.iter().all(|&o| o < 1.2), "{off:?}");
}

/// More calls than there are descriptor tables for.
#[test]
fn it_goes_on_past_its_ring() {
    let (scene, mut stage) = (Scene { speed: 0.0, turn: 0.0, ball: 0.0 }, Stage::new(RGBA8));
    let f = scene.frame(0, SIZE, RENDER);
    for n in 0..MAX_IN_FLIGHT as u32 * 4 / 3 + 5 {
        let made = stage.frame(&scene, n, &f, &f.color, &[0.25, 0.5, 0.75], &Extras::default());
        assert!(made.iter().all(|m| m.iter().zip(&f.color).all(|(a, b)| a.abs_diff(*b) <= 1)), "frame {n}");
    }
}

/// Another render size, as with a dynamic one: the first picture after it is the frame itself, then it goes on.
#[test]
fn it_goes_on_when_the_render_size_changes() {
    let (scene, mut stage) = (Scene::DRIVE, Stage::new(RGBA8));
    for (n, render) in [RENDER, RENDER, [240, 135], [240, 135], RENDER, RENDER].into_iter().enumerate() {
        let n = n as u32;
        stage.render = render;
        let f = scene.frame(n, SIZE, render);
        let made = stage.frame(&scene, n, &f, &f.color, &[0.5], &Extras::default()).remove(0);
        if n.is_multiple_of(2) {
            assert_eq!(made, f.color, "frame {n}");
        } else {
            let off = difference(&made, &scene.picture((n as f32 - 0.5) * STEP, SIZE));
            assert!(off < 1.0, "frame {n}: {off:.3}");
        }
    }
}

#[test]
fn what_does_not_fit_is_refused_in_words() {
    let mut stage = Stage::new(RGBA8);
    let (gpu, generator) = (&stage.gpu, &mut stage.generator);
    let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
    let [color, wrong] = [SIZE, RENDER].map(|size| gpu.texture(size, RGBA8, read));
    let depth = gpu.texture(RENDER, DXGI_FORMAT_R32_FLOAT, read);
    let motion = gpu.texture(RENDER, DXGI_FORMAT_R32G32_FLOAT, read);
    let good = Frame {
        color: &color,
        color_with_ui: None,
        depth: &depth,
        motion: &motion,
        render_size: RENDER,
        motion_size: RENDER,
        motion_scale: [1.0, 1.0],
        jitter: [0.0, 0.0],
        near: NEAR,
        far: f32::INFINITY,
        depth_inverted: true,
        camera: None,
        color_is_without_ui: false,
        letterbox_rows: 0,
        reset: false,
    };
    let out = &stage.outputs[0];
    let half = Output { texture: out, time: 0.5 };
    let mut ask = |f: Frame, o: &[Output]| {
        let mut result = Ok(());
        // SAFETY: as above.
        gpu.run(|list| result = unsafe { generator.record(list, &f, o) });
        result.err().map(|e| e.to_string())
    };
    assert_eq!(ask(good, &[half]), None);
    assert_eq!(ask(good, &[]), None);
    let bad = [
        ask(Frame { color: &wrong, ..good }, &[half]),
        ask(Frame { render_size: SIZE, ..good }, &[half]),
        ask(Frame { motion_size: SIZE, ..good }, &[half]),
        ask(good, &[Output { time: 1.5, ..half }]),
        ask(good, &[Output { time: f32::NAN, ..half }]),
        ask(good, &[Output { texture: &wrong, ..half }]),
        ask(good, &[half; 5]),
    ];
    for (i, said) in bad.iter().enumerate() {
        println!("{said:?}");
        assert!(said.is_some(), "number {i} went through");
    }
    let sizes = Config { size: [0, 270], format: RGBA8, max_render_size: RENDER };
    assert!(FrameGenerator::new(&gpu.device, sizes).is_err());
    let format = Config { size: SIZE, format: DXGI_FORMAT_R8G8B8A8_UNORM_SRGB, max_render_size: RENDER };
    assert!(FrameGenerator::new(&gpu.device, format).is_err());
}
