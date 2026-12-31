// SPDX-License-Identifier: GPL-3.0-or-later
// From LumeGX-RDNA1 1.0.17, crates/larp-gpu/src/mvfg.rs (Copyright (C) 2026 the LumeGX contributors), changed for this
// project. NOTICE has the authors and the additional terms.
//! The image passes. B, the frame given now, has its texels carried to the moment being generated (the nearest wins a
//! place); the gaps that leaves get their motion from what stands beside them and from A, the frame before; and each
//! pixel is taken from A and B where both show it, from the one that does where only one does, and from the same place
//! in both where the motion vectors do not describe what is shown (text, shadows that stay in place on the screen).

use windows::Win32::Graphics::Direct3D::ID3DBlob;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;

use crate::camera::{Before, Camera, M4, Packed, Way, bend, inverse, mul, packed, turned};

include!(concat!(env!("OUT_DIR"), "/passes.rs"));

/// The most pictures generated between two frames.
pub const MAX_OUTPUTS: usize = 4;

/// So many command lists written by [`FrameGenerator::record`] may be under way at once: before the 24th call after one,
/// the graphics card must have finished that one's list.
pub const MAX_IN_FLIGHT: u64 = 24;

/// Pyramid levels below the render size (7 textures in all).
const LEVELS: usize = 6;

/// Descriptors in one generated picture's table: t0-t6, then u0 (dilated motion), u1 (keys), u2-u8 (the levels),
/// u9 (the output).
const TABLE: u32 = 17;
const SRVS: u32 = 7;

/// Tables in our heap, used as a ring: each lasts until its list has run.
const TABLES: u32 = MAX_IN_FLIGHT as u32 * MAX_OUTPUTS as u32;

/// The constants' 32-bit values (`Constants` in the shader).
const CONSTANTS: u32 = 61;

// The passes, in the order of build.rs.
const CLEAR: usize = 0;
const PREP: usize = 1;
const KEYS: usize = 2;
const SCATTER: usize = 3;
const DOWN: usize = 4;
const UP: usize = 5;
/// Most pixels of the picture, those that need more work, and before them, once, where text may stand and does.
const RESOLVE: usize = 6;
const REST: usize = 7;
const STANDING: usize = 8;
const TEXT: usize = 9;
/// How bright the world is, coarsely.
const LIGHT: usize = 10;
/// And by how much what comes from either frame is brighter at the moment generated.
const GAIN: usize = 11;
/// The player over the picture, in a flick of the camera alone.
const PLAYER: usize = 12;

// The shader's flags.
const F_DEPTH_INVERTED: u32 = 1;
const F_SHOW_B: u32 = 4;
const F_BARE: u32 = 512;
const F_CAMERA: u32 = 1024;
const F_OLDER: u32 = 16384;
const F_CURVE: u32 = 65536;
const F_PANES: u32 = 524_288;
const F_ROAD: u32 = 2_097_152;
const F_APART: u32 = 8_388_608;

/// What failed, in words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Error(String);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

fn error<T>(what: impl Into<String>) -> Result<T, Error> {
    Err(Error(what.into()))
}
fn failed(what: &str) -> impl Fn(windows::core::Error) -> Error {
    move |e| Error(format!("{what}: {e}"))
}

/// What a [`FrameGenerator`] is made for.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Config {
    /// The picture's size.
    pub size: [u32; 2],
    /// The picture's format: `R8G8B8A8_UNORM`, `B8G8R8A8_UNORM` or `R10G10B10A2_UNORM`, encoded as it is shown, or
    /// `R16G16B16A16_FLOAT`, linear HDR (scRGB, 1.0 is 80 nits). The textures may be typeless ones of it.
    pub format: DXGI_FORMAT,
    /// The largest [`Frame::render_size`] to come.
    pub max_render_size: [u32; 2],
}

/// One frame of the game. The textures have one mip level, and are read in the state
/// `NON_PIXEL_SHADER_RESOURCE`, in which they are left.
#[derive(Clone, Copy)]
pub struct Frame<'a> {
    /// The finished picture, best without the interface.
    pub color: &'a ID3D12Resource,
    /// The same picture with the interface over it, if `color` is without: the interface is put, unmoved, over the
    /// generated pictures. The two must differ by the interface alone.
    pub color_with_ui: Option<&'a ID3D12Resource>,
    /// `color` has no interface in it, and `color_with_ui` is not given: the game shows its interface some other way. Some
    /// rules for things that move by themselves then do more. With `color_with_ui` it makes no difference.
    pub color_is_without_ui: bool,
    /// The depth, in a format whose first channel is it (`R32_FLOAT`, or a typeless depth format).
    pub depth: &'a ID3D12Resource,
    /// The motion vectors, in the first two channels: from a point of this frame to where it was in the one before.
    pub motion: &'a ID3D12Resource,
    /// The part of the depth texture in use, from its top left.
    pub render_size: [u32; 2],
    /// The part of the motion vectors' texture in use, from its top left. (It may be another size than `render_size`.)
    pub motion_size: [u32; 2],
    /// What a motion vector is multiplied by to be in pixels of `motion_size`, y down.
    pub motion_scale: [f32; 2],
    /// The jitter depth and motion were drawn with, in pixels of `render_size`, y down: a point of the picture is in
    /// them this much further on.
    pub jitter: [f32; 2],
    /// The distances of the near and the far plane. The far one may be infinite.
    pub near: f32,
    pub far: f32,
    /// Whether the depth is 1 at the near plane and 0 at the far one.
    pub depth_inverted: bool,
    /// The game's camera. Without it the pictures are clearly worse: what stands still cannot be told from what moves.
    pub camera: Option<Camera>,
    /// The rows a black bar covers at the top of `color`, and as many at the bottom (cutscenes). They are no part of the
    /// scene, and stay where they are.
    pub letterbox_rows: u32,
    /// The frame has nothing to do with the one before (a cut): its generated pictures are the frame itself.
    pub reset: bool,
}

/// A picture to generate.
#[derive(Clone, Copy)]
pub struct Output<'a> {
    /// A texture like [`Frame::color`] that allows unordered access, in the state `UNORDERED_ACCESS`, in which it is left.
    pub texture: &'a ID3D12Resource,
    /// Its moment: 0 is the frame before, 1 is this one.
    pub time: f32,
}

/// `Constants` in the shader.
#[repr(C)]
#[derive(Clone, Copy, Default)]
struct Constants {
    rsz: [u32; 2],
    rsz_a: [u32; 2],
    osz: [u32; 2],
    vscale: [f32; 2],
    vscale_a: [f32; 2],
    t: f32,
    level: u32,
    flags: u32,
    near: f32,
    far: f32,
    of_a: u32,
    vsz: [u32; 2],
    vsz_a: [u32; 2],
    jitter: [f32; 2],
    jitter_a: [f32; 2],
    camera: Packed,
    camera_at: Packed,
    camera_older: Packed,
    /// The rows of the black bars, of the frame before in the low half and of this one.
    bars: u32,
}
const _: () = assert!(size_of::<Constants>() == CONSTANTS as usize * 4);

/// The frame before.
struct History {
    picture: ID3D12Resource,
    /// Copies of its depth and motion vectors, made like the first ones given.
    inputs: Option<[ID3D12Resource; 2]>,
    render: [u32; 2],
    motion_size: [u32; 2],
    depth_inverted: bool,
    motion_scale: [f32; 2],
    jitter: [f32; 2],
    /// Its clip space to that of the frame before it.
    camera: Option<[[f32; 4]; 4]>,
    /// The way there from the one before it.
    way: Option<Before>,
    /// Its picture is the one without the interface.
    bare: bool,
    bars: u32,
    valid: bool,
}

/// Generates pictures between the frames of one game, of one size and format.
///
/// It keeps the frame before itself. Everything it holds is used by the command lists it wrote into: let it go only when
/// the graphics card has finished them. For another size or format make a new one.
pub struct FrameGenerator {
    device: ID3D12Device,
    config: Config,
    root: ID3D12RootSignature,
    pipelines: Vec<ID3D12PipelineState>,
    views: ID3D12DescriptorHeap,
    /// The size of a descriptor.
    step: u32,
    next_table: u32,
    dilated: ID3D12Resource,
    keys: ID3D12Resource,
    levels: Vec<(ID3D12Resource, [u32; 2])>,
    history: History,
    /// The calls of `record`, and what lists of earlier ones may still use.
    calls: u64,
    retired: Vec<(u64, [ID3D12Resource; 2])>,
}

const REST_STATE: D3D12_RESOURCE_STATES = D3D12_RESOURCE_STATE_NON_PIXEL_SHADER_RESOURCE;
const WORK_FORMAT: DXGI_FORMAT = DXGI_FORMAT_R16G16B16A16_FLOAT;

fn transition(resource: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: std::mem::ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(resource) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

/// A format a shader can read a texture of `format` through: depth formats and typeless ones by their data.
fn read_format(format: DXGI_FORMAT) -> DXGI_FORMAT {
    match format {
        DXGI_FORMAT_D32_FLOAT | DXGI_FORMAT_R32_TYPELESS => DXGI_FORMAT_R32_FLOAT,
        DXGI_FORMAT_D32_FLOAT_S8X24_UINT | DXGI_FORMAT_R32G8X24_TYPELESS => DXGI_FORMAT_R32_FLOAT_X8X24_TYPELESS,
        DXGI_FORMAT_D24_UNORM_S8_UINT | DXGI_FORMAT_R24G8_TYPELESS => DXGI_FORMAT_R24_UNORM_X8_TYPELESS,
        DXGI_FORMAT_D16_UNORM | DXGI_FORMAT_R16_TYPELESS => DXGI_FORMAT_R16_UNORM,
        DXGI_FORMAT_R16G16_TYPELESS => DXGI_FORMAT_R16G16_FLOAT,
        DXGI_FORMAT_R32G32_TYPELESS => DXGI_FORMAT_R32G32_FLOAT,
        DXGI_FORMAT_R16G16B16A16_TYPELESS => DXGI_FORMAT_R16G16B16A16_FLOAT,
        DXGI_FORMAT_R8G8B8A8_TYPELESS => DXGI_FORMAT_R8G8B8A8_UNORM,
        DXGI_FORMAT_B8G8R8A8_TYPELESS => DXGI_FORMAT_B8G8R8A8_UNORM,
        DXGI_FORMAT_R10G10B10A2_TYPELESS => DXGI_FORMAT_R10G10B10A2_UNORM,
        other => other,
    }
}

/// What the keys' buffer holds behind the keys: whether the camera is told, B's and A's way to the moment generated, and
/// two words each for 8 x 8 blocks of A's texels, and 8 x 8 (twice) and 16 x 16 ones of the picture (`a_used` and on in
/// the shader).
fn keys_more(render: [u32; 2], size: [u32; 2]) -> u32 {
    let blocks = |s: [u32; 2], of: u32| s[0].div_ceil(of) * s[1].div_ceil(of);
    1 + 24 + 2 * (2 * blocks(render, 8) + 2 * blocks(size, 8) + blocks(size, 16)) + blocks(render, 2) + 1 + 4 * blocks(size, 8) + 1
}

/// The vectors' scale, to pixels of the depth.
fn render_motion_scale(scale: [f32; 2], render: [u32; 2], motion: [u32; 2]) -> [f32; 2] {
    [0, 1].map(|i| scale[i] * (render[i] as f32 / motion[i] as f32))
}

fn desc_of(resource: &ID3D12Resource) -> D3D12_RESOURCE_DESC {
    // SAFETY: a live resource.
    unsafe { resource.GetDesc() }
}

fn texture_desc(size: [u32; 2], format: DXGI_FORMAT, flags: D3D12_RESOURCE_FLAGS) -> D3D12_RESOURCE_DESC {
    D3D12_RESOURCE_DESC {
        Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
        Width: u64::from(size[0]),
        Height: size[1],
        DepthOrArraySize: 1,
        MipLevels: 1,
        Format: format,
        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
        Flags: flags,
        ..Default::default()
    }
}

fn make_resource(device: &ID3D12Device, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES, what: &str) -> Result<ID3D12Resource, Error> {
    let heap = D3D12_HEAP_PROPERTIES { Type: D3D12_HEAP_TYPE_DEFAULT, ..Default::default() };
    let mut made: Option<ID3D12Resource> = None;
    // SAFETY: plain creation of a resource.
    unsafe { device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.map_err(failed(what))?;
    made.ok_or_else(|| Error(what.to_owned()))
}

fn make_root(device: &ID3D12Device) -> Result<ID3D12RootSignature, Error> {
    let range = |kind, count, at| D3D12_DESCRIPTOR_RANGE {
        RangeType: kind,
        NumDescriptors: count,
        BaseShaderRegister: 0,
        RegisterSpace: 0,
        OffsetInDescriptorsFromTableStart: at,
    };
    let ranges = [range(D3D12_DESCRIPTOR_RANGE_TYPE_SRV, SRVS, 0), range(D3D12_DESCRIPTOR_RANGE_TYPE_UAV, TABLE - SRVS, SRVS)];
    let params = [
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_32BIT_CONSTANTS,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                Constants: D3D12_ROOT_CONSTANTS { ShaderRegister: 0, RegisterSpace: 0, Num32BitValues: CONSTANTS },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
        D3D12_ROOT_PARAMETER {
            ParameterType: D3D12_ROOT_PARAMETER_TYPE_DESCRIPTOR_TABLE,
            Anonymous: D3D12_ROOT_PARAMETER_0 {
                DescriptorTable: D3D12_ROOT_DESCRIPTOR_TABLE { NumDescriptorRanges: ranges.len() as u32, pDescriptorRanges: ranges.as_ptr() },
            },
            ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        },
    ];
    let sampler = D3D12_STATIC_SAMPLER_DESC {
        Filter: D3D12_FILTER_MIN_MAG_MIP_LINEAR,
        AddressU: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressV: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        AddressW: D3D12_TEXTURE_ADDRESS_MODE_CLAMP,
        ComparisonFunc: D3D12_COMPARISON_FUNC_NEVER,
        MaxLOD: f32::MAX,
        ShaderVisibility: D3D12_SHADER_VISIBILITY_ALL,
        ..Default::default()
    };
    let desc = D3D12_ROOT_SIGNATURE_DESC {
        NumParameters: params.len() as u32,
        pParameters: params.as_ptr(),
        NumStaticSamplers: 1,
        pStaticSamplers: &sampler,
        Flags: D3D12_ROOT_SIGNATURE_FLAG_NONE,
    };
    let what = "the root signature";
    // SAFETY: the description points at the live parameters, ranges and sampler; the blob's bytes are used before it is
    // dropped.
    unsafe {
        let mut blob: Option<ID3DBlob> = None;
        D3D12SerializeRootSignature(&desc, D3D_ROOT_SIGNATURE_VERSION_1, &mut blob, None).map_err(failed(what))?;
        let blob = blob.ok_or_else(|| Error(what.to_owned()))?;
        let bytes = std::slice::from_raw_parts(blob.GetBufferPointer().cast::<u8>(), blob.GetBufferSize());
        device.CreateRootSignature(0, bytes).map_err(failed(what))
    }
}

fn make_pipeline(device: &ID3D12Device, root: &ID3D12RootSignature, code: &[u8]) -> Result<ID3D12PipelineState, Error> {
    // SAFETY: the description points at the live code and root signature through the call, and does not own the latter.
    unsafe {
        device.CreateComputePipelineState(&D3D12_COMPUTE_PIPELINE_STATE_DESC {
            pRootSignature: std::mem::transmute_copy(root),
            CS: D3D12_SHADER_BYTECODE { pShaderBytecode: code.as_ptr().cast(), BytecodeLength: code.len() },
            ..Default::default()
        })
    }
    .map_err(failed("a pipeline"))
}

impl FrameGenerator {
    /// Makes the pipelines and textures. The driver compiles 13 compute shaders here, which can take seconds the first
    /// time: call it while loading, or on a thread of its own.
    pub fn new(device: &ID3D12Device, config: Config) -> Result<FrameGenerator, Error> {
        let Config { size, format, max_render_size: render } = config;
        let code = match format {
            DXGI_FORMAT_R8G8B8A8_UNORM | DXGI_FORMAT_B8G8R8A8_UNORM | DXGI_FORMAT_R10G10B10A2_UNORM => &SDR,
            DXGI_FORMAT_R16G16B16A16_FLOAT => &HDR,
            _ => return error(format!("no pictures of DXGI format {}", format.0)),
        };
        if [size, render].as_flattened().iter().any(|n| !(1..=D3D12_REQ_TEXTURE2D_U_OR_V_DIMENSION).contains(n)) {
            return error(format!("no such size: {size:?}, {render:?}"));
        }
        let mut options = D3D12_FEATURE_DATA_D3D12_OPTIONS::default();
        // SAFETY: a plain query into a structure of the size given.
        unsafe { device.CheckFeatureSupport(D3D12_FEATURE_D3D12_OPTIONS, (&raw mut options).cast(), size_of_val(&options) as u32) }
            .map_err(failed("the device's options"))?;
        if !options.TypedUAVLoadAdditionalFormats.as_bool() {
            return error("the graphics card cannot read back R16G16B16A16_FLOAT in a compute shader (typed UAV loads)");
        }
        let root = make_root(device)?;
        // (At once: one after another they take several times as long.)
        let pipelines = std::thread::scope(|scope| {
            let jobs = code.map(|code| scope.spawn(|| make_pipeline(device, &root, code)));
            jobs.into_iter().map(|job| job.join().unwrap_or_else(|_| error("a pipeline: its thread ended"))).collect::<Result<Vec<_>, _>>()
        })?;
        let kind = D3D12_DESCRIPTOR_HEAP_TYPE_CBV_SRV_UAV;
        // SAFETY: plain creation and a plain query.
        let (views, step) = unsafe {
            let views: ID3D12DescriptorHeap = device
                .CreateDescriptorHeap(&D3D12_DESCRIPTOR_HEAP_DESC {
                    Type: kind,
                    NumDescriptors: TABLE * TABLES,
                    Flags: D3D12_DESCRIPTOR_HEAP_FLAG_SHADER_VISIBLE,
                    NodeMask: 0,
                })
                .map_err(failed("the descriptor heap"))?;
            (views, device.GetDescriptorHandleIncrementSize(kind))
        };

        let uav = D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS;
        let state = D3D12_RESOURCE_STATE_UNORDERED_ACCESS;
        let dilated = make_resource(device, &texture_desc(render, WORK_FORMAT, uav), state, "the dilated motion")?;
        let keys_desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: u64::from(render[0] * render[1] + keys_more(render, size)) * 4,
            Format: DXGI_FORMAT_UNKNOWN,
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..texture_desc([1, 1], DXGI_FORMAT_UNKNOWN, uav)
        };
        let keys = make_resource(device, &keys_desc, D3D12_RESOURCE_STATE_COMMON, "the scatter keys")?;
        let mut levels = Vec::with_capacity(LEVELS + 1);
        let mut s = render;
        for _ in 0..=LEVELS {
            levels.push((make_resource(device, &texture_desc(s, WORK_FORMAT, uav), state, "a motion level")?, s));
            s = s.map(|n| n.div_ceil(2));
        }
        let picture = make_resource(device, &texture_desc(size, format, D3D12_RESOURCE_FLAG_NONE), REST_STATE, "the picture before")?;
        Ok(FrameGenerator {
            device: device.clone(),
            config,
            root,
            pipelines,
            views,
            step,
            next_table: 0,
            dilated,
            keys,
            levels,
            history: History {
                picture,
                inputs: None,
                render: [0, 0],
                motion_size: [0, 0],
                depth_inverted: false,
                motion_scale: [0.0, 0.0],
                jitter: [0.0, 0.0],
                camera: None,
                way: None,
                bare: false,
                bars: 0,
                valid: false,
            },
            calls: 0,
            retired: Vec::new(),
        })
    }

    /// Whether `f` and `outputs` fit what this was made for.
    fn check(&self, f: &Frame, outputs: &[Output]) -> Result<(), Error> {
        let Config { size, format, max_render_size: most } = self.config;
        if outputs.len() > MAX_OUTPUTS {
            return error(format!("{} pictures between two frames; {MAX_OUTPUTS} at most", outputs.len()));
        }
        if let Some(o) = outputs.iter().find(|o| !(0.0..=1.0).contains(&o.time)) {
            return error(format!("a picture for the moment {}, not from 0 to 1", o.time));
        }
        if [0, 1].iter().any(|&i| f.render_size[i] == 0 || f.render_size[i] > most[i] || f.motion_size[i] == 0) {
            return error(format!("render size {:?} (at most {most:?}), motion size {:?}", f.render_size, f.motion_size));
        }
        let single = |what: &str, r: &ID3D12Resource, least: [u32; 2]| {
            let d = desc_of(r);
            let fits = d.Dimension == D3D12_RESOURCE_DIMENSION_TEXTURE2D && d.MipLevels == 1 && d.DepthOrArraySize == 1 && d.SampleDesc.Count == 1;
            if !fits || d.Width < u64::from(least[0]) || d.Height < least[1] {
                return error(format!("{what} is no plain texture of {least:?} or more"));
            }
            Ok(d)
        };
        let picture = |what: &str, r: &ID3D12Resource| {
            let d = single(what, r, size)?;
            if (d.Width, d.Height, read_format(d.Format)) != (u64::from(size[0]), size[1], format) {
                return error(format!("{what} is not of the size and format this was made for"));
            }
            Ok(d)
        };
        single("the depth", f.depth, f.render_size)?;
        single("the motion vectors", f.motion, f.motion_size)?;
        picture("the picture", f.color)?;
        if let Some(with) = f.color_with_ui {
            picture("the picture with the interface", with)?;
        }
        for o in outputs {
            if !picture("an output", o.texture)?.Flags.contains(D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS) {
                return error("an output does not allow unordered access");
            }
        }
        Ok(())
    }

    /// Writes into `list` the making of `outputs` between the frame before, given in the last call, and `frame`, which
    /// becomes the frame before. With no outputs `frame` is only kept. To be called for every frame of the game.
    ///
    /// After the first call, and one with [`Frame::reset`], the outputs are `frame`'s own picture.
    ///
    /// `list` is a direct one. Its descriptor heaps, compute root signature and pipeline are changed; set yours again.
    /// The lists must run in the order of the calls, on one queue. After an error nothing was written, and nothing of
    /// `frame` was kept. See also [`MAX_IN_FLIGHT`].
    ///
    /// # Safety
    /// The textures belong to this generator's device, are in the states said, and live until the card has run the list.
    pub unsafe fn record(&mut self, list: &ID3D12GraphicsCommandList, frame: &Frame, outputs: &[Output]) -> Result<(), Error> {
        let f = frame;
        self.check(f, outputs)?;
        self.calls += 1;
        self.retired.retain(|(call, _)| call + MAX_IN_FLIGHT > self.calls);
        let [depth_a, motion_a] = self.kept_inputs(f)?;

        let device = &self.device;
        let history = &mut self.history;
        let size = self.config.size;
        // (Between a picture with the interface and one without it that would move with the scene.)
        let show_b = !history.valid
            || f.reset
            || history.render != f.render_size
            || history.bare != f.color_with_ui.is_some()
            || history.motion_size != f.motion_size
            || history.depth_inverted != f.depth_inverted;
        let planes = [f.near, f.far];
        let mut flags = F_PANES | F_ROAD;
        if f.depth_inverted {
            flags |= F_DEPTH_INVERTED;
        }
        if show_b {
            flags |= F_SHOW_B;
        }
        if f.color_with_ui.is_some() {
            flags |= F_BARE;
        }
        if f.color_with_ui.is_some() || f.color_is_without_ui {
            flags |= F_APART;
        }
        // Its way from each frame to the other.
        let way = f.camera.and_then(|c| Way::new(&c.from_previous));
        let camera = f.camera.filter(|_| way.is_some());
        let (bent, before, curve) = way.as_ref().zip(history.way.as_ref()).map_or(
            ([[0.0; 4]; 4], way.map(|way| Before { way, bends: [[0.0; 4]; 4], faster: 1.0 }), false),
            |(way, before)| {
                let (bent, next, curve) = bend(way, before, planes, f.depth_inverted);
                (bent, Some(next), curve)
            },
        );
        if camera.is_some() {
            flags |= F_CAMERA;
            if history.camera.is_some() {
                flags |= F_OLDER;
                if curve {
                    flags |= F_CURVE;
                }
            }
        }
        let bars = f.letterbox_rows.min(size[1] / 4);
        let motion_scale = render_motion_scale(f.motion_scale, f.render_size, f.motion_size);
        let a_render = if show_b { f.render_size } else { history.render };
        let base = Constants {
            rsz: f.render_size,
            rsz_a: a_render,
            osz: size,
            vscale: motion_scale,
            vscale_a: if show_b { motion_scale } else { history.motion_scale },
            t: 0.5,
            level: 0,
            flags,
            near: f.near,
            far: f.far,
            of_a: 0,
            vsz: f.motion_size,
            vsz_a: if show_b { f.motion_size } else { history.motion_size },
            jitter: f.jitter,
            jitter_a: if show_b { f.jitter } else { history.jitter },
            camera: camera.map_or_else(Default::default, |c| packed(&c.from_previous)),
            camera_at: Default::default(),
            camera_older: history.camera.map_or_else(Default::default, |c| packed(&c)),
            bars: (if show_b { bars } else { history.bars }) | bars << 16,
        };

        // The tables: one for each picture, alike but for the output.
        let srv = |resource: &ID3D12Resource, at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let desc = D3D12_SHADER_RESOURCE_VIEW_DESC {
                Format: read_format(desc_of(resource).Format),
                ViewDimension: D3D12_SRV_DIMENSION_TEXTURE2D,
                Shader4ComponentMapping: D3D12_DEFAULT_SHADER_4_COMPONENT_MAPPING,
                Anonymous: D3D12_SHADER_RESOURCE_VIEW_DESC_0 { Texture2D: D3D12_TEX2D_SRV { MipLevels: 1, ..Default::default() } },
            };
            // SAFETY: a live resource and a slot of our heap.
            unsafe { device.CreateShaderResourceView(resource, Some(&desc), at) };
        };
        let uav = |resource: &ID3D12Resource, format: DXGI_FORMAT, at: D3D12_CPU_DESCRIPTOR_HANDLE| {
            let desc = D3D12_UNORDERED_ACCESS_VIEW_DESC { Format: format, ViewDimension: D3D12_UAV_DIMENSION_TEXTURE2D, ..Default::default() };
            // SAFETY: as above.
            unsafe { device.CreateUnorderedAccessView(resource, None::<&ID3D12Resource>, Some(&desc), at) };
        };
        // SAFETY: plain queries of our heap.
        let (cpu, gpu) = unsafe { (self.views.GetCPUDescriptorHandleForHeapStart().ptr, self.views.GetGPUDescriptorHandleForHeapStart().ptr) };
        let mut tables = Vec::with_capacity(outputs.len());
        for output in outputs {
            let slot = self.next_table * TABLE;
            self.next_table = (self.next_table + 1) % TABLES;
            let at = |n: u32| D3D12_CPU_DESCRIPTOR_HANDLE { ptr: cpu + ((slot + n) * self.step) as usize };
            for (n, r) in [&history.picture, f.color, f.depth, f.motion, &depth_a, &motion_a, f.color_with_ui.unwrap_or(f.color)].into_iter().enumerate() {
                srv(r, at(n as u32));
            }
            uav(&self.dilated, WORK_FORMAT, at(SRVS));
            let render = self.config.max_render_size;
            let keys = D3D12_UNORDERED_ACCESS_VIEW_DESC {
                Format: DXGI_FORMAT_R32_UINT,
                ViewDimension: D3D12_UAV_DIMENSION_BUFFER,
                Anonymous: D3D12_UNORDERED_ACCESS_VIEW_DESC_0 {
                    Buffer: D3D12_BUFFER_UAV { NumElements: render[0] * render[1] + keys_more(render, size), ..Default::default() },
                },
            };
            // SAFETY: a live buffer and a slot of our heap.
            unsafe { device.CreateUnorderedAccessView(&self.keys, None::<&ID3D12Resource>, Some(&keys), at(SRVS + 1)) };
            for (n, (level, _)) in self.levels.iter().enumerate() {
                uav(level, WORK_FORMAT, at(SRVS + 2 + n as u32));
            }
            uav(output.texture, self.config.format, at(TABLE - 1));
            tables.push(D3D12_GPU_DESCRIPTOR_HANDLE { ptr: gpu + u64::from(slot * self.step) });
        }

        let all_uav = D3D12_RESOURCE_BARRIER { Type: D3D12_RESOURCE_BARRIER_TYPE_UAV, ..Default::default() };
        // SAFETY: an open list; our heap, root signature, pipelines and textures, and the caller's, live until it has run.
        unsafe {
            let dispatch = |pass: usize, table: D3D12_GPU_DESCRIPTOR_HANDLE, c: &Constants, size: [u32; 2]| {
                list.SetPipelineState(&self.pipelines[pass]);
                list.SetComputeRoot32BitConstants(0, CONSTANTS, (&raw const *c).cast(), 0);
                list.SetComputeRootDescriptorTable(1, table);
                list.Dispatch(size[0].div_ceil(8), size[1].div_ceil(8), 1);
                list.ResourceBarrier(std::slice::from_ref(&all_uav));
            };
            list.SetDescriptorHeaps(&[Some(self.views.clone())]);
            list.SetComputeRootSignature(&self.root);
            // (Only then may the shader find the motion vectors lost.)
            let flick = camera.is_some_and(|c| turned(&packed(&c.to_previous), f.render_size, planes, f.depth_inverted));
            if !show_b && let Some(&table) = tables.first() {
                let camera = camera.map_or_else(Default::default, |c| packed(&c.to_previous));
                dispatch(PREP, table, &Constants { camera, ..base }, f.render_size);
                // (Blocks of 16.)
                dispatch(STANDING, table, &base, size.map(|s| s.div_ceil(2)));
                dispatch(TEXT, table, &base, size);
                dispatch(LIGHT, table, &base, size.map(|s| s.div_ceil(8)));
            }
            for (output, &table) in outputs.iter().zip(&tables) {
                let mut c = Constants { t: output.time, ..base };
                // The camera at the moment generated: from A, from B, and back to each.
                let told = |m: Option<M4>| m.map_or_else(Default::default, |m| packed(&m.map(|r| r.map(|v| v as f32))));
                let from_a = way.as_ref().map(|w| w.at(c.t, &bent));
                let from_b = f.camera.zip(from_a).map(|(c, m)| mul(&c.to_previous.map(|r| r.map(f64::from)), &m));
                if !show_b {
                    c.camera_at = told(from_b);
                    // (A's texels, where the camera can place them, beside B's.)
                    let of_a = Constants { of_a: 1, camera_at: told(from_a), ..c };
                    // (B's own moving texels need both ways.)
                    c.camera = of_a.camera_at;
                    dispatch(CLEAR, table, &c, f.render_size);
                    for pass in [KEYS, SCATTER] {
                        dispatch(pass, table, &c, f.render_size);
                        if camera.is_some() {
                            dispatch(pass, table, &of_a, a_render);
                        }
                    }
                    for l in 0..LEVELS {
                        c.level = l as u32;
                        dispatch(DOWN, table, &c, self.levels[l + 1].1);
                    }
                    for l in (0..LEVELS).rev() {
                        c.level = l as u32;
                        dispatch(UP, table, &c, self.levels[l].1);
                    }
                    c.level = 0;
                }
                (c.camera, c.camera_at) = (told(from_a.and_then(|m| inverse(&m))), told(from_b.and_then(|m| inverse(&m))));
                if !show_b {
                    dispatch(GAIN, table, &c, size.map(|s| s.div_ceil(8)));
                }
                dispatch(RESOLVE, table, &c, size);
                if !show_b {
                    dispatch(REST, table, &c, size);
                    if flick {
                        dispatch(PLAYER, table, &c, size);
                    }
                }
            }
            // This frame becomes the frame before.
            for (from, to) in [(f.color, &history.picture), (f.depth, &depth_a), (f.motion, &motion_a)] {
                let (source, dest) = (D3D12_RESOURCE_STATE_COPY_SOURCE, D3D12_RESOURCE_STATE_COPY_DEST);
                list.ResourceBarrier(&[transition(from, REST_STATE, source), transition(to, REST_STATE, dest)]);
                list.CopyResource(to, from);
                list.ResourceBarrier(&[transition(from, source, REST_STATE), transition(to, dest, REST_STATE)]);
            }
        }
        history.render = f.render_size;
        history.motion_size = f.motion_size;
        history.depth_inverted = f.depth_inverted;
        history.motion_scale = motion_scale;
        history.jitter = f.jitter;
        history.camera = f.camera.filter(|_| !f.reset).map(|c| c.to_previous);
        history.way = before.filter(|_| !f.reset);
        history.bare = f.color_with_ui.is_some();
        history.bars = bars;
        history.valid = true;
        Ok(())
    }

    /// The textures for the depth and motion vectors of the frame before: made again when the game's own change.
    fn kept_inputs(&mut self, f: &Frame) -> Result<[ID3D12Resource; 2], Error> {
        let theirs = [f.depth, f.motion].map(desc_of);
        let same = |a: &D3D12_RESOURCE_DESC, b: &D3D12_RESOURCE_DESC| (a.Width, a.Height, a.Format) == (b.Width, b.Height, b.Format);
        if let Some(ours) = &self.history.inputs
            && ours.iter().zip(&theirs).all(|(a, b)| same(&desc_of(a), b))
        {
            return Ok(ours.clone());
        }
        let like = |d: &D3D12_RESOURCE_DESC| D3D12_RESOURCE_DESC { Alignment: 0, Flags: d.Flags & D3D12_RESOURCE_FLAG_ALLOW_DEPTH_STENCIL, ..*d };
        let new = [
            make_resource(&self.device, &like(&theirs[0]), REST_STATE, "the depth before")?,
            make_resource(&self.device, &like(&theirs[1]), REST_STATE, "the motion vectors before")?,
        ];
        self.retired.extend(self.history.inputs.replace(new.clone()).map(|old| (self.calls, old)));
        self.history.valid = false;
        Ok(new)
    }
}

#[cfg(test)]
#[path = "generator_tests.rs"]
mod tests;
