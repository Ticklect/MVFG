# MVFG

Frame generation for Direct3D 12 programs, from the game's own motion vectors and depth.

You give it each frame a game renders, with its depth, motion vectors and camera, and the moments you want pictures for.
It writes compute work into your command list that makes those pictures. It is a small Rust library with one HLSL
shader. It runs on ordinary compute shaders: no machine learning, no vendor library, no optical flow.

It is the frame generator of [LumeGX-RDNA1](https://github.com/gabztoo/LumeGX-RDNA1) 1.0.17 with the changes of
[pull request 408](https://github.com/gabztoo/LumeGX-RDNA1/pull/408) there, taken out so that other programs can use it. It began in ps5-mvfg and came to LumeGX through Larp-Navi: see [Origin](#origin).

## Who made this

Hi, I'm Ticklect. I didn't start MVFG, but I've put a lot of work into it.

Swordpdf made the original for the PS5, Yve brought it to PC, and SonicRaT added it to LumeGX. I picked it up there, and the
biggest reason was the people who use LumeGX: I wanted it to look better for them. Around 80% of the lines in LumeGX's
version of the shader are now mine.

Most of that time went into playing, recording clips, finding what looked wrong and fixing it, over and over:

- a lot less ghosting when you drive fast or turn quickly
- less flicker, and fewer black specks on roads and around trees
- the picture holds together better in fast flicks and hard turns
- rates in small steps, like 1.2x or 2.5x, and Auto, which aims for the frame rate you pick

It isn't perfect, and the [limits](#limits) say what still goes wrong. SonicRaT and gabztoo worked on it in LumeGX too, and
everyone is credited under [Origin](#origin).

-----------------------------------------------------------------------------------------------------------------------------

Everything from now on is by a LLM

## How it works

Call the frame before A and the new one B. For each picture asked for, at a moment `t` between 0 (A) and 1 (B):

1. B's motion vectors are widened to the nearest depth around them, so that edges move with what is in front.
2. B's points are carried to where they are at `t`; the nearest one wins a place. Where the camera is known, points only A
   shows are carried there too, and the camera moves on an arc, not a straight line.
3. The gaps that leaves are filled from a pyramid of coarser motion, the farthest first: what comes out from behind an
   object belongs to the background.
4. Each pixel is taken from A and B where both show it, and from the one that does where only one does. What the motion
   vectors do not describe (text, an interface, shadows fixed to the screen) is found and left in place.
5. The few pixels that need more work get it in a pass of their own.

## What it needs

| Input | |
|---|---|
| Picture | `RGBA8`, `BGRA8` or `RGB10A2` UNORM as shown, or `RGBA16F` linear HDR (scRGB). Best without the interface. |
| Picture with the interface | Optional. If given, the interface is put over the generated pictures, unmoved. |
| Depth | Inverted or not. It may be smaller than the picture, as with an upscaler. |
| Motion vectors | From a point of this frame to where it was in the frame before. Any scale. |
| Jitter, near and far plane | As the depth and motion vectors were drawn with. The far plane may be infinite. |
| Camera | Optional, but the pictures are clearly worse without it. Made from two view-projection matrices. |
| Black bars | Optional: the number of rows covered at the top and bottom in cutscenes. |
| Reset | Set it on a cut. |

The graphics card must support typed UAV loads of `R16G16B16A16_FLOAT` (`FrameGenerator::new` checks this).

## Use

```rust,no_run
use mvfg::{Camera, Config, Frame, FrameGenerator, Output, Pacer, Rate};
use windows::Win32::Graphics::{Direct3D12::*, Dxgi::Common::*};

struct FromTheGame<'a> {
    color: &'a ID3D12Resource,
    depth: &'a ID3D12Resource,
    motion: &'a ID3D12Resource,
    jitter: [f32; 2],
    /// World to clip space, row vectors, without jitter: this frame's and the last one's.
    view_projection: [[[f32; 4]; 4]; 2],
    cut: bool,
    since_last_frame: std::time::Duration,
}

// Once. The driver compiles 13 shaders here, so do it while loading.
fn make(device: &ID3D12Device) -> Result<(FrameGenerator, Pacer), mvfg::Error> {
    let config = Config { size: [2560, 1440], format: DXGI_FORMAT_R8G8B8A8_UNORM, max_render_size: [1706, 960] };
    Ok((FrameGenerator::new(device, config)?, Pacer::new()))
}

// For every frame of the game.
fn generate(
    generator: &mut FrameGenerator,
    pacer: &mut Pacer,
    list: &ID3D12GraphicsCommandList,
    game: &FromTheGame,
    textures: &[ID3D12Resource], // like the picture, but with unordered access
) -> Result<(), mvfg::Error> {
    let frame = Frame {
        color: game.color,
        color_with_ui: None,
        depth: game.depth,
        motion: game.motion,
        render_size: [1706, 960],
        motion_size: [1706, 960],
        motion_scale: [1.0, 1.0], // already in pixels
        jitter: game.jitter,
        near: 0.1,
        far: f32::INFINITY,
        depth_inverted: true,
        camera: Camera::from_view_projection(&game.view_projection[0], &game.view_projection[1]),
        color_is_without_ui: false,
        letterbox_rows: 0,
        reset: game.cut,
    };
    // 2.5 pictures to each of the game's. `Rate::PerSecond(60)` aims at a number of pictures a second.
    let moments = pacer.next(Rate::Tenths(25), game.since_last_frame);
    let outputs: Vec<Output> =
        moments.generated().iter().zip(textures).map(|(&time, texture)| Output { texture, time }).collect();
    // The inputs are in NON_PIXEL_SHADER_RESOURCE, the outputs in UNORDERED_ACCESS.
    unsafe { generator.record(list, &frame, &outputs) }
    // Then run the list, and show the outputs in order; after them the game's own frame
    // if `moments.shows_real_frame()`.
}
```

`Pacer` only says which moments to generate, and is separate from the shaders: you can leave it out and pass your own
times. `cargo doc --open` has the full rules for states, lifetimes and the number of command lists under way.

**Presenting is not included.** Showing the pictures evenly, each at its time, is up to your program, and matters as much
as the pictures themselves.

## Build and run the example

You need 64-bit Windows and Rust 1.88 or newer with the MSVC toolchain. `build.rs` compiles the shader with
`d3dcompiler_47.dll`, which is part of Windows, so DXC and an SDK shader compiler are not needed.

```text
cargo run --release --example moving_scene
cargo run --release --example moving_scene -- 1920x1080
cargo run --release --example moving_scene -- --software      (no graphics card needed, but see below)
```

It draws a small moving scene, generates the picture halfway between frames, and compares it with the true picture of that
moment. The real frames, the generated one, the true one and the difference are written as PNG files into `out`.

```text
cargo test                                    (on the graphics card)
MVFG_TEST_ON=software cargo test              (on Windows' software adapter, WARP; see below)
MVFG_D3D_DEBUG=1 cargo test                   (with Direct3D's debug layer; needs "Graphics Tools")
```

These two are environment variables; in PowerShell write `$env:MVFG_TEST_ON = "software"` first.

**WARP is not dependable with this version.** One of the shaders has grown so large that WARP may take many minutes over it,
or not finish. Use a graphics card.

## Measured

On a Radeon RX 5700 XT (Windows 11), with the example's scene and depth and motion at two thirds of the picture's size:

| Picture | GPU time for one generated picture | Mean difference from the true picture (of 255) | Two frames blended, for comparison |
|---|---|---|---|
| 1280x720 | 2.4 ms | 0.27 to 0.30 | 3.57 to 3.77 |
| 1920x1080 | 4.7 ms | 0.22 to 0.23 | 3.63 to 3.84 |
| 2560x1440 | 7.9 ms | 0.20 | 3.65 to 3.86 |

The time is the median of 7 frames, at 2x. The scene is simple and its motion vectors are exact, so **this error figure says
that the library works, not how good it looks in a game**.

The pictures are the same as those of LumeGX with pull request 408, byte for byte, in 15 of 16 cases of 6 frames each (2x and
4x, fast motion, hard turns, no camera, interface, black bars, 10 bit, HDR), on the RX 5700 XT. In the other one, fast motion
with noise added to everything, about 50 of 25 million bytes may change from run to run, in LumeGX's as in this one.
`tools/compare-with-lumegx` repeats that check if you have LumeGX's source.

## Cards it has run on

**In LumeGX, on real players' PCs.** These numbers are for the version in LumeGX 1.0.17 (released
29 December 2026), the one before the changes of pull request 408, which have been played with on an RX 5700 XT. Logs that players chose to share on its first day show it running on 110 PCs for
about 100 hours of play, each for a minute or more. Older versions ran on many more, and are not counted here.

| Cards | PCs |
|---|---|
| Radeon RX 5000 (RDNA 1): RX 5500, 5500 XT, 5600 XT, 5700, 5700 XT | 96 |
| Radeon RX 6000: RX 6500 XT, 6600, 6650 XT, 6700 XT, 6900 XT | 6 |
| NVIDIA: GTX 1050 Ti, 1060, 1080, 1650 SUPER, 1650 Ti, RTX 3070, 5070 Ti | 7 |
| Not named | 1 |

That shows where it runs, not how good each of them found the picture. No Intel card is among them.

**As this library on its own**, it has been run on an RX 5700 XT, with the example and the tests, and not yet
inside a game.

## Limits

- It was tuned by eye on one open-world game seen in third person. Some rules expect a player near the middle of the
  picture and roads on the ground. Other games may need other numbers.
- Faults seen in that game: specks in trees and other fine foliage, dark wedges on some edges of moving things, and flicker
  in some cutscenes.
- What neither frame shows has to be guessed. The faster the motion and the lower the game's frame rate, the more of it there is.
- Reflections, transparent things, smoke and particles usually have no motion vectors of their own, and may lag or smear.
- LumeGX's handling of the view through a rifle scope is left out, as it depends on that game.
- Generated frames add latency: a frame has to wait until the pictures before it have been shown.
- Direct command lists on one queue only. No Vulkan, no C interface.

## Origin

This code is the work of several projects. Oldest first:

1. **[ps5-mvfg](https://github.com/Swordpdf/ps5-fgng/tree/v0.9)** (now ps5-fgng) by **Swordpdf** and contributors: the original
   generator, [`native/m3b3/mvfg.comp`](https://github.com/Swordpdf/ps5-fgng/blob/v0.9/native/m3b3/mvfg.comp), first published
   on 2026-11-29. The order of the passes, the scatter by depth, the pyramid and the first rules for choosing between the
   two frames come from there. Rules that follow work by **emoose** (thin things in front of the sky) and by **bsk193** and
   **holdmysocks** (places hidden in one frame) can be recognised here too.
2. **[Larp-Navi](https://github.com/kazin1898/Larp-Navi)** by kazin1898 and contributors: ported to HLSL and Direct3D 12, and
   extended, by **Yve** (GitHub: Omnicrash) in
   [commit 8f9b63f](https://github.com/kazin1898/Larp-Navi/commit/8f9b63f9fe2ff27cde999b088d75d50dd7e568cf). That
   file's header said: "Ported from the PS5 frame generator of the same title (ps5-mvfg fork, native/m3b3/mvfg.comp); the
   rules and their numbers were tuned there against real frames." Which fork that was is not known to us.
3. **[LumeGX-RDNA1](https://github.com/gabztoo/LumeGX-RDNA1)** by its contributors: brought in by **SonicRaT**
   ([commit a4895b0](https://github.com/gabztoo/LumeGX-RDNA1/commit/a4895b0a49a8621d9f9f610968fa7d5641a1cc8c)), then largely
   rewritten and extended by **Ticklect** and **SonicRaT**, with work by **gabztoo**. The rate logic was written there.

This library was taken from LumeGX 1.0.17,
[commit 36f05f5](https://github.com/gabztoo/LumeGX-RDNA1/commit/36f05f5cc0b5e08b2a1464f3119eda99ac70a251), and has the changes
of [pull request 408](https://github.com/gabztoo/LumeGX-RDNA1/pull/408) by Ticklect. New here are the
interface around it, the synthetic scene, the example and most of the tests.

ps5-mvfg describes its generator as its own design that borrows ideas from AMD's FSR 3 (widening motion, a mask for hidden
places, filling gaps). We found no code of AMD, NVIDIA or Sony, or of any game, in the files here.

## Licence

GPL-3.0-or-later: see [LICENSE](LICENSE). LumeGX's part has additional terms under section 7 of that licence, which you
must keep: see [NOTICE](NOTICE). A program that includes this library must be passed on under the GPL as well.

The code belongs to all of the authors above, so it cannot be offered under other terms unless every one of them agrees.

This project is not affiliated with or endorsed by any game's developer or publisher, or by any maker of graphics cards or
consoles. It contains no game files.
