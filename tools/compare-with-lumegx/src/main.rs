// SPDX-License-Identifier: GPL-3.0-or-later
//! Gives LumeGX's own MVFG (its mvfg.rs and mvfg.hlsl, unchanged) and this library the same frames, and compares the
//! pictures byte for byte, on the graphics card or, with `--software`, on Windows' software adapter. Any other argument
//! picks the cases with it in their name.

#[path = "../../../tests/common/mod.rs"]
mod common;

/// LumeGX's file, and what it takes from the rest of LumeGX.
#[allow(dead_code, unused_imports, unused_variables)]
mod lumegx {
    use crate::{larp_core, tracing};
    include!(concat!(env!("OUT_DIR"), "/mvfg.rs"));
}

#[macro_use]
mod tracing {
    macro_rules! info {
        ($($t:tt)*) => { () };
    }
    macro_rules! warn_ {
        ($($t:tt)*) => {
            eprintln!("LumeGX's MVFG warned")
        };
    }
    pub(crate) use {info, warn_ as warn};
}
mod larp_core {
    pub mod caught {
        pub fn run<T>(make: impl FnOnce() -> T) -> Result<T, String> {
            Ok(make())
        }
    }
}
mod fgrate {
    pub const MOST: usize = 4;
}
mod fgscope {
    /// As in LumeGX with the build of the game it supports: the passes for a scope are not used.
    pub fn told() -> bool {
        true
    }
}
mod dlssfg {
    pub fn named_mvfg() -> bool {
        false
    }
}
mod perf_flags {
    /// All as they are by default: on.
    pub fn env_bool(_: &std::sync::OnceLock<bool>, _: &str, _: &str) -> bool {
        true
    }
}
#[allow(dead_code)]
mod fgaside {
    pub struct Aside<K, T>(std::marker::PhantomData<(K, T)>);
    pub enum Asked<T> {
        Done(Option<T>),
    }
    impl<K, T> Aside<K, T> {
        pub const fn new() -> Self {
            Aside(std::marker::PhantomData)
        }
        pub fn ask(&self, _: K, make: impl FnOnce() -> Option<T>) -> Asked<T> {
            Asked::Done(make())
        }
    }
}
mod hostmem {
    pub enum Pool {
        FrameGen,
    }
    pub fn committed<A, B>(_: Pool, _: &A, _: &B) {}
}
mod host {
    use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
    use windows::Win32::Graphics::Direct3D12::*;
    use windows::core::PCSTR;

    pub use crate::common::gpu::transition;

    pub struct Host {
        pub device: ID3D12Device,
    }
    // SAFETY: D3D12 objects are free-threaded.
    unsafe impl Send for Host {}
    // SAFETY: as above.
    unsafe impl Sync for Host {}
    pub static HOST: std::sync::OnceLock<Host> = std::sync::OnceLock::new();
    pub fn host() -> Option<&'static Host> {
        HOST.get()
    }

    /// As LumeGX's.
    pub fn compile(source: &str, entry: PCSTR, target: PCSTR) -> windows::core::Result<Vec<u8>> {
        let mut code = None;
        // SAFETY: the source and names live through the call; the blob's own bytes.
        unsafe {
            D3DCompile(source.as_ptr().cast(), source.len(), None, None, None, entry, target, 0, 0, &mut code, None)?;
            let code = code.unwrap();
            Ok(std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()).to_vec())
        }
    }

    pub fn root_param_constants(register: u32, count: u32) -> D3D12_ROOT_PARAMETER {
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: register, RegisterSpace: 0, Num32BitValues: count },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        }
    }
}

use common::gpu::Gpu;
use common::scene::{FAR, NEAR, STEP, Scene};
use mvfg::{Camera, Config, Frame, FrameGenerator, Output};
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

const SIZE: [u32; 2] = [960, 540];
const RENDER: [u32; 2] = [640, 360];
const FRAMES: u32 = 6;

#[derive(Clone, Copy)]
struct Case {
    name: &'static str,
    scene: Scene,
    format: DXGI_FORMAT,
    times: &'static [f32],
    camera: bool,
    ui: bool,
    /// The interface is said to be on a plane of its own.
    apart: bool,
    bars: u32,
    inverted: bool,
    /// Noise in the picture, the depth and the vectors, so that rules that seldom count do.
    noise: bool,
    /// The motion vectors say nothing (what a game may give in a hard turn).
    lost: bool,
    cut: bool,
}

fn random(seed: &mut u32) -> u32 {
    *seed ^= *seed << 13;
    *seed ^= *seed >> 17;
    *seed ^= *seed << 5;
    *seed
}

/// How many pictures and bytes were compared, how many bytes differ, and by how much at most.
fn compare(gpu: &Gpu, case: &Case) -> (usize, usize, usize, u8) {
    let config = Config { size: SIZE, format: case.format, max_render_size: RENDER };
    let mut ours = FrameGenerator::new(&gpu.device, config).expect("this library's generator");
    let theirs = lumegx::Context::make(SIZE, case.format, RENDER).expect("LumeGX's generator");
    let outputs: Vec<Vec<ID3D12Resource>> = (0..2).map(|_| case.times.iter().map(|_| gpu.output(SIZE, case.format)).collect()).collect();
    let aspect = SIZE[0] as f32 / SIZE[1] as f32;
    let (mut pictures, mut bytes, mut wrong, mut most) = (0, 0, 0, 0u8);
    let mut seed = 0x1234_5678;
    for n in 0..FRAMES {
        let mut f = case.scene.frame(n, SIZE, RENDER);
        let floats = |b: &[u8]| b.chunks_exact(4).map(|c| f32::from_le_bytes(c.try_into().unwrap())).collect::<Vec<f32>>();
        let (mut depth, mut motion) = (floats(&f.depth), floats(&f.motion));
        if case.noise {
            for p in f.color.chunks_exact_mut(4) {
                let r = random(&mut seed);
                (0..3).for_each(|i| p[i] = p[i].saturating_add((r >> (8 * i) & 31) as u8));
            }
            for (i, d) in depth.iter_mut().enumerate() {
                // (Patches nearer or farther than they are.)
                if (i / 640 / 9 * 131 + i % 640 / 9 * 37 + n as usize * 11) % 23 == 0 {
                    *d *= [0.5, 1.5, 3.0][i / 640 / 9 % 3];
                }
            }
            for m in &mut motion {
                let r = random(&mut seed);
                *m += if r % 5 == 0 { (r >> 8 & 255) as f32 / 16.0 - 8.0 } else { 0.0 };
            }
        }
        if case.lost && n % 2 == 1 {
            motion.fill(0.0);
        }
        if !case.inverted {
            depth.iter_mut().for_each(|d| *d = 1.0 - *d);
        }
        let mut shown = f.color.clone();
        for (i, p) in shown.chunks_exact_mut(4).enumerate() {
            let (x, y) = (i as u32 % SIZE[0], i as u32 / SIZE[0]);
            if case.ui && (60..300).contains(&x) && (400..480).contains(&y) {
                (0..3).for_each(|c| p[c] = if x / 4 % 3 == 0 { 250 } else { p[c] / 2 });
            }
            if y < case.bars || y >= SIZE[1] - case.bars {
                p[..3].fill(0);
            }
        }
        // (With no picture without it the interface is in the only one.)
        let encode = |p: &[u8]| -> Vec<u8> {
            match case.format {
                DXGI_FORMAT_R16G16B16A16_FLOAT => p
                    .iter()
                    .flat_map(|&v| {
                        let v = (f32::from(v) / 255.0).powf(2.2) * 4.0; // (whiter than white too)
                        if v < 6.2e-5 { 0u16 } else { (((v.to_bits() >> 23) - 112) << 10 | (v.to_bits() >> 13 & 0x3FF)) as u16 }.to_le_bytes()
                    })
                    .collect(),
                _ => p.to_vec(), // (Any bytes are a picture of the 10 bit format too.)
            }
        };
        let read = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
        let picture = gpu.upload(SIZE, case.format, &encode(&shown), read);
        let bare = case.ui.then(|| gpu.upload(SIZE, case.format, &encode(&f.color), read));
        let to_bytes = |v: &[f32]| v.iter().flat_map(|v| v.to_le_bytes()).collect::<Vec<u8>>();
        let depth = gpu.upload(RENDER, DXGI_FORMAT_R32_FLOAT, &to_bytes(&depth), read);
        let motion = gpu.upload(RENDER, DXGI_FORMAT_R32G32_FLOAT, &to_bytes(&motion), read);
        let at = |t: f32| {
            let mut m = case.scene.view_projection(t, aspect);
            if !case.inverted {
                m.iter_mut().for_each(|r| r[2] = r[3] - r[2]);
            }
            m
        };
        let time = n as f32 * STEP;
        let camera = Camera::from_view_projection(&at(time), &at(time - STEP)).filter(|_| case.camera);
        let reset = n == 0 || case.cut && n == 3;

        let frame = Frame {
            color: bare.as_ref().unwrap_or(&picture),
            color_with_ui: bare.is_some().then_some(&picture),
            depth: &depth,
            motion: &motion,
            render_size: RENDER,
            motion_size: RENDER,
            motion_scale: [1.0, 1.0],
            jitter: f.jitter,
            near: NEAR,
            far: FAR,
            depth_inverted: case.inverted,
            camera,
            color_is_without_ui: case.apart,
            letterbox_rows: case.bars,
            reset,
        };
        let asked: Vec<Output> = outputs[0].iter().zip(case.times).map(|(texture, &time)| Output { texture, time }).collect();
        // SAFETY: this device's textures, in the states asked for; `run` waits for the card.
        gpu.run(|list| unsafe { ours.record(list, &frame, &asked) }.expect("this library"));
        let frame = lumegx::Frame {
            depth: &depth,
            vectors: &motion,
            picture: &picture,
            hudless: bare.as_ref(),
            apart: case.apart,
            outputs: &outputs[1],
            phases: Some(case.times),
            bars: case.bars,
            size: SIZE,
            format: case.format,
            render: RENDER,
            vectors_size: RENDER,
            vectors_scale: [1.0, 1.0],
            planes: [NEAR, FAR],
            depth_inverted: case.inverted,
            jitter: f.jitter,
            camera: camera.map(|c| [c.to_previous, c.from_previous]),
            narrow: false,
            reset,
        };
        let mut retired = Vec::new();
        gpu.run(|list| theirs.generate(list, &frame, &mut retired).expect("LumeGX's"));
        for (a, b) in outputs[0].iter().zip(&outputs[1]) {
            let (a, b) = (gpu.download(a), gpu.download(b));
            pictures += 1;
            bytes += a.len();
            for d in a.iter().zip(&b).map(|(a, b)| a.abs_diff(*b)).filter(|&d| d != 0) {
                wrong += 1;
                most = most.max(d);
            }
        }
    }
    (pictures, bytes, wrong, most)
}

fn main() {
    let software = std::env::args().any(|a| a == "--software");
    let gpu = Gpu::new(software);
    assert!(host::HOST.set(host::Host { device: gpu.device.clone() }).is_ok());
    println!("{}", gpu.name);
    let plain = Case {
        name: "driving and turning, 2x",
        scene: Scene::DRIVE,
        format: DXGI_FORMAT_R8G8B8A8_UNORM,
        times: &[0.5],
        camera: true,
        ui: false,
        apart: false,
        bars: 0,
        inverted: true,
        noise: false,
        lost: false,
        cut: false,
    };
    let fast = Scene { speed: 30.0, turn: -2.0, ball: 14.0 };
    let flick = Scene { speed: 1.0, turn: 13.0, ball: 2.0 };
    let cases = [
        plain,
        Case { name: "4x", times: &[0.25, 0.5, 0.75], ..plain },
        Case { name: "odd moments", times: &[0.1, 0.63, 0.97], ..plain },
        Case { name: "fast", scene: fast, times: &[0.3, 0.7], ..plain },
        Case { name: "fast, with noise in all inputs", scene: fast, times: &[0.3, 0.7], noise: true, ..plain },
        Case { name: "a hard turn", scene: flick, times: &[0.3, 0.7], ..plain },
        Case { name: "a hard turn, no motion vectors", scene: flick, times: &[0.3, 0.7], lost: true, ..plain },
        Case { name: "without the camera", camera: false, noise: true, ..plain },
        Case { name: "with an interface", ui: true, noise: true, ..plain },
        Case { name: "an interface on its own plane", apart: true, scene: fast, noise: true, ..plain },
        Case { name: "with black bars", bars: 60, scene: fast, ..plain },
        Case { name: "depth not inverted", inverted: false, noise: true, ..plain },
        Case { name: "a cut", cut: true, ..plain },
        Case { name: "10 bits", format: DXGI_FORMAT_R10G10B10A2_UNORM, ..plain },
        Case { name: "linear HDR", format: DXGI_FORMAT_R16G16B16A16_FLOAT, scene: fast, noise: true, ..plain },
        Case { name: "linear HDR, an interface, bars", format: DXGI_FORMAT_R16G16B16A16_FLOAT, ui: true, bars: 40, ..plain },
    ];
    let asked = std::env::args().skip(1).find(|a| a != "--software").unwrap_or_default();
    let (mut all, mut compared) = (true, 0);
    for case in cases.iter().filter(|c| c.name.contains(&asked)) {
        compared += 1;
        let (pictures, bytes, wrong, most) = compare(&gpu, case);
        all &= wrong == 0;
        println!("{:36} {pictures:3} pictures, {wrong} of {bytes} bytes differ, by {most} at most", case.name);
    }
    assert!(compared > 0, "no such case");
    assert_eq!(gpu.complaints(), Vec::<String>::new());
    println!("{}", if all { format!("the same, all {compared}") } else { "NOT the same".to_owned() });
    std::process::exit(i32::from(!all));
}
