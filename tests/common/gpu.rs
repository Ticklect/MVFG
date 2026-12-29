// SPDX-License-Identifier: GPL-3.0-or-later
//! As little of Direct3D 12 as it takes to put textures on a card, run a list and read a texture back.

use std::mem::ManuallyDrop;

use windows::Win32::Graphics::Direct3D::D3D_FEATURE_LEVEL_12_0;
use windows::Win32::Graphics::Direct3D12::*;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::{CreateDXGIFactory1, IDXGIAdapter1, IDXGIFactory4};
use windows::Win32::System::Threading::{CreateEventW, INFINITE, WaitForSingleObject};
use windows::core::Interface;

/// Tests on the software adapter take turns: with several at once WARP ends the process with an access violation.
static SOFTWARE: std::sync::Mutex<()> = std::sync::Mutex::new(());

pub struct Gpu {
    pub device: ID3D12Device,
    pub name: String,
    queue: ID3D12CommandQueue,
    fence: ID3D12Fence,
    done: std::cell::Cell<u64>,
    messages: Option<ID3D12InfoQueue>,
    // Last, so that it is let go after everything else here.
    _turn: Option<std::sync::MutexGuard<'static, ()>>,
}

pub fn transition(r: &ID3D12Resource, before: D3D12_RESOURCE_STATES, after: D3D12_RESOURCE_STATES) -> D3D12_RESOURCE_BARRIER {
    D3D12_RESOURCE_BARRIER {
        Type: D3D12_RESOURCE_BARRIER_TYPE_TRANSITION,
        Flags: D3D12_RESOURCE_BARRIER_FLAG_NONE,
        Anonymous: D3D12_RESOURCE_BARRIER_0 {
            Transition: ManuallyDrop::new(D3D12_RESOURCE_TRANSITION_BARRIER {
                // SAFETY: a borrowed pointer; the barrier never releases it.
                pResource: unsafe { std::mem::transmute_copy(r) },
                Subresource: D3D12_RESOURCE_BARRIER_ALL_SUBRESOURCES,
                StateBefore: before,
                StateAfter: after,
            }),
        },
    }
}

fn texel(format: DXGI_FORMAT) -> u32 {
    match format {
        DXGI_FORMAT_R16G16B16A16_FLOAT | DXGI_FORMAT_R32G32_FLOAT => 8,
        _ => 4,
    }
}

impl Gpu {
    /// The first graphics card, or Windows' software one (WARP). With MVFG_D3D_DEBUG=1 the debug layer is on.
    pub fn new(software: bool) -> Gpu {
        let turn = software.then(|| SOFTWARE.lock().unwrap_or_else(|e| e.into_inner()));
        // SAFETY: plain creation.
        unsafe {
            let debug = std::env::var_os("MVFG_D3D_DEBUG").is_some();
            if debug {
                let mut layer: Option<ID3D12Debug> = None;
                D3D12GetDebugInterface(&mut layer).expect("the debug layer (Windows' optional feature \"Graphics Tools\")");
                layer.unwrap().EnableDebugLayer();
            }
            let factory: IDXGIFactory4 = CreateDXGIFactory1().expect("DXGI");
            let adapter: IDXGIAdapter1 = if software { factory.EnumWarpAdapter() } else { factory.EnumAdapters1(0) }.expect("an adapter");
            let mut device: Option<ID3D12Device> = None;
            D3D12CreateDevice(&adapter, D3D_FEATURE_LEVEL_12_0, &mut device).expect("a Direct3D 12 device");
            let device = device.unwrap();
            let name = String::from_utf16_lossy(&adapter.GetDesc1().unwrap().Description).trim_end_matches('\0').to_owned();
            let queue = device.CreateCommandQueue(&D3D12_COMMAND_QUEUE_DESC::default()).expect("a queue");
            let fence = device.CreateFence(0, D3D12_FENCE_FLAG_NONE).expect("a fence");
            let messages = if debug { device.cast().ok() } else { None };
            Gpu { device, name, queue, fence, done: std::cell::Cell::new(0), messages, _turn: turn }
        }
    }

    /// Runs what `write` writes into a list, waits for it, and gives the milliseconds it took the card.
    pub fn run(&self, write: impl FnOnce(&ID3D12GraphicsCommandList)) -> f64 {
        let kind = D3D12_COMMAND_LIST_TYPE_DIRECT;
        // SAFETY: a list written, closed, run and waited for before anything of it is let go.
        unsafe {
            let allocator: ID3D12CommandAllocator = self.device.CreateCommandAllocator(kind).unwrap();
            let list: ID3D12GraphicsCommandList = self.device.CreateCommandList(0, kind, &allocator, None).unwrap();
            let mut clock: Option<ID3D12QueryHeap> = None;
            let desc = D3D12_QUERY_HEAP_DESC { Type: D3D12_QUERY_HEAP_TYPE_TIMESTAMP, Count: 2, NodeMask: 0 };
            self.device.CreateQueryHeap(&desc, &mut clock).unwrap();
            let clock = clock.unwrap();
            let ticks = self.buffer(D3D12_HEAP_TYPE_READBACK, 16);
            list.EndQuery(&clock, D3D12_QUERY_TYPE_TIMESTAMP, 0);
            write(&list);
            list.EndQuery(&clock, D3D12_QUERY_TYPE_TIMESTAMP, 1);
            list.ResolveQueryData(&clock, D3D12_QUERY_TYPE_TIMESTAMP, 0, 2, &ticks, 0);
            list.Close().expect("the list");
            self.queue.ExecuteCommandLists(&[Some(list.cast().unwrap())]);
            let value = self.done.get() + 1;
            self.done.set(value);
            self.queue.Signal(&self.fence, value).unwrap();
            let event = CreateEventW(None, false, false, None).unwrap();
            self.fence.SetEventOnCompletion(value, event).unwrap();
            WaitForSingleObject(event, INFINITE);
            windows::Win32::Foundation::CloseHandle(event).unwrap();
            self.device.GetDeviceRemovedReason().expect("the device was lost");
            let t = self.read(&ticks, 16);
            let at = |i: usize| u64::from_le_bytes(t[i..i + 8].try_into().unwrap());
            at(8).wrapping_sub(at(0)) as f64 * 1e3 / self.queue.GetTimestampFrequency().unwrap() as f64
        }
    }

    /// What the debug layer found wrong.
    pub fn complaints(&self) -> Vec<String> {
        let Some(queue) = &self.messages else { return Vec::new() };
        // SAFETY: each message is read into a buffer of the size asked for.
        unsafe {
            (0..queue.GetNumStoredMessages())
                .filter_map(|i| {
                    let mut size = 0;
                    queue.GetMessage(i, None, &mut size).ok()?;
                    let mut data = vec![0u64; size.div_ceil(8)];
                    let message = data.as_mut_ptr().cast::<D3D12_MESSAGE>();
                    queue.GetMessage(i, Some(message), &mut size).ok()?;
                    let m = &*message;
                    let text = std::slice::from_raw_parts(m.pDescription, m.DescriptionByteLength);
                    (m.Severity.0 <= D3D12_MESSAGE_SEVERITY_WARNING.0).then(|| String::from_utf8_lossy(text).into_owned())
                })
                .collect()
        }
    }

    fn committed(&self, kind: D3D12_HEAP_TYPE, desc: &D3D12_RESOURCE_DESC, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let heap = D3D12_HEAP_PROPERTIES { Type: kind, ..Default::default() };
        let mut made: Option<ID3D12Resource> = None;
        // SAFETY: plain creation.
        unsafe { self.device.CreateCommittedResource(&heap, D3D12_HEAP_FLAG_NONE, desc, state, None, &mut made) }.expect("a resource");
        made.unwrap()
    }

    fn buffer(&self, kind: D3D12_HEAP_TYPE, size: u64) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_BUFFER,
            Width: size,
            Height: 1,
            DepthOrArraySize: 1,
            MipLevels: 1,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Layout: D3D12_TEXTURE_LAYOUT_ROW_MAJOR,
            ..Default::default()
        };
        let state = if kind == D3D12_HEAP_TYPE_UPLOAD { D3D12_RESOURCE_STATE_GENERIC_READ } else { D3D12_RESOURCE_STATE_COPY_DEST };
        self.committed(kind, &desc, state)
    }

    fn read(&self, buffer: &ID3D12Resource, size: usize) -> Vec<u8> {
        // SAFETY: a readback buffer of at least `size` bytes, whose copy is done.
        unsafe {
            let mut p = std::ptr::null_mut();
            buffer.Map(0, None, Some(&mut p)).unwrap();
            let bytes = std::slice::from_raw_parts(p.cast::<u8>(), size).to_vec();
            buffer.Unmap(0, None);
            bytes
        }
    }

    pub fn texture(&self, size: [u32; 2], format: DXGI_FORMAT, state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let desc = D3D12_RESOURCE_DESC {
            Dimension: D3D12_RESOURCE_DIMENSION_TEXTURE2D,
            Width: u64::from(size[0]),
            Height: size[1],
            DepthOrArraySize: 1,
            MipLevels: 1,
            Format: format,
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            Flags: D3D12_RESOURCE_FLAG_ALLOW_UNORDERED_ACCESS,
            ..Default::default()
        };
        self.committed(D3D12_HEAP_TYPE_DEFAULT, &desc, state)
    }

    /// A place to generate into.
    pub fn output(&self, size: [u32; 2], format: DXGI_FORMAT) -> ID3D12Resource {
        self.texture(size, format, D3D12_RESOURCE_STATE_UNORDERED_ACCESS)
    }

    /// Copies between a texture and a buffer of its rows.
    fn copy(&self, list: &ID3D12GraphicsCommandList, texture: &ID3D12Resource, rows: &ID3D12Resource, up: bool) {
        // SAFETY: live resources; the references cloned are let go once.
        unsafe {
            let desc = texture.GetDesc();
            let mut foot = D3D12_PLACED_SUBRESOURCE_FOOTPRINT::default();
            self.device.GetCopyableFootprints(&desc, 0, 1, 0, Some(&mut foot), None, None, None);
            let mut t = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(texture.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_SUBRESOURCE_INDEX,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { SubresourceIndex: 0 },
            };
            let mut b = D3D12_TEXTURE_COPY_LOCATION {
                pResource: ManuallyDrop::new(Some(rows.clone())),
                Type: D3D12_TEXTURE_COPY_TYPE_PLACED_FOOTPRINT,
                Anonymous: D3D12_TEXTURE_COPY_LOCATION_0 { PlacedFootprint: foot },
            };
            let (to, from) = if up { (&t, &b) } else { (&b, &t) };
            list.CopyTextureRegion(to, 0, 0, 0, from, None);
            ManuallyDrop::drop(&mut t.pResource);
            ManuallyDrop::drop(&mut b.pResource);
        }
    }

    /// A texture with this in it, left in `state`.
    pub fn upload(&self, size: [u32; 2], format: DXGI_FORMAT, data: &[u8], state: D3D12_RESOURCE_STATES) -> ID3D12Resource {
        let row = (size[0] * texel(format)) as usize;
        assert_eq!(data.len(), row * size[1] as usize);
        let pitch = row.next_multiple_of(256);
        let rows = self.buffer(D3D12_HEAP_TYPE_UPLOAD, (pitch * size[1] as usize) as u64);
        // SAFETY: a mapped upload buffer of `size[1]` rows of `pitch` bytes.
        unsafe {
            let mut p = std::ptr::null_mut();
            rows.Map(0, None, Some(&mut p)).unwrap();
            for (y, from) in data.chunks_exact(row).enumerate() {
                std::ptr::copy_nonoverlapping(from.as_ptr(), p.cast::<u8>().add(y * pitch), row);
            }
            rows.Unmap(0, None);
        }
        let texture = self.texture(size, format, D3D12_RESOURCE_STATE_COPY_DEST);
        self.run(|list| {
            self.copy(list, &texture, &rows, true);
            // SAFETY: an open list.
            unsafe { list.ResourceBarrier(&[transition(&texture, D3D12_RESOURCE_STATE_COPY_DEST, state)]) };
        });
        texture
    }

    /// What is in an output.
    pub fn download(&self, texture: &ID3D12Resource) -> Vec<u8> {
        // SAFETY: a live texture.
        let desc = unsafe { texture.GetDesc() };
        let row = desc.Width as usize * texel(desc.Format) as usize;
        let pitch = row.next_multiple_of(256);
        let rows = self.buffer(D3D12_HEAP_TYPE_READBACK, (pitch * desc.Height as usize) as u64);
        let (uav, source) = (D3D12_RESOURCE_STATE_UNORDERED_ACCESS, D3D12_RESOURCE_STATE_COPY_SOURCE);
        self.run(|list| {
            // SAFETY: an open list.
            unsafe { list.ResourceBarrier(&[transition(texture, uav, source)]) };
            self.copy(list, texture, &rows, false);
            // SAFETY: as above.
            unsafe { list.ResourceBarrier(&[transition(texture, source, uav)]) };
        });
        self.read(&rows, pitch * desc.Height as usize).chunks_exact(pitch).flat_map(|r| &r[..row]).copied().collect()
    }
}
