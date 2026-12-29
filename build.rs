// SPDX-License-Identifier: GPL-3.0-or-later
//! Compiles shaders/mvfg.hlsl, once for each pass, with the system's shader compiler (d3dcompiler_47.dll, part of
//! Windows): no SDK and no DXC is needed. The passes for a linear HDR picture differ from `resolve` on.

use std::path::Path;
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::core::s;

/// In the order of the constants in src/generator.rs: the shader's PASS number and what else it is compiled with.
const PASSES: [(u32, &str); 13] = [
    (0, ""),
    (1, ""),
    (2, ""),
    (3, ""),
    (4, ""),
    (5, ""),
    (6, ""),
    (6, "#define REST\n"),
    (7, ""),
    (8, ""),
    (9, ""),
    (10, ""),
    (6, "#define PLAYER\n"),
];
const RESOLVE: usize = 6;

fn compile(source: &str) -> Vec<u8> {
    let (mut code, mut errors) = (None, None);
    // SAFETY: the source lives through the call; the blobs' own bytes are read.
    unsafe {
        let made = D3DCompile(
            source.as_ptr().cast(),
            source.len(),
            s!("mvfg.hlsl"),
            None,
            None,
            s!("main"),
            s!("cs_5_1"),
            0,
            0,
            &mut code,
            Some(&mut errors),
        );
        if let Err(e) = made {
            let text = errors.map(|b| {
                String::from_utf8_lossy(std::slice::from_raw_parts(b.GetBufferPointer().cast::<u8>(), b.GetBufferSize())).into_owned()
            });
            panic!("shaders/mvfg.hlsl does not compile ({e}):\n{}", text.unwrap_or_default());
        }
        let code = code.expect("the compiled shader");
        std::slice::from_raw_parts(code.GetBufferPointer().cast::<u8>(), code.GetBufferSize()).to_vec()
    }
}

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=shaders/mvfg.hlsl");
    let shader = std::fs::read_to_string("shaders/mvfg.hlsl").expect("shaders/mvfg.hlsl");
    let out = std::env::var("OUT_DIR").expect("OUT_DIR");
    let out = Path::new(&out);
    let jobs: Vec<(usize, bool)> = (0..PASSES.len()).map(|p| (p, false)).chain((RESOLVE..PASSES.len()).map(|p| (p, true))).collect();
    let next = AtomicUsize::new(0);
    let threads = std::env::var("NUM_JOBS").ok().and_then(|n| n.parse().ok()).unwrap_or(4).clamp(1, 8);
    std::thread::scope(|scope| {
        for _ in 0..threads {
            scope.spawn(|| {
                while let Some(&(pass, hdr)) = jobs.get(next.fetch_add(1, Relaxed)) {
                    let (number, more) = PASSES[pass];
                    let code = compile(&format!("#define PASS {number}\n#define HDR {hdr}\n{more}{shader}"));
                    std::fs::write(out.join(name(pass, hdr)), code).expect("the compiled shader's file");
                }
            });
        }
    });
    let list = |hdr| (0..PASSES.len()).map(|p| format!("include_bytes!(\"{}\"),", name(p, hdr && p >= RESOLVE))).collect::<String>();
    let n = PASSES.len();
    let table = format!("static SDR: [&[u8]; {n}] = [{}];\nstatic HDR: [&[u8]; {n}] = [{}];\n", list(false), list(true));
    std::fs::write(out.join("passes.rs"), table).expect("passes.rs");
}

fn name(pass: usize, hdr: bool) -> String {
    format!("{pass}{}.dxbc", if hdr { "_hdr" } else { "" })
}
