//! Native Win32 window + D3D11 device + DirectComposition visual tree,
//! plus stage-2 playback controls (minimal playable prototype).
//!
//! Controls (liquid-glass UI comes later; this stage proves playback):
//! - Drag & drop a file, command-line file, or Ctrl+O / O file dialog
//! - Space / K / middle click: pause toggle
//! - Left click: seek back, right click: seek forward (seconds from
//!   settings; left click waits out the OS double-click time so a
//!   double click can mean fullscreen instead)
//! - Hold right button: hold-speed while held, restore 1.0 on release
//! - Left/right arrows: seek, up/down + mouse wheel: volume, M: mute
//! - F / double click: fullscreen, Esc: leave fullscreen
//! - Title bar shows file + position; mpv OSD shows volume/speed/seek

use crate::gesture::{self, Button, Gesture, Press};
use crate::mpv_ffi::*;
use crate::paths::PortablePaths;
use crate::settings::Settings;
use std::ffi::{c_void, CString};
use std::path::PathBuf;
use std::time::Instant;
use windows::core::{Interface, PCWSTR, PWSTR};
use windows::Win32::Foundation::{HINSTANCE, HMODULE, HWND, LPARAM, LRESULT, RECT, WPARAM};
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
use windows::Win32::Graphics::Gdi::{
    GetMonitorInfoW, MonitorFromWindow, UpdateWindow, ValidateRect, MONITORINFO,
    MONITOR_DEFAULTTONEAREST,
};
use windows::Win32::System::Com::{
    CoCreateInstance, CoInitializeEx, CoTaskMemFree, CLSCTX_INPROC_SERVER,
    COINIT_APARTMENTTHREADED,
};
use windows::Win32::System::LibraryLoader::GetModuleHandleW;
use windows::Win32::UI::Input::KeyboardAndMouse::{
    GetDoubleClickTime, GetKeyState, ReleaseCapture, SetCapture, VK_CONTROL, VK_DOWN, VK_ESCAPE,
    VK_F, VK_K, VK_LEFT, VK_M, VK_O, VK_RIGHT, VK_SPACE, VK_UP,
};
use windows::Win32::UI::Shell::Common::COMDLG_FILTERSPEC;
use windows::Win32::UI::Shell::{
    DragAcceptFiles, DragFinish, DragQueryFileW, FileOpenDialog, IFileOpenDialog, HDROP,
    FOS_DONTADDTORECENT, FOS_FILEMUSTEXIST, SIGDN_FILESYSPATH,
};
use windows::Win32::UI::WindowsAndMessaging::*;

const WM_MPV_FRAME: u32 = WM_APP + 1;
const WM_MPV_EVENT: u32 = WM_APP + 2;
const TIMER_PENDING_LEFT_CLICK: usize = 1;
const TIMER_RIGHT_HOLD: usize = 2;
const TIMER_TITLE: usize = 3;

#[derive(Clone, Copy)]
struct PressState {
    button: Button,
    started: Instant,
    x: i32,
    y: i32,
    /// Right-button hold-speed already engaged for this press.
    hold_engaged: bool,
}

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
    current_file: Option<PathBuf>,
    press: Option<PressState>,
    /// First left click waiting out the double-click window.
    pending_left_click: Option<(Instant, i32, i32)>,
    fullscreen: bool,
    saved_rect: RECT,
    saved_style: i32,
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
    if let (Ok(n), Ok(v)) = (CString::new(name), CString::new(value)) {
        unsafe { (api.set_option_string)(handle, n.as_ptr(), v.as_ptr()) };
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
            SampleDesc: DXGI_SAMPLE_DESC { Count: 1, Quality: 0 },
            BufferUsage: DXGI_USAGE_RENDER_TARGET_OUTPUT,
            BufferCount: 2,
            Scaling: DXGI_SCALING_STRETCH,
            SwapEffect: DXGI_SWAP_EFFECT_FLIP_SEQUENTIAL,
            AlphaMode: DXGI_ALPHA_MODE_PREMULTIPLIED,
            Flags: 0,
        };
        let swap_chain = unsafe { factory.CreateSwapChainForComposition(&device, &desc, None)? };

        let dcomp_device: IDCompositionDevice = unsafe { DCompositionCreateDevice(&dxgi_device)? };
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
            current_file: None,
            press: None,
            pending_left_click: None,
            fullscreen: false,
            saved_rect: RECT::default(),
            saved_style: 0,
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
        // Redirect XDG/fontconfig caches too, so libass/fontconfig do not
        // fall back to %LOCALAPPDATA% or the user profile.
        std::env::set_var("XDG_CACHE_HOME", &self.paths.cache);
        std::env::set_var("XDG_CONFIG_HOME", &self.paths.config);
        set_option(&api, handle, "config", "yes");
        set_option(&api, handle, "config-dir", &self.paths.config.to_string_lossy());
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
        set_option(
            &api,
            handle,
            "gpu-shader-cache-dir",
            &self.paths.cache.join("shaders").to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "icc-cache-dir",
            &self.paths.cache.join("icc").to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "cache-dir",
            &self.paths.cache.join("demuxer").to_string_lossy(),
        );
        set_option(
            &api,
            handle,
            "screenshot-dir",
            &self.paths.root.join("screenshots").to_string_lossy(),
        );
        set_option(&api, handle, "vo", "libmpv");
        set_option(&api, handle, "hwdec", "d3d11va");
        set_option(&api, handle, "d3d11va-zero-copy", "yes");
        set_option(&api, handle, "osc", "no");
        set_option(&api, handle, "input-default-bindings", "no");
        set_option(&api, handle, "input-vo-keyboard", "no");
        // Stay on the last frame at EOF; idle so the window survives
        // end-of-file and load failures instead of quitting.
        set_option(&api, handle, "keep-open", "yes");
        set_option(&api, handle, "idle", "yes");
        set_option(&api, handle, "osd-level", "1");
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
        let rc = unsafe { (api.render_context_create)(&mut render, handle, params.as_mut_ptr()) };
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
            (api.set_wakeup_callback)(handle, Some(on_mpv_event), self.hwnd.0 as *mut c_void);
        }

        self.mpv = Some(MpvPlayer { loaded, handle, render });
        self.set_volume(self.settings.volume, false);
        if self.settings.muted {
            self.set_property_flag("mute", true);
        }
        if let Some(file) = file {
            self.load_file(file);
        }
        Ok(())
    }

    // ---- mpv helpers -------------------------------------------------

    fn command(&self, cmd: &str) {
        if let Some(mpv) = &self.mpv {
            if let Ok(c) = CString::new(cmd) {
                unsafe { (mpv.loaded.api.command_string)(mpv.handle, c.as_ptr()) };
            }
        }
    }

    fn osd(&self, text: &str) {
        let escaped = text.replace('\\', "\\\\").replace('"', "\\\"");
        self.command(&format!("show-text \"{escaped}\" 1500"));
    }

    fn set_property_double(&self, name: &str, value: f64) {
        if let Some(mpv) = &self.mpv {
            if let Ok(n) = CString::new(name) {
                let mut v = value;
                unsafe {
                    (mpv.loaded.api.set_property)(
                        mpv.handle,
                        n.as_ptr(),
                        MPV_FORMAT_DOUBLE,
                        &mut v as *mut _ as *mut c_void,
                    );
                }
            }
        }
    }

    fn set_property_flag(&self, name: &str, value: bool) {
        if let Some(mpv) = &self.mpv {
            if let Ok(n) = CString::new(name) {
                let mut v: i32 = if value { 1 } else { 0 };
                unsafe {
                    (mpv.loaded.api.set_property)(
                        mpv.handle,
                        n.as_ptr(),
                        MPV_FORMAT_FLAG,
                        &mut v as *mut _ as *mut c_void,
                    );
                }
            }
        }
    }

    fn get_property_double(&self, name: &str) -> Option<f64> {
        let mpv = self.mpv.as_ref()?;
        let n = CString::new(name).ok()?;
        let mut v: f64 = 0.0;
        let rc = unsafe {
            (mpv.loaded.api.get_property)(
                mpv.handle,
                n.as_ptr(),
                MPV_FORMAT_DOUBLE,
                &mut v as *mut _ as *mut c_void,
            )
        };
        if rc < 0 {
            None
        } else {
            Some(v)
        }
    }

    fn get_property_flag(&self, name: &str) -> bool {
        if let Some(mpv) = &self.mpv {
            if let Ok(n) = CString::new(name) {
                let mut v: i32 = 0;
                let rc = unsafe {
                    (mpv.loaded.api.get_property)(
                        mpv.handle,
                        n.as_ptr(),
                        MPV_FORMAT_FLAG,
                        &mut v as *mut _ as *mut c_void,
                    )
                };
                return rc >= 0 && v != 0;
            }
        }
        false
    }

    fn load_file(&mut self, file: PathBuf) {
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| file.to_string_lossy().into_owned());
        let escaped = file
            .to_string_lossy()
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        self.command(&format!("loadfile \"{escaped}\" replace"));
        self.set_property_flag("pause", false);
        self.current_file = Some(file);
        self.set_title(&format!("{name} - GlassView Player"));
        self.osd(&name);
    }

    fn set_title(&self, title: &str) {
        let w = wide(title);
        unsafe {
            let _ = SetWindowTextW(self.hwnd, PCWSTR(w.as_ptr()));
        }
    }

    fn update_title(&self) {
        let Some(file) = &self.current_file else {
            return;
        };
        let name = file
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let pos = self.get_property_double("time-pos").unwrap_or(0.0);
        let dur = self.get_property_double("duration").unwrap_or(0.0);
        let paused = if self.get_property_flag("pause") {
            " [已暂停]"
        } else {
            ""
        };
        self.set_title(&format!(
            "{name} - {} / {}{paused} - GlassView Player",
            gesture::format_time(pos),
            gesture::format_time(dur)
        ));
    }

    fn toggle_pause(&self) {
        let paused = self.get_property_flag("pause");
        self.set_property_flag("pause", !paused);
        self.osd(if paused { "播放" } else { "暂停" });
        self.update_title();
    }

    fn seek_relative(&self, seconds: f64) {
        self.command(&format!("seek {seconds} relative exact"));
        let pos = self.get_property_double("time-pos").unwrap_or(0.0);
        let dur = self.get_property_double("duration").unwrap_or(0.0);
        self.osd(&format!(
            "{} / {}",
            gesture::format_time(pos + seconds),
            gesture::format_time(dur)
        ));
    }

    fn set_volume(&mut self, volume: f64, show_osd: bool) {
        let volume = gesture::clamp_volume(volume);
        self.settings.volume = volume;
        self.set_property_double("volume", volume);
        if show_osd {
            self.osd(&format!("音量 {}", volume.round() as i64));
        }
    }

    fn adjust_volume(&mut self, delta: f64) {
        let current = self
            .get_property_double("volume")
            .unwrap_or(self.settings.volume);
        self.set_volume(current + delta, true);
    }

    fn toggle_mute(&mut self) {
        let muted = !self.get_property_flag("mute");
        self.settings.muted = muted;
        self.set_property_flag("mute", muted);
        self.osd(if muted { "静音" } else { "取消静音" });
    }

    fn set_speed(&self, speed: f64) {
        self.set_property_double("speed", speed);
        self.osd(&format!("{speed:.2}x"));
    }

    /// Drain mpv events (called on the UI thread via WM_MPV_EVENT).
    fn drain_events(&mut self) {
        loop {
            let event = match &self.mpv {
                Some(mpv) => unsafe { (mpv.loaded.api.wait_event)(mpv.handle, 0.0) },
                None => return,
            };
            if event.is_null() {
                return;
            }
            let (event_id, error, data) = unsafe { ((*event).event_id, (*event).error, (*event).data) };
            match event_id {
                MPV_EVENT_NONE => return,
                MPV_EVENT_FILE_LOADED => {
                    self.update_title();
                    self.render_frame();
                }
                MPV_EVENT_END_FILE => {
                    let (reason, end_error) = if data.is_null() {
                        (0, error)
                    } else {
                        let end = unsafe { &*(data as *const mpv_event_end_file) };
                        (end.reason, end.error)
                    };
                    if reason == MPV_END_FILE_REASON_ERROR {
                        let msg = match &self.mpv {
                            Some(mpv) => error_text(&mpv.loaded.api, end_error),
                            None => format!("error {end_error}"),
                        };
                        self.set_title(&format!("打开失败：{msg} - GlassView Player"));
                        self.osd(&format!("打开失败：{msg}"));
                        let log = self.paths.logs.join("app.log");
                        let _ = std::fs::write(&log, format!("load failed: {msg}\n"));
                    } else if reason == MPV_END_FILE_REASON_EOF {
                        // keep-open=yes holds the last frame.
                        self.osd("播放结束");
                        self.update_title();
                    }
                }
                MPV_EVENT_SHUTDOWN => return,
                _ => {}
            }
        }
    }

    // ---- window / rendering ------------------------------------------

    fn render_frame(&mut self) {
        let back_buffer: ID3D11Texture2D = match unsafe { self.swap_chain.GetBuffer(0) } {
            Ok(tex) => tex,
            Err(_) => return,
        };

        let mut rendered = false;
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
                rendered = true;
            }
        }
        if !rendered && self.current_file.is_none() {
            // Idle: clear to a dark glass-friendly tone.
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

    fn toggle_fullscreen(&mut self) {
        unsafe {
            if self.fullscreen {
                SetWindowLongPtrW(self.hwnd, GWL_STYLE, self.saved_style as isize);
                let _ = SetWindowPos(
                    self.hwnd,
                    None,
                    self.saved_rect.left,
                    self.saved_rect.top,
                    self.saved_rect.right - self.saved_rect.left,
                    self.saved_rect.bottom - self.saved_rect.top,
                    SWP_NOZORDER | SWP_FRAMECHANGED,
                );
                self.fullscreen = false;
            } else {
                let _ = GetWindowRect(self.hwnd, &mut self.saved_rect);
                self.saved_style = GetWindowLongPtrW(self.hwnd, GWL_STYLE) as i32;
                let monitor = MonitorFromWindow(self.hwnd, MONITOR_DEFAULTTONEAREST);
                let mut info = MONITORINFO {
                    cbSize: std::mem::size_of::<MONITORINFO>() as u32,
                    ..Default::default()
                };
                if GetMonitorInfoW(monitor, &mut info).as_bool() {
                    let style = WS_POPUP | WS_VISIBLE;
                    SetWindowLongPtrW(self.hwnd, GWL_STYLE, style.0 as isize);
                    let r = info.rcMonitor;
                    let _ = SetWindowPos(
                        self.hwnd,
                        Some(HWND_TOP),
                        r.left,
                        r.top,
                        r.right - r.left,
                        r.bottom - r.top,
                        SWP_FRAMECHANGED,
                    );
                    self.fullscreen = true;
                }
            }
        }
    }

    fn open_file_dialog(&mut self) {
        unsafe {
            let dialog: IFileOpenDialog =
                match CoCreateInstance(&FileOpenDialog, None, CLSCTX_INPROC_SERVER) {
                    Ok(d) => d,
                    Err(_) => return,
                };
            let video_name = wide("视频文件");
            let video_spec = wide(
                "*.mp4;*.mkv;*.avi;*.mov;*.wmv;*.flv;*.webm;*.m4v;*.mpg;*.mpeg;*.ts;*.m2ts;*.mp3;*.flac;*.wav;*.ogg;*.opus",
            );
            let all_name = wide("所有文件");
            let all_spec = wide("*.*");
            let filters = [
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(video_name.as_ptr()),
                    pszSpec: PCWSTR(video_spec.as_ptr()),
                },
                COMDLG_FILTERSPEC {
                    pszName: PCWSTR(all_name.as_ptr()),
                    pszSpec: PCWSTR(all_spec.as_ptr()),
                },
            ];
            let _ = dialog.SetFileTypes(&filters);
            // Portable: do not add opened files to Windows recent docs.
            if let Ok(opts) = dialog.GetOptions() {
                let _ = dialog.SetOptions(opts | FOS_DONTADDTORECENT | FOS_FILEMUSTEXIST);
            }
            if dialog.Show(Some(self.hwnd)).is_err() {
                return; // cancelled
            }
            if let Ok(item) = dialog.GetResult() {
                if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    let path = pwstr.to_string().unwrap_or_default();
                    CoTaskMemFree(Some(pwstr.0 as *const c_void));
                    if !path.is_empty() {
                        self.load_file(PathBuf::from(path));
                    }
                }
            }
        }
    }

    fn on_drop_files(&mut self, hdrop: HDROP) {
        unsafe {
            let count = DragQueryFileW(hdrop, 0xFFFF_FFFF, None);
            if count > 0 {
                let len = DragQueryFileW(hdrop, 0, None);
                let mut buf = vec![0u16; len as usize + 1];
                let copied = DragQueryFileW(hdrop, 0, Some(&mut buf));
                if copied > 0 {
                    let path = String::from_utf16_lossy(&buf[..copied as usize]);
                    self.load_file(PathBuf::from(path));
                }
            }
            DragFinish(hdrop);
        }
    }

    // ---- input ---------------------------------------------------------

    fn on_button_down(&mut self, button: Button, x: i32, y: i32) {
        // A second left press inside the double-click window is a
        // fullscreen toggle, and cancels the pending seek-back.
        if button == Button::Left {
            if let Some((started, px, py)) = self.pending_left_click.take() {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_PENDING_LEFT_CLICK);
                }
                let gap = started.elapsed().as_millis() as u64;
                let dbl = unsafe { GetDoubleClickTime() } as u64;
                if gesture::is_double_click(gap, x - px, y - py, dbl) {
                    self.toggle_fullscreen();
                    return;
                }
            }
        }
        self.press = Some(PressState {
            button,
            started: Instant::now(),
            x,
            y,
            hold_engaged: false,
        });
        unsafe {
            SetCapture(self.hwnd);
            if button == Button::Right {
                SetTimer(
                    Some(self.hwnd),
                    TIMER_RIGHT_HOLD,
                    gesture::HOLD_THRESHOLD_MS as u32,
                    None,
                );
            }
        }
    }

    fn on_button_up(&mut self, button: Button, x: i32, y: i32) {
        let Some(press) = self.press.take() else {
            return;
        };
        unsafe {
            let _ = ReleaseCapture();
            if button == Button::Right {
                let _ = KillTimer(Some(self.hwnd), TIMER_RIGHT_HOLD);
            }
        }
        if press.button != button {
            if press.hold_engaged {
                self.set_speed(1.0);
            }
            return;
        }
        let gesture = gesture::classify(Press {
            button,
            duration_ms: press.started.elapsed().as_millis() as u64,
            dx: x - press.x,
            dy: y - press.y,
        });
        match gesture {
            Gesture::SeekBack => {
                // Wait out the double-click window before seeking.
                self.pending_left_click = Some((press.started, press.x, press.y));
                let dbl = unsafe { GetDoubleClickTime() };
                unsafe {
                    SetTimer(Some(self.hwnd), TIMER_PENDING_LEFT_CLICK, dbl, None);
                }
            }
            Gesture::SeekForward => self.seek_relative(self.settings.click_seek_seconds),
            Gesture::TogglePause => self.toggle_pause(),
            Gesture::HoldSpeed => {
                if press.hold_engaged {
                    self.set_speed(1.0);
                }
            }
            Gesture::Ignored => {
                if press.hold_engaged {
                    self.set_speed(1.0);
                }
            }
        }
    }

    fn on_timer(&mut self, id: usize) {
        match id {
            TIMER_PENDING_LEFT_CLICK => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_PENDING_LEFT_CLICK);
                }
                if self.pending_left_click.take().is_some() {
                    self.seek_relative(-self.settings.click_seek_seconds);
                }
            }
            TIMER_RIGHT_HOLD => {
                unsafe {
                    let _ = KillTimer(Some(self.hwnd), TIMER_RIGHT_HOLD);
                }
                if let Some(press) = &mut self.press {
                    if press.button == Button::Right && !press.hold_engaged {
                        press.hold_engaged = true;
                        let speed = self.settings.hold_speed;
                        self.set_speed(speed);
                    }
                }
            }
            TIMER_TITLE => self.update_title(),
            _ => {}
        }
    }

    fn on_key(&mut self, vk: u16) {
        let ctrl = unsafe { GetKeyState(VK_CONTROL.0 as i32) } < 0;
        match vk {
            v if v == VK_SPACE.0 || v == VK_K.0 => self.toggle_pause(),
            v if v == VK_LEFT.0 => self.seek_relative(-self.settings.click_seek_seconds),
            v if v == VK_RIGHT.0 => self.seek_relative(self.settings.click_seek_seconds),
            v if v == VK_UP.0 => self.adjust_volume(5.0),
            v if v == VK_DOWN.0 => self.adjust_volume(-5.0),
            v if v == VK_M.0 => self.toggle_mute(),
            v if v == VK_F.0 => self.toggle_fullscreen(),
            v if v == VK_ESCAPE.0 => {
                if self.fullscreen {
                    self.toggle_fullscreen();
                }
            }
            v if v == VK_O.0 => {
                let _ = ctrl;
                self.open_file_dialog();
            }
            _ => {}
        }
    }

    fn save_settings(&self) {
        let _ = self.settings.save(&self.paths.settings_file());
    }
}

unsafe extern "C" fn on_mpv_frame(ctx: *mut c_void) {
    // Called from mpv's thread: only post a message, never touch D3D here.
    let hwnd = HWND(ctx as *mut c_void);
    let _ = PostMessageW(Some(hwnd), WM_MPV_FRAME, WPARAM(0), LPARAM(0));
}

unsafe extern "C" fn on_mpv_event(ctx: *mut c_void) {
    let hwnd = HWND(ctx as *mut c_void);
    let _ = PostMessageW(Some(hwnd), WM_MPV_EVENT, WPARAM(0), LPARAM(0));
}

fn mouse_pos(lparam: LPARAM) -> (i32, i32) {
    let x = (lparam.0 & 0xffff) as i16 as i32;
    let y = ((lparam.0 >> 16) & 0xffff) as i16 as i32;
    (x, y)
}

unsafe extern "system" fn wnd_proc(hwnd: HWND, msg: u32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    let app_ptr = GetWindowLongPtrW(hwnd, GWLP_USERDATA) as *mut App;
    if app_ptr.is_null() {
        return DefWindowProcW(hwnd, msg, wparam, lparam);
    }
    let app = &mut *app_ptr;
    match msg {
        WM_DESTROY => {
            app.save_settings();
            drop(Box::from_raw(app_ptr));
            SetWindowLongPtrW(hwnd, GWLP_USERDATA, 0);
            PostQuitMessage(0);
            LRESULT(0)
        }
        WM_SIZE => {
            let width = (lparam.0 & 0xffff) as u32;
            let height = ((lparam.0 >> 16) & 0xffff) as u32;
            app.resize(width, height);
            LRESULT(0)
        }
        WM_PAINT | WM_MPV_FRAME => {
            app.render_frame();
            if msg == WM_PAINT {
                let _ = ValidateRect(Some(hwnd), None);
            }
            LRESULT(0)
        }
        WM_MPV_EVENT => {
            app.drain_events();
            LRESULT(0)
        }
        WM_TIMER => {
            app.on_timer(wparam.0);
            LRESULT(0)
        }
        WM_DROPFILES => {
            app.on_drop_files(HDROP(wparam.0 as *mut c_void));
            LRESULT(0)
        }
        WM_LBUTTONDOWN => {
            let (x, y) = mouse_pos(lparam);
            app.on_button_down(Button::Left, x, y);
            LRESULT(0)
        }
        WM_LBUTTONUP => {
            let (x, y) = mouse_pos(lparam);
            app.on_button_up(Button::Left, x, y);
            LRESULT(0)
        }
        WM_RBUTTONDOWN => {
            let (x, y) = mouse_pos(lparam);
            app.on_button_down(Button::Right, x, y);
            LRESULT(0)
        }
        WM_RBUTTONUP => {
            let (x, y) = mouse_pos(lparam);
            app.on_button_up(Button::Right, x, y);
            LRESULT(0)
        }
        WM_MBUTTONDOWN => {
            let (x, y) = mouse_pos(lparam);
            app.on_button_down(Button::Middle, x, y);
            LRESULT(0)
        }
        WM_MBUTTONUP => {
            let (x, y) = mouse_pos(lparam);
            app.on_button_up(Button::Middle, x, y);
            LRESULT(0)
        }
        WM_MOUSEWHEEL => {
            let delta = ((wparam.0 >> 16) & 0xffff) as i16 as i32;
            if delta != 0 {
                app.adjust_volume((delta as f64 / 120.0) * 5.0);
            }
            LRESULT(0)
        }
        WM_KEYDOWN => {
            // Ignore key auto-repeat for toggles (space/F/M/O), allow it
            // for seek/volume so holding the key keeps stepping.
            let repeat = (lparam.0 >> 30) & 1 == 1;
            let vk = wparam.0 as u16;
            let toggle_key = vk == VK_SPACE.0 || vk == VK_K.0 || vk == VK_F.0 || vk == VK_M.0 || vk == VK_O.0;
            if !(repeat && toggle_key) {
                app.on_key(vk);
            }
            LRESULT(0)
        }
        _ => DefWindowProcW(hwnd, msg, wparam, lparam),
    }
}

pub fn run(paths: PortablePaths, settings: Settings, file: Option<PathBuf>) -> i32 {
    unsafe {
        let _ = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        let instance: HINSTANCE = match GetModuleHandleW(None) {
            Ok(module) => HINSTANCE(module.0),
            Err(_) => return 1,
        };
        let class_name = wide("GlassViewPlayerWindow");
        let title = wide("GlassView Player - 拖入视频开始播放");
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
        DragAcceptFiles(hwnd, true);

        let mut app = match App::new(hwnd, paths, settings) {
            Ok(app) => Box::new(app),
            Err(_) => return 1,
        };
        if let Err(err) = app.init_mpv(file) {
            let log = app.paths.logs.join("app.log");
            let _ = std::fs::write(&log, format!("libmpv init failed: {err}\n"));
            app.set_title(&format!("libmpv 初始化失败：{err}"));
        }
        SetWindowLongPtrW(hwnd, GWLP_USERDATA, Box::into_raw(app) as isize);
        SetTimer(Some(hwnd), TIMER_TITLE, 500, None);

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

// Keep PWSTR import used on all feature combinations.
#[allow(dead_code)]
fn _pwstr_marker(_: PWSTR) {}
