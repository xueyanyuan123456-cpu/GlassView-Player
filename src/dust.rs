//! Optional "dust" effect for the right-click menu and settings:
//! close dissolves into drifting particles, open plays the same
//! motion in reverse so particles fly back and assemble the panel
//! (build-new 23).
//!
//! Runs on its own thread with its own D3D11 device and a click-through
//! overlay window, so it never touches the player's render context. Close
//! copies the panel pixels from the screen right before it is hidden;
//! open receives offscreen-rendered panel pixels (transparent corners,
//! no video background) from the caller.

use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{channel, Receiver, Sender};
use std::sync::Arc;
use std::time::{Duration, Instant};

use windows::core::{s, w, Interface};
use windows::Win32::Foundation::{COLORREF, HMODULE, HWND};
use windows::Win32::Graphics::Direct3D::Fxc::D3DCompile;
use windows::Win32::Graphics::Direct3D::*;
use windows::Win32::Graphics::Direct3D11::*;
use windows::Win32::Graphics::DirectComposition::*;
use windows::Win32::Graphics::Dwm::DwmFlush;
use windows::Win32::Graphics::Dxgi::Common::*;
use windows::Win32::Graphics::Dxgi::*;
use windows::Win32::Graphics::Gdi::*;
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::System::Threading::GetCurrentProcessId;
use windows::Win32::UI::WindowsAndMessaging::*;

const HLSL: &str = include_str!("dust.hlsl");
/// Build-new 20 total duration; other durations scale the
/// sweep delay and per-particle motion proportionally.
const BASE_DURATION: f32 = 0.55;
const MAX_PARTICLES: f32 = 120_000.0;

/// build-new 27: static pixels (build-new 25) or shared
/// textures written by the main renderer and opened on this
/// overlay's OWN device (isolation: a particle fault cannot
/// remove the player's GPU device like build-new 26 did).
enum Source {
    Static(Vec<u8>),
    Live { handles: [usize; 2], published: Arc<AtomicUsize> },
}

struct Job {
    source: Source,
    rect: (i32, i32, i32, i32),
    scale: f32,
    radius: f32,
    duration: f32,
    /// false = dissolve (close), true = assemble (open, reverse).
    reverse: bool,
    generation: u64,
    shown: Sender<bool>,
}

pub struct Dust {
    jobs: Sender<Job>,
    generation: Arc<AtomicU64>,
}

impl Dust {
    pub fn start(log: std::path::PathBuf) -> Self {
        let (jobs, inbox) = channel::<Job>();
        let generation = Arc::new(AtomicU64::new(0));
        let current = generation.clone();
        let _ = std::thread::Builder::new()
            .name("glassview-dust".into())
            .spawn(move || worker(inbox, current, log));
        Self { jobs, generation }
    }

    /// Stop whatever is on screen.
    pub fn cancel(&self) {
        self.generation.fetch_add(1, Ordering::SeqCst);
    }

    /// Capture the screen rect and start the effect. Returns true once
    /// the first frame covers it, so the caller can hide the real panel
    /// without a gap. False: fall back to the normal fade.
    pub fn play(&self, rect: (i32, i32, i32, i32), scale: f32, radius: f32, duration: f32) -> bool {
        let Some(pixels) = capture(rect) else { return false };
        self.submit(Source::Static(pixels), rect, scale, radius, duration, false)
    }

    /// Assemble (open) from a screen capture of the rect
    /// (build-new 24 fallback when offscreen readback fails:
    /// caller shows the panel for one frame, captures, hides).
    /// Corner mask cuts the background; glass translucency
    /// carries frozen backdrop pixels like the close path.
    pub fn play_reverse(&self, rect: (i32, i32, i32, i32), scale: f32,
                        radius: f32, duration: f32) -> bool {
        let Some(pixels) = capture(rect) else { return false };
        self.submit(Source::Static(pixels), rect, scale, radius, duration, true)
    }

    /// Assemble (open): caller supplies premultiplied BGRA panel
    /// pixels rendered offscreen, sized exactly to `rect`.
    /// Returns true once the first frame is on screen.
    pub fn play_pixels(&self, pixels: Vec<u8>, rect: (i32, i32, i32, i32),
                       scale: f32, radius: f32, duration: f32) -> bool {
        let (_, _, w, h) = rect;
        if w < 1 || h < 1 || pixels.len() != (w * h * 4) as usize {
            return false;
        }
        self.submit(Source::Static(pixels), rect, scale, radius, duration, true)
    }


    /// Shared-texture job. Takes ownership of both NT
    /// handles (closed here after opening, or on failure).
    /// False = caller falls back to static capture.
    pub fn play_live(&self, handles: [usize; 2],
                     published: Arc<AtomicUsize>,
                     rect: (i32, i32, i32, i32),
                     scale: f32, radius: f32, duration: f32,
                     reverse: bool) -> bool {
        let (_, _, w, h) = rect;
        if w < 1 || h < 1 {
            close_handles(handles);
            return false;
        }
        self.submit(Source::Live { handles, published },
                    rect, scale, radius, duration, reverse)
    }

    fn submit(&self, source: Source, rect: (i32, i32, i32, i32),
              scale: f32, radius: f32, duration: f32, reverse: bool) -> bool {
        let duration = if duration.is_finite() {
            duration.clamp(0.3, 2.0)
        } else {
            BASE_DURATION
        };
        let generation = self.generation.fetch_add(1, Ordering::SeqCst) + 1;
        let (shown, wait) = channel();
        if let Err(e) = self.jobs.send(Job {
            source, rect, scale, radius, duration, reverse, generation, shown,
        }) {
            if let Source::Live { handles, .. } = e.0.source {
                close_handles(handles);
            }
            return false;
        }
        let ok = wait.recv_timeout(Duration::from_millis(150)) == Ok(true);
        if !ok {
            self.cancel();
        }
        ok
    }
}

fn close_handles(handles: [usize; 2]) {
    for h in handles {
        unsafe {
            let _ = windows::Win32::Foundation::CloseHandle(
                windows::Win32::Foundation::HANDLE(h as *mut _));
        }
    }
}

fn capture((x, y, w, h): (i32, i32, i32, i32)) -> Option<Vec<u8>> {
    if w < 1 || h < 1 {
        return None;
    }
    unsafe {
        let screen = GetDC(None);
        let mem = CreateCompatibleDC(Some(screen));
        let info = BITMAPINFO {
            bmiHeader: BITMAPINFOHEADER {
                biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32,
                biWidth: w,
                biHeight: -h, // top row first
                biPlanes: 1,
                biBitCount: 32,
                ..Default::default()
            },
            ..Default::default()
        };
        let mut bits = std::ptr::null_mut();
        let mut out = None;
        if let Ok(bmp) = CreateDIBSection(Some(screen), &info, DIB_RGB_COLORS, &mut bits, None, 0) {
            let old = SelectObject(mem, bmp.into());
            if BitBlt(mem, 0, 0, w, h, Some(screen), x, y, SRCCOPY | CAPTUREBLT).is_ok() {
                let _ = GdiFlush();
                let mut pixels =
                    std::slice::from_raw_parts(bits as *const u8, (w * h * 4) as usize).to_vec();
                // GDI leaves alpha undefined; the shader now
                // multiplies by texture alpha (assemble pixels
                // carry real premultiplied alpha), so pin the
                // screenshot opaque and let the corner mask cut.
                for a in pixels.iter_mut().skip(3).step_by(4) {
                    *a = 255;
                }
                out = Some(pixels);
            }
            SelectObject(mem, old);
            let _ = DeleteObject(bmp.into());
        }
        let _ = DeleteDC(mem);
        ReleaseDC(None, screen);
        out
    }
}

#[repr(C)]
struct Params {
    canvas: [f32; 2],
    origin: [f32; 2],
    size: [f32; 2],
    cell: f32,
    columns: f32,
    time: f32,
    scale: f32,
    radius: f32,
    duration: f32,
    // build-new 23: 1 = assemble (reverse playback).
    reverse: f32,
    _pad: [f32; 3],
}

struct Gpu {
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    factory: IDXGIFactory2,
    dcomp: IDCompositionDevice,
    vs: ID3D11VertexShader,
    ps: ID3D11PixelShader,
    sampler: ID3D11SamplerState,
    blend: ID3D11BlendState,
    constants: ID3D11Buffer,
}

fn compile(entry: windows::core::PCSTR, target: windows::core::PCSTR) -> Option<Vec<u8>> {
    let mut code = None;
    unsafe {
        D3DCompile(HLSL.as_ptr() as *const _, HLSL.len(), None, None, None,
            entry, target, 0, 0, &mut code, None).ok()?;
        let code = code?;
        Some(std::slice::from_raw_parts(code.GetBufferPointer() as *const u8,
            code.GetBufferSize()).to_vec())
    }
}

impl Gpu {
    fn new() -> Option<Self> {
        unsafe {
            let (mut device, mut context) = (None, None);
            D3D11CreateDevice(None, D3D_DRIVER_TYPE_HARDWARE, HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT, None, D3D11_SDK_VERSION,
                Some(&mut device), None, Some(&mut context)).ok()?;
            let device: ID3D11Device = device?;
            let dxgi: IDXGIDevice = device.cast().ok()?;
            let factory: IDXGIFactory2 = dxgi.GetAdapter().ok()?.GetParent().ok()?;
            let dcomp: IDCompositionDevice = DCompositionCreateDevice(&dxgi).ok()?;
            let (mut vs, mut ps) = (None, None);
            device.CreateVertexShader(&compile(s!("VSMain"), s!("vs_4_0"))?, None, Some(&mut vs)).ok()?;
            device.CreatePixelShader(&compile(s!("PSMain"), s!("ps_4_0"))?, None, Some(&mut ps)).ok()?;
            let mut sampler = None;
            device.CreateSamplerState(&D3D11_SAMPLER_DESC {
                Filter: D3D11_FILTER_MIN_MAG_MIP_LINEAR,
                AddressU: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressV: D3D11_TEXTURE_ADDRESS_CLAMP,
                AddressW: D3D11_TEXTURE_ADDRESS_CLAMP,
                ComparisonFunc: D3D11_COMPARISON_NEVER,
                MaxLOD: f32::MAX,
                ..Default::default()
            }, Some(&mut sampler)).ok()?;
            let mut desc = D3D11_BLEND_DESC::default();
            desc.RenderTarget[0] = D3D11_RENDER_TARGET_BLEND_DESC {
                BlendEnable: true.into(),
                SrcBlend: D3D11_BLEND_ONE,
                DestBlend: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOp: D3D11_BLEND_OP_ADD,
                SrcBlendAlpha: D3D11_BLEND_ONE,
                DestBlendAlpha: D3D11_BLEND_INV_SRC_ALPHA,
                BlendOpAlpha: D3D11_BLEND_OP_ADD,
                RenderTargetWriteMask: D3D11_COLOR_WRITE_ENABLE_ALL.0 as u8,
            };
            let mut blend = None;
            device.CreateBlendState(&desc, Some(&mut blend)).ok()?;
            let mut constants = None;
            device.CreateBuffer(&D3D11_BUFFER_DESC {
                ByteWidth: std::mem::size_of::<Params>() as u32,
                Usage: D3D11_USAGE_DEFAULT,
                BindFlags: D3D11_BIND_CONSTANT_BUFFER.0 as u32,
                ..Default::default()
            }, None, Some(&mut constants)).ok()?;
            Some(Self {
                device, context: context?, factory, dcomp,
                vs: vs?, ps: ps?, sampler: sampler?, blend: blend?, constants: constants?,
            })
        }
    }

    fn run(&self, hwnd: HWND, job: &Job, canvas: (u32, u32), margin: i32,
           current: &AtomicU64) -> Option<()> {
        let (_, _, w, h) = job.rect;
        unsafe {
            let chain = self.factory.CreateSwapChainForComposition(&self.device,
                &DXGI_SWAP_CHAIN_DESC1 {
                    Width: canvas.0,
                    Height: canvas.1,
                    Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                    SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                    BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
                    BufferCount: 2,
                    SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
                    AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
                    ..Default::default()
                }, None).ok()?;
            let target = self.dcomp.CreateTargetForHwnd(hwnd, true).ok()?;
            let visual = self.dcomp.CreateVisual().ok()?;
            visual.SetContent(&chain).ok()?;
            target.SetRoot(&visual).ok()?;

            // Static: upload once. Live: open the writer's
            // shared textures on THIS device. Build-new 28:
            // never sample a shared slot directly. When a new
            // generation is published, copy it into a private
            // texture while holding the keyed mutex, flush the
            // copy, then release; sampling the private copy
            // cannot race the writer overwriting the slot
            // (build-new 27 flickered like a broken driver
            // because Present+ReleaseSync let the writer
            // rewrite a slot the GPU was still sampling).
            enum Views {
                Static(ID3D11ShaderResourceView),
                Live {
                    textures: [ID3D11Texture2D; 2],
                    mutexes: [IDXGIKeyedMutex; 2],
                    published: Arc<AtomicUsize>,
                    private_tex: ID3D11Texture2D,
                    private_view: ID3D11ShaderResourceView,
                    copied_generation: Option<usize>,
                },
            }
            let mut views = match &job.source {
                Source::Static(pixels) => {
                    let mut texture = None;
                    self.device.CreateTexture2D(&D3D11_TEXTURE2D_DESC {
                        Width: w as u32,
                        Height: h as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_IMMUTABLE,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    }, Some(&D3D11_SUBRESOURCE_DATA {
                        pSysMem: pixels.as_ptr() as *const _,
                        SysMemPitch: w as u32 * 4,
                        SysMemSlicePitch: 0,
                    }), Some(&mut texture)).ok()?;
                    let mut view = None;
                    self.device.CreateShaderResourceView(
                        &texture?, None, Some(&mut view)).ok()?;
                    Views::Static(view?)
                }
                Source::Live { handles, published } => {
                    let device1: ID3D11Device1 = self.device.cast().ok()?;
                    let mut opened = Vec::new();
                    for &h in handles {
                        let handle = windows::Win32::Foundation::HANDLE(h as *mut _);
                        let tex: std::result::Result<ID3D11Texture2D, _> =
                            device1.OpenSharedResource1(handle);
                        let _ = windows::Win32::Foundation::CloseHandle(handle);
                        let tex = tex.ok()?;
                        let mutex: IDXGIKeyedMutex = tex.cast().ok()?;
                        opened.push((tex, mutex));
                    }
                    let [(t0, m0), (t1, m1)] =
                        <[_; 2]>::try_from(opened).ok()?;
                    // Private copy target on this device; the
                    // shader only ever samples this texture.
                    let mut private_tex = None;
                    self.device.CreateTexture2D(&D3D11_TEXTURE2D_DESC {
                        Width: w as u32,
                        Height: h as u32,
                        MipLevels: 1,
                        ArraySize: 1,
                        Format: DXGI_FORMAT_B8G8R8A8_UNORM,
                        SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
                        Usage: D3D11_USAGE_DEFAULT,
                        BindFlags: D3D11_BIND_SHADER_RESOURCE.0 as u32,
                        ..Default::default()
                    }, None, Some(&mut private_tex)).ok()?;
                    let private_tex = private_tex?;
                    let mut private_view = None;
                    self.device.CreateShaderResourceView(
                        &private_tex, None, Some(&mut private_view)).ok()?;
                    Views::Live {
                        textures: [t0, t1], mutexes: [m0, m1],
                        published: published.clone(),
                        private_tex,
                        private_view: private_view?,
                        copied_generation: None,
                    }
                }
            };

            let cell = ((w * h) as f32 / MAX_PARTICLES).sqrt().ceil().max(2.0);
            let columns = (w as f32 / cell).ceil();
            let count = columns as u32 * (h as f32 / cell).ceil() as u32;
            let mut params = Params {
                canvas: [canvas.0 as f32, canvas.1 as f32],
                origin: [margin as f32; 2],
                size: [w as f32, h as f32],
                cell,
                columns,
                time: 0.0,
                scale: job.scale,
                radius: job.radius,
                duration: job.duration,
                reverse: if job.reverse { 1.0 } else { 0.0 },
                _pad: [0.0; 3],
            };
            let c = &self.context;
            let mut start: Option<Instant> = None;
            loop {
                let time = start.map_or(0.0, |s| s.elapsed().as_secs_f32());
                let mut pid = 0;
                GetWindowThreadProcessId(GetForegroundWindow(), Some(&mut pid));
                if current.load(Ordering::SeqCst) != job.generation
                    || time >= job.duration
                    || pid != GetCurrentProcessId() {
                    break;
                }
                // Live: copy only when the writer published a
                // new generation (12 ms cadence); between
                // publishes reuse the private texture, so the
                // 240 Hz loop does no extra GPU work. Busy
                // slot: keep the previous presented frame.
                if let Views::Live {
                    textures, mutexes, published,
                    private_tex, copied_generation, ..
                } = &mut views {
                    let generation = published.load(Ordering::Acquire);
                    if *copied_generation != Some(generation) {
                        let slot = generation % 2;
                        if mutexes[slot].AcquireSync(1, 4).is_err() {
                            if start.is_none() { return None; }
                            std::thread::sleep(Duration::from_millis(2));
                            continue;
                        }
                        // Copy + flush while holding the mutex:
                        // the keyed-mutex release then orders
                        // the writer's next overwrite after this
                        // copy on the GPU. Sampling below reads
                        // only the private texture, on this same
                        // context queue after the copy.
                        self.context.CopyResource(
                            &*private_tex, &textures[slot]);
                        self.context.Flush();
                        let _ = mutexes[slot].ReleaseSync(0);
                        *copied_generation = Some(generation);
                    }
                }
                params.time = time;
                c.UpdateSubresource(&self.constants, 0, None, &params as *const _ as *const _, 0, 0);
                let back: ID3D11Texture2D = chain.GetBuffer(0).ok()?;
                let mut rtv = None;
                self.device.CreateRenderTargetView(&back, None, Some(&mut rtv)).ok()?;
                let rtv = rtv?;
                c.ClearState();
                c.ClearRenderTargetView(&rtv, &[0.0; 4]);
                c.OMSetRenderTargets(Some(&[Some(rtv.clone())]), None);
                c.OMSetBlendState(&self.blend, None, u32::MAX);
                c.RSSetViewports(Some(&[D3D11_VIEWPORT {
                    Width: canvas.0 as f32,
                    Height: canvas.1 as f32,
                    MaxDepth: 1.0,
                    ..Default::default()
                }]));
                c.IASetPrimitiveTopology(D3D_PRIMITIVE_TOPOLOGY_TRIANGLELIST);
                c.VSSetShader(&self.vs, None);
                c.PSSetShader(&self.ps, None);
                c.VSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
                c.PSSetConstantBuffers(0, Some(&[Some(self.constants.clone())]));
                let view = match &views {
                    Views::Static(v) => v.clone(),
                    Views::Live { private_view, .. } =>
                        private_view.clone(),
                };
                c.PSSetShaderResources(0, Some(&[Some(view)]));
                c.PSSetSamplers(0, Some(&[Some(self.sampler.clone())]));
                c.Draw(count * 6, 0);
                // Present(1) paces this thread to the display.
                // No mutex is held here any more (build-new 28):
                // the shared slot was released right after the
                // private copy above.
                chain.Present(1, DXGI_PRESENT(0)).ok().ok()?;
                if start.is_none() {
                    self.dcomp.Commit().ok()?;
                    let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
                    let _ = DwmFlush();
                    let _ = job.shown.send(true);
                    start = Some(Instant::now());
                }
                let mut msg = MSG::default();
                while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                    DispatchMessageW(&msg);
                }
            }
            c.ClearState();
        }
        Some(())
    }
}

unsafe extern "system" fn proc(hwnd: HWND, msg: u32,
    wp: windows::Win32::Foundation::WPARAM, lp: windows::Win32::Foundation::LPARAM)
    -> windows::Win32::Foundation::LRESULT {
    DefWindowProcW(hwnd, msg, wp, lp)
}

fn worker(inbox: Receiver<Job>, current: Arc<AtomicU64>, log: std::path::PathBuf) {
    let class = w!("GlassViewDust");
    let instance = unsafe { GetModuleHandleW(None) }.map(|m| m.into()).unwrap_or_default();
    unsafe {
        RegisterClassW(&WNDCLASSW {
            lpfnWndProc: Some(proc),
            hInstance: instance,
            lpszClassName: class,
            ..Default::default()
        });
    }
    let mut gpu = None;
    while let Ok(job) = inbox.recv() {
        if gpu.is_none() {
            gpu = Gpu::new();
        }
        let Some(g) = gpu.as_ref() else {
            crate::glass::append_log(&log, "dust failed: no GPU device or shader");
            let _ = job.shown.send(false);
            continue;
        };
        let (x, y, w, h) = job.rect;
        let margin = (200.0 * job.scale) as i32;
        let canvas = ((w + margin * 2) as u32, (h + margin * 2) as u32);
        let window = unsafe {
            CreateWindowExW(
                WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOOLWINDOW | WS_EX_TOPMOST
                    | WS_EX_NOACTIVATE | WS_EX_NOREDIRECTIONBITMAP,
                class, w!(""), WS_POPUP,
                x - margin, y - margin, canvas.0 as i32, canvas.1 as i32,
                None, None, Some(instance), None,
            )
        };
        let Ok(hwnd) = window else {
            let _ = job.shown.send(false);
            continue;
        };
        unsafe { let _ = SetLayeredWindowAttributes(hwnd, COLORREF(0), 255, LWA_ALPHA); }
        if g.run(hwnd, &job, canvas, margin, &current).is_none() {
            crate::glass::append_log(&log, "dust failed while drawing");
            gpu = None; // device may be lost: rebuild next time
        }
        unsafe { let _ = DestroyWindow(hwnd); }
    }
}

#[cfg(test)]
mod tests {
    /// Shader errors only show at run time, so compile them in CI.
    #[test]
    fn shader_compiles() {
        assert!(super::compile(windows::core::s!("VSMain"), windows::core::s!("vs_4_0")).is_some());
        assert!(super::compile(windows::core::s!("PSMain"), windows::core::s!("ps_4_0")).is_some());
    }
}
