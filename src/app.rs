//! Native Win32 window + D3D11 device + DirectComposition visual tree.
//!
//! Foundation stage: window, composition swap chain, libmpv D3D11 render
//! context rendering into the swap-chain back buffer, resize handling.
//! Liquid-glass panels / sidebar / control bar layer on top of the same
//! DComp visual tree in the next stage (see `motion.rs` for tokens).

use crate::mpv_ffi::*;
use crate::paths::PortablePaths;
use crate::settings::Settings;
use std::ffi::{c_void, CString};
use std::path::PathBuf;
use windows::core::{Interface, PCWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, WPARAM};
use windows::Win32::Graphics::Gdi::{UpdateWindow, ValidateRect};
use windows::Win32::Graphics::Direct3D::{
    D3D_DRIVER_TYPE_HARDWARE, D3D_FEATURE_LEVEL, D3D_FEATURE_LEVEL_11_0,
};
use windows::Win32::Graphics::Direct3D11::{
    D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11RenderTargetView,
    ID3D11Texture2D, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_SDK_VERSION,
};
use windows::Win32::Graphics::DirectComposition::{
    DCompositionCreateDevice, IDCompositionDevice, IDCompositionTarget, IDCompositionVisual,
};
use windows::Win32::Graphics::Dxgi::Common::{
    DXGI_ALPHA_MODE_PREMULTIPLIED, DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_FORMAT_UNKNOWN,
    DXGI_SAMPLE_DESC,
};
use windows::Win32::Graphics::Dxgi::{
    IDXGIDevice, IDXGIFactory2, IDXGISwapChain1, DXGI_PRESENT, DXGI_SCALING_STRETCH,
    DXGI_SWAP_CHAIN_DESC1, DXGI_SWAP_CHAIN_FLAG, DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
    DXGI_USAGE_RENDER_TARGET_OUTPUT,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_MPV_FRAME: u32 = WM_APP + 1;

struct App {
    paths: PortablePaths,
    settings: Settings,
    hwnd: HWND,
    device: ID3D11Device,
    context: ID3D11DeviceContext,
    swap_chain: IDXGISwapChain1,
    _dcomp_device: IDCompositionDevice,
    _dcomp_target: IDCompositionTarget,
    _root_visual: IDCompositionVisual,
    mpv: Option<MpvPlayer>,
    width: u32,
    height: u32,
}

struct MpvPlayer {
    loaded: LoadedMpv,
    handle: *mut mpv_handle,
    render: *mut mpv_render_context,
}

impl Drop for MpvPlayer {
    fn drop(&mut self) {
        unsafe {
            if !self.render.is_null() {
                (self.loaded.api.render_context_free)(self.render);
            }
            if !self.handle.is_null() {
                (self.loaded.api.terminate_destroy)(self.handle);
            }
        }
    }
}

fn wide(s: &str) -> Vec<u16> {
    s.encode_utf16().chain(std::iter::once(0)).collect()
}

fn set_option(api: &MpvApi, handle: *mut mpv_handle, name: &str, value: &str) {
    let n = CString::new(name).unwrap();
    let v = CString::new(value).unwrap();
    unsafe { (api.set_option_string)(handle, n.as_ptr(), v.as_ptr()) };
}

impl App {
    fn new(hwnd: HWND, paths: PortablePaths, settings: Settings) -> windows::core::Result<Self> {
        let mut device: Option<ID3D11Device> = None;
        let mut context: Option<ID3D11DeviceContext> = None;
        let levels = [D3D_FEATURE_LEVEL_11_0];
        unsafe {
            D3D11CreateDevice(
                None,
                D3D_DRIVER_TYPE_HARDWARE,
                HMODULE::default(),
                D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                Some(&levels),
                D3D11_SDK_VERSION,
                Some(&mut device),
                None::<*mut D3D_FEATURE_LEVEL>,
                Some(&mut context),
            )?;
        }
        let device = device.unwrap();
        let context = context.unwrap();

        let dxgi_device: IDXGIDevice = device.cast()?;
        let adapter = unsafe { dxgi_device.GetAdapter()? };
        let factory: IDXGIFactory2 = unsafe { adapter.GetParent()? };

        let desc = DXGI_SWAP_CHAIN_DESC1 {
            Width: 1280,
            Height: 720,
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            Stereo: false.into(),
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain =
            unsafe { factory.CreateSwapChainForComposition(&device, &desc, None)? };

        let dcomp_device: IDCompositionDevice =
            unsafe { DCompositionCreateDevice(&dxgi_device)? };
        let dcomp_target = unsafe { dcomp_device.CreateTargetForHwnd(hwnd, true)? };
        let root_visual = unsafe { dcomp_device.CreateVisual()? };
        unsafe {
            root_visual.SetContent(&swap_chain)?;
            dcomp_target.SetRoot(&root_visual)?;
            dcomp_device.Commit()?;
        }

        Ok(Self {
            paths,
            settings,
            hwnd,
            device,
            context,
            swap_chain,
            _dcomp_device: dcomp_device,
            _dcomp_target: dcomp_target,
            _root_visual: root_visual,
            mpv: None,
            width: 1280,
            height: 720,
        })
    }

    fn init_mpv(&mut self, file: Option<PathBuf>) -> Result<(), String> {
        let loaded = load(&self.paths.libmpv_dll())?;
        let api = loaded.api;
        let version = unsafe { (api.client_api_version)() };
        let (major, minor) = (version >> 16, version & 0xffff);
        if major != 2 {
            return Err(format!(
                "libmpv client API {major}.{minor}, expected 2.x (pinned 0.42.0)"
            ));
        }
        let handle = unsafe { (api.create)() };
        if handle.is_null() {
            return Err("mpv_create returned null".to_string());
        }

        // Portable: every mpv-generated file stays in the app folder.
        set_option(&api, handle, "config", "yes");
        set_option(
            &api,
            handle,
            "config-dir",
            &self.paths.config.to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "watch-later-dir",
            &self.paths.watch_later.to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "log-file",
            &self.paths.logs.join("mpv.log").to_string_lossy(),
        );
        set_option(&api, handle, "vo", "libmpv");
        set_option(&api, handle, "hwdec", "d3d11va");
        set_option(&api, handle, "d3d11va-zero-copy", "yes");
        set_option(&api, handle, "osc", "no");
        set_option(&api, handle, "input-default-bindings", "no");
        set_option(&api, handle, "input-vo-keyboard", "no");
        if self.settings.amf_frc_enabled {
            set_option(
                &api,
                handle,
                "vf",
                &format!("amf_frc=profile={}", self.settings.amf_frc_profile),
            );
        }

        let rc = unsafe { (api.initialize)(handle) };
        if rc < 0 {
            return Err(format!("mpv_initialize failed: {}", error_text(&api, rc)));
        }

        // D3D11 render context on our device (see docs/libmpv-0.42.md).
        let mut init = mpv_d3d11_init_params {
            device: self.device.as_raw(),
        };
        let api_type = CString::new(MPV_RENDER_API_TYPE_D3D11).unwrap();
        let mut params = [
            mpv_render_param {
                type_: MPV_RENDER_PARAM_API_TYPE,
                data: api_type.as_ptr() as *mut c_void,
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_D3D11_INIT_PARAMS,
                data: &mut init as *mut _ as *mut c_void,
            },
            mpv_render_param {
                type_: MPV_RENDER_PARAM_INVALID,
                data: std::ptr::null_mut(),
            },
        ];
        let mut render: *mut mpv_render_context = std::ptr::null_mut();
        let rc = unsafe {
            (api.render_context_create)(&mut render, handle, params.as_mut_ptr())
        };
        if rc < 0 || render.is_null() {
            return Err(format!(
                "mpv_render_context_create(d3d11) failed: {}",
                error_text(&api, rc)
            ));
        }

        unsafe {
            (api.render_context_set_update_callback)(
                render,
                Some(on_mpv_frame),
                self.hwnd.0 as *mut c_void,
            );
        }

        if let Some(file) = file {
            let cmd = format!(
                "loadfile \"{}\"",
                file.to_string_lossy().replace('\\', "\\\\").replace('"', "\\\"")
            );
            let c = CString::new(cmd).unwrap();
            unsafe { (api.command_string)(handle, c.as_ptr()) };
        }

        self.mpv = Some(MpvPlayer {
            loaded,
            handle,
            render,
        });
        Ok(())
    }

    fn render_frame(&mut self) {
        let back_buffer: ID3D11Texture2D = match unsafe { self.swap_chain.GetBuffer(0) } {
            Ok(tex) => tex,
            Err(_) => return,
        };

        if let Some(mpv) = &self.mpv {
            let flags = unsafe { (mpv.loaded.api.render_context_update)(mpv.render) };
            if flags & MPV_RENDER_UPDATE_FRAME != 0 {
                let mut fbo = mpv_d3d11_fbo {
                    tex: back_buffer.as_raw(),
                };
                let mut block: i32 = 0;
                let mut params = [
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_D3D11_FBO,
                        data: &mut fbo as *mut _ as *mut c_void,
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME,
                        data: &mut block as *mut _ as *mut c_void,
                    },
                    mpv_render_param {
                        type_: MPV_RENDER_PARAM_INVALID,
                        data: std::ptr::null_mut(),
                    },
                ];
                unsafe {
                    (mpv.loaded.api.render_context_render)(mpv.render, params.as_mut_ptr());
                }
            }
        } else {
            // No kernel / no file yet: clear to a dark glass-friendly tone.
            let mut rtv: Option<ID3D11RenderTargetView> = None;
            if unsafe {
                self.device
                    .CreateRenderTargetView(&back_buffer, None, Some(&mut rtv))
            }
            .is_ok()
            {
                if let Some(rtv) = rtv {
                    unsafe {
                        self.context
                            .ClearRenderTargetView(&rtv, &[0.05, 0.05, 0.07, 1.0]);
                    }
                }
            }
        }

        unsafe {
            let _ = self.swap_chain.Present(1, DXGI_PRESENT(0));
        }
        if let Some(mpv) = &self.mpv {
            unsafe { (mpv.loaded.api.render_context_report_swap)(mpv.render) };
        }
    }

    fn resize(&mut self, width: u32, height: u32) {
        if width == 0 || height == 0 || (width == self.width && height == self.height) {
            return;
        }
        self.width = width;
        self.height = height;
        unsafe {
            let _ = self.swap_chain.ResizeBuffers(
                0,
                width,
                height,
                DXGI_FORMAT_UNKNOWN,
                DXGI_SWAP_CHAIN_FLAG(0),
            );
        }
        self.render_frame();
    }
}

fn error_text(api: &MpvApi, code: i32) -> String {
    let ptr = unsafe { (api.error_string)(code) };
    if ptr.is_null() {
        return format!("error {code}");
    }
    unsafe { std::ffi::CStr::from_ptr(ptr) }
        .to_string_lossy()
        .into_owned()
}

unsafe extern "C" fn on_mpv_frame(ctx: *mut c_void) {
    // Called from mpv's thread: only post a message, never touch D3D here.
    let hwnd = HWND(ctx as *mut c_void);
    let _ = PostMessageW(Some(hwnd), WM_MPV_FRAME, WPARAM(0), LPARAM(0));
}

unsafe extern "system" fn wnd_proc(
    hwnd: HWND,
    msg: u32,
    wparam: WPARAM,
    lparam: LPARAM,
) -> LRESULT {
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    match msg {
        WM_DESTROY => {
            if !app_ptr.is_null() {
                drop(Box::from_raw(app_ptr));
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            }
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SIZE => {
            if !app_ptr.is_null() {
                let width = (lparam.0 & 0xffff) as u32;
                let height = ((lparam.0 >> 16) & 0xffff) as u32;
                (*app_ptr).resize(width, height);
            }
            LRESULT(0)
        }
        WM_PAINT | WM_MPV_FRAME => {
            if !app_ptr.is_null() {
                (*app_ptr).render_frame();
            }
            if msg == WM_PAINT {
                let _ = ValidateRect(Some(hwnd), None);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(paths: PortablePaths, settings: Settings, file: Option<PathBuf>) -> i32 {
    unsafe {
        let instance: HINSTANCE = match GetModuleHandleW(None) {
            Ok(module) => HINSTANCE(module.0),
            Err(_) => return 1,
        };
        let class_name = wide("GlassViewPlayerWindow");
        let title = wide("GlassView Player");
        let wc = WNDCLASSW {
            style: CS_HREDRAW | CS_VREDRAW,
            lpfnWndProc: Some(wnd_proc),
            hInstance: instance,
            hCursor: LoadCursorW(None, IDC_ARROW).unwrap_or_default(),
            lpszClassName: PCWSTR(class_name.as_ptr()),
            ..Default::default()
        };
        if RegisterClassW(&wc) == 0 {
            return 1;
        }
        let hwnd = match CreateWindowExW(
            WINDOW_EX_STYLE::default(),
            PCWSTR(class_name.as_ptr()),
            PCWSTR(title.as_ptr()),
            WS_OVERLAPPEDWINDOW,
            CW_USEDEFAULT,
            CW_USEDEFAULT,
            1280,
            720,
            None,
            None,
            Some(instance),
            None,
        ) {
            Ok(hwnd) => hwnd,
            Err(_) => return 1,
        };

        let mut app = match App::new(hwnd, paths, settings) {
            Ok(app) => Box::new(app),
            Err(_) => return 1,
        };
        if let Err(err) = app.init_mpv(file) {
            // Foundation stage: keep the window up and log the reason so a
            // missing DLL is diagnosable instead of a silent exit.
            let log = app.paths.logs.join("app.log");
            let _ = std::fs::write(&log, format!("libmpv init failed: {err}\n"));
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);

        let _ = ShowWindow(hwnd, SW_SHOW);
        let _ = UpdateWindow(hwnd);

        let mut msg = MSG::default();
        loop {
            let ret = GetMessageW(&mut msg, None, 0, 0);
            if ret.0 <= 0 {
                break;
            }
            let _ = TranslateMessage(&msg);
            DispatchMessageW(&msg);
        }
        msg.wParam.0 as i32
    }
}
