// SPDX-License-Identifier: GPL-3.0-or-later
// The test of the scatter passes is from LumeGX-RDNA1 1.0.17, crates/larp-gpu/src/mvfg.rs.
use super::*;

#[allow(dead_code)]
#[path = "../tests/common/gpu.rs"]
mod gpu;

#[test]
fn motion_scale_is_in_depth_grid_pixels() {
    assert_eq!(render_motion_scale([1920.0, -1080.0], [960, 540], [1920, 1080]), [960.0, -540.0]);
    assert_eq!(render_motion_scale([960.0, -540.0], [960, 540], [960, 540]), [960.0, -540.0]);
}

const W: usize = 512; // (wider than the key's low bits of x)
const H: usize = 270;

/// The shader's `key_of`.
fn key_of(o: [usize; 2], z: f32, speed: f32) -> u32 {
    let place = ((o[1] as u32 & 255) << 8) | (o[0] as u32 & 255);
    if z <= 0.0 {
        return (1 << 24) | place;
    }
    let q = (((z.log2() + 40.0) * 3.8018).floor() as i32 + 2).clamp(2, 255) as u32;
    (q << 24) | ((255 - (speed as u32).min(255)) << 16) | place
}

#[test]
fn a_key_is_never_a_hole_and_depth_goes_before_speed_and_place() {
    for o in [[0, 0], [256, 512], [255, 255], [3839, 2159]] {
        for speed in [0.0, 3.0, 1e6] {
            assert!(key_of(o, 0.0, speed) > 0);
            // The farthest thing that is no sky wins over the sky, the nearest does not run over.
            assert!(key_of([0, 0], f32::MIN_POSITIVE, 1e6) > key_of(o, 0.0, speed));
            assert!(key_of([0, 0], 1.0, 1e6) > key_of(o, 0.5, speed));
        }
        assert_eq!(key_of(o, 0.0, 0.0), key_of(o, 0.0, 200.0));
        assert!(key_of([0, 0], 0.1, 4.0) > key_of(o, 0.1, 5.0));
    }
}

/// Texels of one depth step and one speed that land on one another, moving each its own way (a crowd of ties, and sky
/// among them): each place holds the motion of the texel with the greatest key, in each of several runs.
#[test]
fn of_texels_alike_the_same_one_always_wins() {
    let gpu = gpu::Gpu::new(std::env::var("MVFG_TEST_ON").as_deref() == Ok("software"));
    // Halves and what they are: motions of a length from 5 to under 6, two depths of one step.
    let half = |v: f32| match v {
        0.0 => 0u16,
        0.1 => 0x2E66,
        0.105 => 0x2EB8,
        1.0 => 0x3C00,
        3.5 => 0x4300,
        3.75 => 0x4380,
        -4.0 => 0xC400,
        4.25 => 0x4440,
        5.5 => 0x4580,
        -5.5 => 0xC580,
        _ => unreachable!(),
    };
    let ways = [[5.5f32, 0.0], [0.0, -5.5], [3.5, 4.25], [-4.0, 3.75], [-5.5, 0.0], [0.0, 5.5]];
    let texel = |x: usize, y: usize| {
        let n = (x.wrapping_mul(7919) ^ y.wrapping_mul(104_729)).wrapping_mul(2_654_435_761) >> 7;
        let [mx, my] = ways[n % ways.len()];
        let z = if y / 32 % 4 == 3 { 0.0 } else if n / 8 % 2 == 0 { 0.1 } else { 0.105 };
        [mx, my, z, 1.0f32]
    };
    let bytes = |v: [f32; 4]| v.map(half).into_iter().flat_map(u16::to_le_bytes).collect::<Vec<u8>>();
    // What is to come out: the greatest key's texel at each place, for t = 0.5.
    let mut best = vec![(0u32, [0.0f32; 4]); W * H];
    let mut ties = 0;
    for y in 0..H {
        for x in 0..W {
            let v = texel(x, y);
            let key = key_of([x, y], v[2], v[0].hypot(v[1]));
            let to = [x as f32 + 0.5 * v[0], y as f32 + 0.5 * v[1]];
            let at = to.map(|c| c.floor() as i32);
            for j in 0..4 {
                let (qx, qy) = (at[0] + (j & 1), at[1] + (j >> 1));
                // (The shader leaves out the places a texel barely touches.)
                if (to[0] - qx as f32).abs() > 0.75 || (to[1] - qy as f32).abs() > 0.75 {
                    continue;
                }
                if qx < 0 || qy < 0 || qx >= W as i32 || qy >= H as i32 {
                    continue;
                }
                let place = &mut best[qy as usize * W + qx as usize];
                ties += usize::from(place.0 >> 16 == key >> 16);
                assert_ne!(place.0, key, "two texels with one key");
                if key > place.0 {
                    *place = (key, v);
                }
            }
        }
    }
    assert!(ties > W * H * 3 / 4, "{ties} ties");
    let want: Vec<u8> = best.iter().flat_map(|(_, v)| bytes(*v)).collect();

    let size = [W as u32, H as u32];
    let g = FrameGenerator::new(&gpu.device, Config { size, format: DXGI_FORMAT_R8G8B8A8_UNORM, max_render_size: size }).expect("a generator");
    let data: Vec<u8> = (0..W * H).flat_map(|i| bytes(texel(i % W, i / W))).collect();
    let dilated = gpu.upload(size, WORK_FORMAT, &data, D3D12_RESOURCE_STATE_UNORDERED_ACCESS);
    let level = gpu.output(size, WORK_FORMAT);
    // (The levels after it are other textures: what goes with a texel is kept in the next one.)
    let next = gpu.output(size, WORK_FORMAT);
    // u0 the dilated motion, u1 the keys, u2 level 0, u3 the next.
    // SAFETY: live resources and slots of the generator's heap, whose handles are asked for.
    let table = unsafe {
        let slot = |n: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: g.views.GetCPUDescriptorHandleForHeapStart().ptr + (n * g.step) as usize };
        let empty = D3D12_SHADER_RESOURCE_VIEW_DESC {
            Format: WORK_FORMAT,
            ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
            Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
            Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
        };
        (0..SRVS).for_each(|n| g.device.CreateShaderResourceView(None::<&ID3D12Resource>, Some(&empty), slot(n)));
        for n in SRVS..TABLE {
            let of = if n == SRVS { &dilated } else if n == SRVS + 2 { &level } else { &next };
            g.device.CreateUnorderedAccessView(of, None::<&ID3D12Resource>, None, slot(n));
        }
        let keys = D3D12_UNORDERED_ACCESS_VIEW_DESC {
            Format: DXGI_FORMAT_R32_UINT,
            ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
            Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                Buffer: D3D12_BUFFER_UAV { NumElements: size[0] * size[1] + keys_more(size, size), ..Default::default() },
            },
        };
        g.device.CreateUnorderedAccessView(&g.keys, None::<&ID3D12Resource>, Some(&keys), slot(SRVS + 1));
        g.views.GetGPUDescriptorHandleForHeapStart()
    };
    let c = Constants { rsz: size, rsz_a: size, osz: size, vsz: size, vsz_a: size, t: 0.5, ..Default::default() };
    for run in 0..6 {
        gpu.run(|list| {
            // SAFETY: an open list; everything of it lives until `run` has waited for it.
            unsafe {
                list.SetDescriptorHeaps(&[Some(g.views.clone())]);
                list.SetComputeRootSignature(&g.root);
                list.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const c).cast(), 0);
                list.SetComputeRootDescriptorTable(1, table);
                for pass in [CLEAR, KEYS, SCATTER] {
                    list.SetPipelineState(&g.pipelines[pass]);
                    list.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
                    list.ResourceBarrier(&[D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() }]);
                }
            }
        });
        let got = gpu.download(&level);
        let wrong = got.chunks_exact(8).zip(want.chunks_exact(8)).filter(|(a, b)| a != b).count();
        assert_eq!(wrong, 0, "run {run}: {wrong} places hold another texel's motion");
    }
}
