//! Sidebar video thumbnails, extracted in memory only.
//!
//! A single background thread owns one reusable libmpv instance (software
//! decode, its own D3D11 device) and processes thumbnail requests
//! sequentially: load file paused, seek to 10% of the duration (clamped to
//! 1..=10 s), render one frame into an offscreen BGRA8 texture fitted into
//! a 480x480 box, copy it to a staging texture and read the pixels back.
//!
//! Nothing is ever written to disk: the mpv instance runs with
//! `config=no`, no subtitle/audio tracks, empty shader/ICC cache dirs and
//! no log file, and the resulting pixels live only in [`ThumbImage`]
//! buffers handed to the UI thread via [`ThumbWorker::drain`]. The worker
//! keeps no pixel data after a result is drained.
//!
//! Integration: declare `mod thumbs;` in main.rs (unconditional is fine —
//! non-Windows builds get a stub that reports every thumbnail as `None`),
//! create one [`ThumbWorker`] with the libmpv DLL path and the main
//! window handle + a `WM_APP`-range message id, call
//! [`ThumbWorker::request`] for each sidebar entry, and on that message
//! call [`ThumbWorker::drain`] and upload the pixels (e.g. to a D2D
//! bitmap). Requests are deduplicated for the lifetime of the worker, so
//! re-requesting the same folder is free; create a fresh worker if a
//! folder's contents changed and thumbnails must be re-extracted.

use std::path::PathBuf;

/// One extracted thumbnail frame.
///
/// `bgra` is tightly packed BGRA8 (B, G, R, A byte order, matching
/// `DXGI_FORMAT_B8G8R8A8_UNORM`), row stride `width * 4`, top row first.
/// Alpha is forced to 255 for every pixel: video frames are opaque and
/// mpv does not guarantee meaningful alpha in the render target, so the
/// buffer is valid both as straight-alpha and as premultiplied (they are
/// identical at alpha = 255) and can be uploaded as-is to a premultiplied
/// D2D/DComp surface. No vertical flip is needed: D3D11 textures are
/// stored top-row-first and mpv's D3D11 render API draws upright into the
/// target (the same orientation the main player presents from its
/// swapchain backbuffer).
#[derive(Clone)]
pub struct ThumbImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

impl std::fmt::Debug for ThumbImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ThumbImage")
            .field("width", &self.width)
            .field("height", &self.height)
            .field("bgra_len", &self.bgra.len())
            .finish()
    }
}

/// Handle to the thumbnail background thread.
///
/// Cheap to create: the thread starts immediately but the libmpv instance
/// and D3D11 device are created lazily on the first request, so `start`
/// never blocks and never fails. If the DLL cannot be loaded, every
/// request simply completes with `None`.
///
/// Dropping the worker asks the thread to exit: it finishes at most the
/// file it is currently processing (bounded by the per-file timeout),
/// discards the pending queue and tears the mpv instance down. Drop does
/// not join the thread, so it never blocks the UI.
pub struct ThumbWorker {
    #[cfg(windows)]
    shared: std::sync::Arc<win::Shared>,
    #[cfg(not(windows))]
    stub: std::sync::Mutex<StubState>,
}

#[cfg(not(windows))]
#[derive(Default)]
struct StubState {
    seen: std::collections::HashSet<PathBuf>,
    results: Vec<(PathBuf, Option<ThumbImage>)>,
}

impl ThumbWorker {
    /// Start the worker. `dll_path` is the `libmpv-2.dll` to load (same
    /// one the main player uses). After each completed thumbnail (success
    /// or failure) the worker posts `msg` to `hwnd_raw` via
    /// `PostMessageW` with zero w/l params; the UI thread should then
    /// call [`ThumbWorker::drain`]. Pass `hwnd_raw = 0` to disable
    /// notifications and poll `drain` instead.
    pub fn start(dll_path: PathBuf, hwnd_raw: isize, msg: u32) -> Self {
        #[cfg(windows)]
        {
            Self {
                shared: win::start(dll_path, hwnd_raw, msg),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (dll_path, hwnd_raw, msg);
            Self {
                stub: std::sync::Mutex::new(StubState::default()),
            }
        }
    }

    /// Queue `path` for thumbnail extraction. No-op if the path was
    /// already requested (queued, in flight, completed, or failed) during
    /// this worker's lifetime. The pending queue is capped (512); when
    /// full, the oldest unprocessed request is dropped silently (it may
    /// be requested again later). Never blocks beyond a short mutex hold.
    pub fn request(&self, path: PathBuf) {
        #[cfg(windows)]
        {
            self.shared.request(path);
        }
        #[cfg(not(windows))]
        {
            let mut stub = self.stub.lock().unwrap_or_else(|e| e.into_inner());
            if stub.seen.insert(path.clone()) {
                stub.results.push((path, None));
            }
        }
    }

    /// Take all completed results since the last call, in completion
    /// order. `None` means extraction failed (unsupported format, no
    /// video track, decode error, or timeout) — show a placeholder.
    /// Drained pixel buffers are owned by the caller; the worker retains
    /// nothing.
    /// Pause/resume extraction. The app pauses the worker while
    /// playback speed is high (>1.5x) so soft-decode thumbnail
    /// work never competes with the decoder for CPU.
    pub fn set_paused(&self, paused: bool) {
        #[cfg(windows)]
        {
            self.shared.set_paused(paused);
        }
        #[cfg(not(windows))]
        {
            let _ = paused;
        }
    }

    pub fn drain(&self) -> Vec<(PathBuf, Option<ThumbImage>)> {
        #[cfg(windows)]
        {
            self.shared.drain()
        }
        #[cfg(not(windows))]
        {
            let mut stub = self.stub.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut stub.results)
        }
    }
}

impl Drop for ThumbWorker {
    fn drop(&mut self) {
        #[cfg(windows)]
        {
            self.shared.shutdown();
        }
    }
}

#[cfg(windows)]
mod win {
    use super::{PathBuf, ThumbImage};
    use crate::mpv_ffi::*;
    use std::collections::{HashSet, VecDeque};
    use std::ffi::{c_void, CString};
    use std::sync::{Arc, Condvar, Mutex, MutexGuard};
    use std::time::{Duration, Instant};
    use windows::core::Interface;
    use windows::Win32::Foundation::{HMODULE, HWND, LPARAM, WPARAM};
    use windows::Win32::Graphics::Direct3D::{
        D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP, D3D_FEATURE_LEVEL,
        D3D_FEATURE_LEVEL_11_0,
    };
    use windows::Win32::Graphics::Direct3D11::{
        D3D11CreateDevice, ID3D11Device, ID3D11DeviceContext, ID3D11Resource,
        ID3D11Texture2D, D3D11_BIND_RENDER_TARGET, D3D11_BIND_SHADER_RESOURCE,
        D3D11_CPU_ACCESS_READ, D3D11_CREATE_DEVICE_BGRA_SUPPORT, D3D11_MAP_READ,
        D3D11_MAPPED_SUBRESOURCE, D3D11_SDK_VERSION, D3D11_TEXTURE2D_DESC,
        D3D11_USAGE_DEFAULT, D3D11_USAGE_STAGING,
    };
    use windows::Win32::Graphics::Dxgi::Common::{
        DXGI_FORMAT_B8G8R8A8_UNORM, DXGI_SAMPLE_DESC,
    };
    use windows::Win32::System::Com::{CoInitializeEx, CoUninitialize, COINIT_MULTITHREADED};
    use windows::Win32::UI::WindowsAndMessaging::PostMessageW;

    /// Fit thumbnails into this box, preserving aspect ratio.
    /// Square so portrait videos keep enough width for the large
    /// stacked sidebar sizes (a 320x180 box left them ~100px wide).
    /// Worst case 480x480x4 = ~0.92MB per thumbnail in memory.
    const BOX_W: u32 = 480;
    const BOX_H: u32 = 480;
    /// Pending-queue cap; oldest unprocessed request is dropped beyond it.
    const MAX_PENDING: usize = 512;
    /// Undrained-results cap (UI normally drains on every notification);
    /// oldest result is dropped beyond it so pixels cannot pile up.
    const MAX_RESULTS: usize = 512;
    /// Total budget per file, loadfile through readback.
    const FILE_TIMEOUT: Duration = Duration::from_secs(8);
    /// Cap on waiting for the pre-seek first frame (it only needs to be
    /// consumed so its render-update flag cannot be mistaken for the
    /// seek frame's).
    const FIRST_FRAME_WAIT: Duration = Duration::from_millis(1500);
    /// After PLAYBACK_RESTART, how long to still wait for the render
    /// update flag before rendering whatever frame mpv holds.
    const RESTART_GRACE: Duration = Duration::from_millis(500);
    /// Bounded wait for END_FILE after issuing `stop` between files.
    const STOP_WAIT: Duration = Duration::from_millis(500);

    // Event ids not (yet) in mpv_ffi; values from mpv client.h.
    const MPV_EVENT_PLAYBACK_RESTART: i32 = 13;

    /// `mpv_event_start_file` from client.h.
    #[repr(C)]
    struct mpv_event_start_file {
        playlist_entry_id: i64,
    }

    #[derive(Default)]
    struct State {
        pending: VecDeque<PathBuf>,
        /// Every path ever accepted (queued / in flight / done / failed),
        /// minus ones dropped by the caps. This is the dedup set.
        seen: HashSet<PathBuf>,
        results: Vec<(PathBuf, Option<ThumbImage>)>,
        shutdown: bool,
        paused: bool,
    }

    pub struct Shared {
        state: Mutex<State>,
        cond: Condvar,
    }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, State> {
            // Never propagate poisoning into the UI thread or kill the
            // worker over a panic elsewhere; the state is plain data.
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        pub fn request(&self, path: PathBuf) {
            let mut st = self.lock();
            if st.shutdown || st.seen.contains(&path) {
                return;
            }
            if st.pending.len() >= MAX_PENDING {
                if let Some(dropped) = st.pending.pop_front() {
                    // Allow the dropped path to be requested again later.
                    st.seen.remove(&dropped);
                }
            }
            st.seen.insert(path.clone());
            st.pending.push_back(path);
            drop(st);
            self.cond.notify_one();
        }

        pub fn drain(&self) -> Vec<(PathBuf, Option<ThumbImage>)> {
            std::mem::take(&mut self.lock().results)
        }

        pub fn shutdown(&self) {
            self.lock().shutdown = true;
            self.cond.notify_all();
        }

        pub fn set_paused(&self, paused: bool) {
            self.lock().paused = paused;
            self.cond.notify_all();
        }

        fn push_result(&self, path: PathBuf, image: Option<ThumbImage>) {
            let mut st = self.lock();
            if st.results.len() >= MAX_RESULTS {
                let (dropped, _) = st.results.remove(0);
                st.seen.remove(&dropped);
            }
            st.results.push((path, image));
        }
    }

    pub fn start(dll_path: PathBuf, hwnd_raw: isize, msg: u32) -> Arc<Shared> {
        let shared = Arc::new(Shared {
            state: Mutex::new(State::default()),
            cond: Condvar::new(),
        });
        let worker_shared = Arc::clone(&shared);
        // If spawning fails the worker handle still works; requests queue
        // up to the cap and drain stays empty. Practically unreachable.
        let _ = std::thread::Builder::new()
            .name("glassview-thumbs".to_string())
            .spawn(move || worker_loop(worker_shared, dll_path, hwnd_raw, msg));
        shared
    }

    fn worker_loop(shared: Arc<Shared>, dll_path: PathBuf, hwnd_raw: isize, msg: u32) {
        // Below-normal priority: thumbnail decode must never
        // starve playback/input on the UI thread.
        unsafe {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
            };
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
        // mpv/D3D11 do not strictly need COM on this thread (no audio, no
        // hwdec), but initializing MTA is cheap insurance for any COM use
        // inside libmpv. Balanced by CoUninitialize at thread exit.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };

        let mut extractor = Extractor::new(dll_path);
        loop {
            let path = {
                let mut st = shared.lock();
                loop {
                    if st.shutdown {
                        // UI is gone: drop the queue, exit promptly.
                        drop(st);
                        drop(extractor);
                        if com_ok {
                            unsafe { CoUninitialize() };
                        }
                        return;
                    }
                    if !st.paused {
                        if let Some(path) = st.pending.pop_front() {
                            break path;
                        }
                    }
                    st = shared
                        .cond
                        .wait(st)
                        .unwrap_or_else(|e| e.into_inner());
                }
            };

            // A panic while processing one file must not kill the queue.
            // The mpv instance is discarded afterwards (its state is
            // unknown) and recreated for the next file.
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                extractor.extract(&path)
            }));
            let image = match result {
                Ok(image) => image,
                Err(_) => {
                    extractor.reset();
                    None
                }
            };

            shared.push_result(path, image);
            if hwnd_raw != 0 {
                // The window may already be destroyed if the worker
                // outlived it; PostMessageW then just fails harmlessly.
                let hwnd = HWND(hwnd_raw as *mut c_void);
                let _ = unsafe { PostMessageW(Some(hwnd), msg, WPARAM(0), LPARAM(0)) };
            }
        }
    }

    /// Owns the lazily created mpv instance; recreates it after failures
    /// that leave it unusable.
    struct Extractor {
        dll_path: PathBuf,
        instance: Option<ThumbMpv>,
        /// DLL load failed once: it will not start succeeding, so fail
        /// every request fast instead of retrying LoadLibrary per file.
        dll_dead: bool,
    }

    impl Extractor {
        fn new(dll_path: PathBuf) -> Self {
            Self {
                dll_path,
                instance: None,
                dll_dead: false,
            }
        }

        fn reset(&mut self) {
            self.instance = None;
        }

        fn extract(&mut self, path: &PathBuf) -> Option<ThumbImage> {
            if self.dll_dead {
                return None;
            }
            if self.instance.is_none() {
                match ThumbMpv::create(&self.dll_path) {
                    Ok(inst) => self.instance = Some(inst),
                    Err(CreateError::Dll) => {
                        self.dll_dead = true;
                        return None;
                    }
                    // Transient (device creation, mpv init): retry on the
                    // next file.
                    Err(CreateError::Transient) => return None,
                }
            }
            let inst = self.instance.as_mut()?;
            match inst.extract(path) {
                Outcome::Image(image) => Some(image),
                Outcome::Failed => None,
                Outcome::InstanceDead => {
                    self.instance = None;
                    None
                }
            }
        }
    }

    enum CreateError {
        Dll,
        Transient,
    }

    enum Outcome {
        Image(ThumbImage),
        /// This file failed; the instance is still usable.
        Failed,
        /// mpv shut down or the render context broke; recreate.
        InstanceDead,
    }

    struct ThumbMpv {
        // Field order matters for drop: render context and handle are
        // freed explicitly in Drop before `loaded` (the DLL) goes away.
        loaded: LoadedMpv,
        handle: *mut mpv_handle,
        render: *mut mpv_render_context,
        device: ID3D11Device,
        context: ID3D11DeviceContext,
        /// Cached (width, height, render target, staging) textures,
        /// reused while consecutive thumbnails share dimensions.
        textures: Option<(u32, u32, ID3D11Texture2D, ID3D11Texture2D)>,
    }

    impl ThumbMpv {
        fn create(dll_path: &PathBuf) -> Result<Self, CreateError> {
            let loaded = load(dll_path).map_err(|_| CreateError::Dll)?;
            let api = loaded.api;

            let (device, context) = create_device().ok_or(CreateError::Transient)?;

            let handle = unsafe { (api.create)() };
            if handle.is_null() {
                return Err(CreateError::Transient);
            }
            // From here on, bail out through a guard that destroys the
            // handle; disarmed once the instance is fully built.
            let mut guard = HandleGuard {
                api,
                handle,
                render: std::ptr::null_mut(),
            };

            // In-memory only: no config, no scripts, no subtitles (hence
            // no libass/fontconfig), no audio, empty shader/ICC cache
            // dirs (empty disables those caches), no log file. Software
            // decode so thumbnail work never contends with the main
            // player's GPU/hwdec path; decode threads capped for the
            // same reason on the CPU side.
            for (name, value) in [
                ("config", "no"),
                ("load-scripts", "no"),
                ("vo", "libmpv"),
                ("hwdec", "no"),
                ("ao", "null"),
                ("aid", "no"),
                ("sid", "no"),
                ("osc", "no"),
                ("osd-level", "0"),
                ("osd-bar", "no"),
                ("input-default-bindings", "no"),
                ("input-vo-keyboard", "no"),
                ("idle", "yes"),
                ("pause", "yes"),
                // Hold the last frame if a seek lands at/past EOF
                // (duration metadata can lie) instead of unloading.
                ("keep-open", "yes"),
                // Keyframe seek: fast, and frame-exactness does not
                // matter for a thumbnail.
                ("hr-seek", "no"),
                ("ytdl", "no"),
                ("gpu-shader-cache-dir", ""),
                ("icc-cache-dir", ""),
                ("msg-level", "all=no"),
                ("vd-lavc-threads", "4"),
                ("demuxer-max-bytes", "33554432"),
            ] {
                set_option(&api, handle, name, value);
            }

            if unsafe { (api.initialize)(handle) } < 0 {
                return Err(CreateError::Transient);
            }

            let mut init = mpv_d3d11_init_params {
                device: device.as_raw(),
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
            let rc =
                unsafe { (api.render_context_create)(&mut render, handle, params.as_mut_ptr()) };
            if rc < 0 || render.is_null() {
                return Err(CreateError::Transient);
            }
            guard.render = render;

            let instance = Self {
                loaded,
                handle,
                render,
                device,
                context,
                textures: None,
            };
            guard.disarm();
            Ok(instance)
        }

        fn api(&self) -> MpvApi {
            self.loaded.api
        }

        fn command(&self, cmd: &str) -> bool {
            match CString::new(cmd) {
                Ok(c) => unsafe { (self.api().command_string)(self.handle, c.as_ptr()) >= 0 },
                Err(_) => false,
            }
        }

        fn get_double(&self, name: &str) -> Option<f64> {
            let name = CString::new(name).ok()?;
            let mut v: f64 = 0.0;
            let rc = unsafe {
                (self.api().get_property)(
                    self.handle,
                    name.as_ptr(),
                    MPV_FORMAT_DOUBLE,
                    &mut v as *mut _ as *mut c_void,
                )
            };
            (rc >= 0).then_some(v)
        }

        fn get_int(&self, name: &str) -> Option<i64> {
            let name = CString::new(name).ok()?;
            let mut v: i64 = 0;
            let rc = unsafe {
                (self.api().get_property)(
                    self.handle,
                    name.as_ptr(),
                    MPV_FORMAT_INT64,
                    &mut v as *mut _ as *mut c_void,
                )
            };
            (rc >= 0).then_some(v)
        }

        fn get_flag(&self, name: &str) -> bool {
            let Ok(name) = CString::new(name) else {
                return false;
            };
            let mut v: i32 = 0;
            let rc = unsafe {
                (self.api().get_property)(
                    self.handle,
                    name.as_ptr(),
                    MPV_FORMAT_FLAG,
                    &mut v as *mut _ as *mut c_void,
                )
            };
            rc >= 0 && v != 0
        }

        /// Next event, waiting at most `timeout`. Copies out the fields
        /// we need (the event struct is only valid until the next
        /// wait_event call). Returns None on MPV_EVENT_NONE / null.
        fn next_event(&self, timeout: Duration) -> Option<Event> {
            let ev = unsafe {
                (self.api().wait_event)(self.handle, timeout.as_secs_f64())
            };
            if ev.is_null() {
                return None;
            }
            let (event_id, error, data) = unsafe { ((*ev).event_id, (*ev).error, (*ev).data) };
            let mut event = Event {
                id: event_id,
                error,
                entry_id: None,
                end_reason: None,
            };
            if !data.is_null() {
                match event_id {
                    MPV_EVENT_START_FILE => {
                        event.entry_id =
                            Some(unsafe { (*(data as *const mpv_event_start_file)).playlist_entry_id });
                    }
                    MPV_EVENT_END_FILE => {
                        let end = unsafe { &*(data as *const mpv_event_end_file) };
                        event.entry_id = Some(end.playlist_entry_id);
                        event.end_reason = Some(end.reason);
                    }
                    _ => {}
                }
            }
            (event_id != MPV_EVENT_NONE).then_some(event)
        }

        fn drain_events(&self) {
            while self.next_event(Duration::ZERO).is_some() {}
        }

        fn frame_ready(&self) -> bool {
            let flags = unsafe { (self.api().render_context_update)(self.render) };
            flags & MPV_RENDER_UPDATE_FRAME != 0
        }

        fn render_into(&self, tex: &ID3D11Texture2D) -> bool {
            let mut fbo = mpv_d3d11_fbo { tex: tex.as_raw() };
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
            let rc =
                unsafe { (self.api().render_context_render)(self.render, params.as_mut_ptr()) };
            unsafe { (self.api().render_context_report_swap)(self.render) };
            rc >= 0
        }

        /// Get (creating or recreating as needed) render+staging textures
        /// of exactly `w`x`h`.
        fn textures(
            &mut self,
            w: u32,
            h: u32,
        ) -> Option<(ID3D11Texture2D, ID3D11Texture2D)> {
            if let Some((tw, th, rt, staging)) = &self.textures {
                if *tw == w && *th == h {
                    return Some((rt.clone(), staging.clone()));
                }
            }
            let rt = create_texture(
                &self.device,
                w,
                h,
                D3D11_USAGE_DEFAULT,
                (D3D11_BIND_RENDER_TARGET | D3D11_BIND_SHADER_RESOURCE).0 as u32,
                0,
            )?;
            let staging = create_texture(
                &self.device,
                w,
                h,
                D3D11_USAGE_STAGING,
                0,
                D3D11_CPU_ACCESS_READ.0 as u32,
            )?;
            self.textures = Some((w, h, rt.clone(), staging.clone()));
            Some((rt, staging))
        }

        fn extract(&mut self, path: &PathBuf) -> Outcome {
            // command_string is the only load route in the FFI, so the
            // path must survive as a quoted UTF-8 string. Non-UTF8 paths
            // and embedded newlines cannot be represented safely.
            let Some(path_str) = path.to_str() else {
                return Outcome::Failed;
            };
            if path_str.contains(['\n', '\r']) {
                return Outcome::Failed;
            }
            let escaped = path_str.replace('\\', "\\\\").replace('"', "\\\"");

            self.drain_events();
            let deadline = Instant::now() + FILE_TIMEOUT;
            if !self.command(&format!("loadfile \"{escaped}\" replace")) {
                return Outcome::Failed;
            }
            let (outcome, may_be_loaded) = self.extract_loaded(deadline);
            // Unload before the next file whatever happened, and consume
            // the resulting END_FILE here so it cannot be mistaken for
            // the next file's. (Entry-id filtering in extract_loaded is
            // the second line of defence.) Skipped when the file already
            // ended with an error: `stop` would produce no event and the
            // drain would just burn its timeout on every bad file.
            if may_be_loaded && !matches!(outcome, Outcome::InstanceDead) {
                self.stop_and_drain();
            } else {
                self.drain_events();
            }
            outcome
        }

        /// Returns the outcome plus whether a file may still be loaded
        /// (and therefore needs `stop` before the next request).
        fn extract_loaded(&mut self, deadline: Instant) -> (Outcome, bool) {
            // ---- wait for FILE_LOADED --------------------------------
            let mut entry_id: Option<i64> = None;
            loop {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    // Timed out; the file may still finish loading, so
                    // the caller must `stop` it.
                    return (Outcome::Failed, true);
                };
                match self.next_event(remaining.min(Duration::from_millis(250))) {
                    None => continue,
                    Some(ev) => match ev.id {
                        MPV_EVENT_SHUTDOWN => return (Outcome::InstanceDead, false),
                        MPV_EVENT_START_FILE => entry_id = ev.entry_id,
                        MPV_EVENT_FILE_LOADED => break,
                        MPV_EVENT_END_FILE => {
                            // Ignore stale END_FILEs from the previous
                            // file; ours ends the attempt (bad format,
                            // missing file, no playable stream...) and
                            // nothing is loaded anymore.
                            if entry_id.is_some() && ev.entry_id == entry_id {
                                return (Outcome::Failed, false);
                            }
                        }
                        _ => {}
                    },
                }
            }

            // ---- stream info ------------------------------------------
            // No selected video track (audio-only file): `vid` reads
            // back as "no", so the int64 get fails.
            if self.get_int("vid").is_none() {
                return (Outcome::Failed, true);
            }
            let (vw, vh) = match (self.get_int("dwidth"), self.get_int("dheight")) {
                (Some(w), Some(h)) if w > 0 && h > 0 => (w as u32, h as u32),
                _ => match (self.get_int("width"), self.get_int("height")) {
                    (Some(w), Some(h)) if w > 0 && h > 0 => (w as u32, h as u32),
                    _ => (16, 9),
                },
            };
            let (out_w, out_h) = fit_box(vw, vh);
            let Some((rt, staging)) = self.textures(out_w, out_h) else {
                return (Outcome::Failed, true);
            };

            let duration = self.get_double("duration").filter(|d| *d > 0.0);
            let target = match duration {
                // 10% in, clamped to 1..=10 s; for very short files the
                // lower clamp shrinks so we never seek past the end.
                Some(d) => (d * 0.1).clamp(1.0f64.min(d * 0.5), 10.0),
                None => 1.0,
            };

            // ---- get a frame at the target position -------------------
            if target >= 0.05 {
                // Consume the initial frame first so its update flag is
                // not mistaken for the seek frame's. Bounded wait: if it
                // is slow, seek anyway (the seeking check below covers
                // a late initial frame).
                let consume_deadline = (Instant::now() + FIRST_FRAME_WAIT).min(deadline);
                if self.wait_frame(consume_deadline, entry_id, false) == Wait::Ready {
                    if !self.render_into(&rt) {
                        return (Outcome::InstanceDead, false);
                    }
                }
                if Instant::now() >= deadline {
                    return (Outcome::Failed, true);
                }
                if !self.command(&format!("seek {target:.3} absolute")) {
                    return (Outcome::Failed, true);
                }
                match self.wait_frame(deadline, entry_id, true) {
                    Wait::Ready | Wait::RenderAnyway => {}
                    Wait::Failed => return (Outcome::Failed, true),
                    Wait::Dead => return (Outcome::InstanceDead, false),
                }
            } else {
                match self.wait_frame(deadline, entry_id, false) {
                    Wait::Ready | Wait::RenderAnyway => {}
                    Wait::Failed => return (Outcome::Failed, true),
                    Wait::Dead => return (Outcome::InstanceDead, false),
                }
            }
            if !self.render_into(&rt) {
                return (Outcome::InstanceDead, false);
            }

            // ---- read back --------------------------------------------
            match self.readback(&rt, &staging, out_w, out_h) {
                Some(image) => (Outcome::Image(image), true),
                None => (Outcome::Failed, true),
            }
        }

        /// Poll for a renderable frame until `deadline`, draining events
        /// meanwhile. With `after_seek`, also require the seek to have
        /// finished (`seeking` false or PLAYBACK_RESTART seen) so a late
        /// pre-seek frame is not taken for the seek result.
        fn wait_frame(&self, deadline: Instant, entry_id: Option<i64>, after_seek: bool) -> Wait {
            let mut restart_at: Option<Instant> = None;
            // Handle one event; Some(wait) ends the wait.
            let handle = |ev: Event, restart_at: &mut Option<Instant>| -> Option<Wait> {
                match ev.id {
                    MPV_EVENT_SHUTDOWN => Some(Wait::Dead),
                    MPV_EVENT_PLAYBACK_RESTART => {
                        if restart_at.is_none() {
                            *restart_at = Some(Instant::now());
                        }
                        None
                    }
                    MPV_EVENT_END_FILE if ev.entry_id == entry_id => match ev.end_reason {
                        // keep-open holds the last frame: render what
                        // mpv has.
                        Some(MPV_END_FILE_REASON_EOF) if after_seek => {
                            Some(Wait::RenderAnyway)
                        }
                        _ => Some(Wait::Failed),
                    },
                    _ => None,
                }
            };
            loop {
                // Drain pending events without blocking.
                while let Some(ev) = self.next_event(Duration::ZERO) {
                    if let Some(wait) = handle(ev, &mut restart_at) {
                        return wait;
                    }
                }

                if self.frame_ready() {
                    if !after_seek || restart_at.is_some() || !self.get_flag("seeking") {
                        return Wait::Ready;
                    }
                } else if let Some(at) = restart_at {
                    // Seek finished but no update flag: give it a short
                    // grace period, then render the current frame anyway.
                    if at.elapsed() >= RESTART_GRACE {
                        return Wait::RenderAnyway;
                    }
                }

                if Instant::now() >= deadline {
                    return Wait::Failed;
                }
                // Short sleep that also wakes early on the next event;
                // that event is handled, not discarded.
                if let Some(ev) = self.next_event(Duration::from_millis(10)) {
                    if let Some(wait) = handle(ev, &mut restart_at) {
                        return wait;
                    }
                }
            }
        }

        fn readback(
            &self,
            rt: &ID3D11Texture2D,
            staging: &ID3D11Texture2D,
            w: u32,
            h: u32,
        ) -> Option<ThumbImage> {
            let rt_res: ID3D11Resource = rt.cast().ok()?;
            let staging_res: ID3D11Resource = staging.cast().ok()?;
            unsafe {
                self.context.CopyResource(&staging_res, &rt_res);
                self.context.Flush();
            }
            let mut mapped = D3D11_MAPPED_SUBRESOURCE::default();
            unsafe {
                self.context
                    .Map(&staging_res, 0, D3D11_MAP_READ, 0, Some(&mut mapped))
                    .ok()?;
            }
            // Copy out honoring RowPitch (which may exceed w*4), forcing
            // alpha opaque. Top row first, no flip (see ThumbImage).
            let row_bytes = (w * 4) as usize;
            let mut bgra = vec![0u8; row_bytes * h as usize];
            let pitch = mapped.RowPitch as usize;
            if !mapped.pData.is_null() && pitch >= row_bytes {
                for y in 0..h as usize {
                    let src = unsafe {
                        std::slice::from_raw_parts(
                            (mapped.pData as *const u8).add(y * pitch),
                            row_bytes,
                        )
                    };
                    let dst = &mut bgra[y * row_bytes..(y + 1) * row_bytes];
                    dst.copy_from_slice(src);
                    for px in dst.chunks_exact_mut(4) {
                        px[3] = 255;
                    }
                }
            }
            unsafe { self.context.Unmap(&staging_res, 0) };
            if mapped.pData.is_null() || pitch < row_bytes {
                return None;
            }
            Some(ThumbImage {
                width: w,
                height: h,
                bgra,
            })
        }

        fn stop_and_drain(&self) {
            self.command("stop");
            // Wait briefly for the END_FILE that `stop` produces (with
            // keep-open the file is still loaded after EOF, so there is
            // one). Bounded: a missing END_FILE only costs STOP_WAIT,
            // and entry-id filtering protects the next file regardless.
            let deadline = Instant::now() + STOP_WAIT;
            loop {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    break;
                };
                match self.next_event(remaining) {
                    Some(ev) if ev.id == MPV_EVENT_END_FILE => break,
                    Some(_) => continue,
                    None => break,
                }
            }
            self.drain_events();
        }
    }

    impl Drop for ThumbMpv {
        fn drop(&mut self) {
            // Render context must be freed before the handle is destroyed.
            unsafe {
                if !self.render.is_null() {
                    (self.api().render_context_free)(self.render);
                }
                if !self.handle.is_null() {
                    (self.api().terminate_destroy)(self.handle);
                }
            }
        }
    }

    /// Destroys a half-built instance on early return from `create`.
    struct HandleGuard {
        api: MpvApi,
        handle: *mut mpv_handle,
        render: *mut mpv_render_context,
    }

    impl HandleGuard {
        fn disarm(&mut self) {
            self.handle = std::ptr::null_mut();
            self.render = std::ptr::null_mut();
        }
    }

    impl Drop for HandleGuard {
        fn drop(&mut self) {
            unsafe {
                if !self.render.is_null() {
                    (self.api.render_context_free)(self.render);
                }
                if !self.handle.is_null() {
                    (self.api.terminate_destroy)(self.handle);
                }
            }
        }
    }

    #[derive(PartialEq)]
    enum Wait {
        /// Update flag set (and seek finished, if applicable).
        Ready,
        /// No flag, but mpv holds a frame worth rendering (EOF with
        /// keep-open, or seek restarted without flagging).
        RenderAnyway,
        Failed,
        Dead,
    }

    #[derive(Clone, Copy)]
    struct Event {
        id: i32,
        #[allow(dead_code)]
        error: i32,
        entry_id: Option<i64>,
        end_reason: Option<i32>,
    }

    fn set_option(api: &MpvApi, handle: *mut mpv_handle, name: &str, value: &str) {
        if let (Ok(n), Ok(v)) = (CString::new(name), CString::new(value)) {
            unsafe { (api.set_option_string)(handle, n.as_ptr(), v.as_ptr()) };
        }
    }

    fn create_device() -> Option<(ID3D11Device, ID3D11DeviceContext)> {
        // Hardware first; WARP fallback so thumbnails still work on
        // machines without a usable GPU (software decode + WARP render).
        for driver in [D3D_DRIVER_TYPE_HARDWARE, D3D_DRIVER_TYPE_WARP] {
            let mut device: Option<ID3D11Device> = None;
            let mut context: Option<ID3D11DeviceContext> = None;
            let levels = [D3D_FEATURE_LEVEL_11_0];
            let rc = unsafe {
                D3D11CreateDevice(
                    None,
                    driver,
                    HMODULE::default(),
                    D3D11_CREATE_DEVICE_BGRA_SUPPORT,
                    Some(&levels),
                    D3D11_SDK_VERSION,
                    Some(&mut device),
                    None::<*mut D3D_FEATURE_LEVEL>,
                    Some(&mut context),
                )
            };
            if rc.is_ok() {
                if let (Some(device), Some(context)) = (device, context) {
                    return Some((device, context));
                }
            }
        }
        None
    }

    fn create_texture(
        device: &ID3D11Device,
        w: u32,
        h: u32,
        usage: windows::Win32::Graphics::Direct3D11::D3D11_USAGE,
        bind_flags: u32,
        cpu_access_flags: u32,
    ) -> Option<ID3D11Texture2D> {
        let desc = D3D11_TEXTURE2D_DESC {
            Width: w,
            Height: h,
            MipLevels: 1,
            ArraySize: 1,
            // Non-sRGB BGRA8, as required by mpv's D3D11 fbo contract.
            Format: DXGI_FORMAT_B8G8R8A8_UNORM,
            SampleDesc: DXGI_SAMPLE_DESC {
                Count: 1,
                Quality: 0,
            },
            Usage: usage,
            BindFlags: bind_flags,
            CPUAccessFlags: cpu_access_flags,
            MiscFlags: 0,
        };
        let mut tex: Option<ID3D11Texture2D> = None;
        unsafe {
            device
                .CreateTexture2D(&desc, None, Some(&mut tex))
                .ok()?;
        }
        tex
    }

    /// Fit `vw`x`vh` into the thumbnail box preserving aspect ratio.
    /// Small videos are upscaled to fill the box so sidebar entries have
    /// uniform size. Result dimensions are even and at least 2.
    fn fit_box(vw: u32, vh: u32) -> (u32, u32) {
        let scale = (BOX_W as f64 / vw as f64).min(BOX_H as f64 / vh as f64);
        let w = ((vw as f64 * scale).round() as u32).clamp(2, BOX_W) & !1;
        let h = ((vh as f64 * scale).round() as u32).clamp(2, BOX_H) & !1;
        (w.max(2), h.max(2))
    }
}
