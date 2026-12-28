//! Sidebar video thumbnails, extracted in memory only.
//!
//! Two or three below-normal-priority background threads each own a
//! reusable libmpv instance (software decode, own D3D11 device).
//! The app submits only the visible sidebar window plus a prefetch
//! margin, in priority order; scrolling re-ranks the pending queue
//! and prunes stale off-screen work, so opening a 1000+ file folder
//! never queues the whole folder behind the first screen. Each job
//! loads paused, keyframe-seeks near the start, renders one frame
//! into an offscreen BGRA8 texture fitted into a 576x576 box, copies
//! it to a staging texture and reads the pixels back.
//!
//! The mpv instances run with `config=no`, no subtitle/audio
//! tracks, empty shader/ICC cache dirs and no log file. The only
//! disk write is the optional JPEG cache (`thumb_cache`). The
//! app owns the bounded in-memory cache and may re-request an
//! evicted thumbnail when it scrolls back into view.

use std::collections::HashSet;
use std::path::PathBuf;

/// One extracted thumbnail frame.
///
/// `bgra` is tightly packed BGRA8 (B, G, R, A byte order, matching
/// `DXGI_FORMAT_B8G8R8A8_UNORM`), row stride `width * 4`, top row
/// first. Alpha is forced to 255 for every pixel, so the buffer is
/// valid as premultiplied D2D input as-is. No vertical flip is
/// needed: D3D11 textures are top-row-first and mpv's D3D11 render
/// API draws upright into the target.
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

/// Rank for one-off requests outside a priority window.
#[cfg(test)]
const LOW_RANK: usize = usize::MAX / 2;
/// Pending cap. A visible+prefetch window is far smaller; this only
/// bounds pathological callers.
const MAX_PENDING: usize = 192;

struct QueuedThumb {
    path: PathBuf,
    rank: usize,
    seq: u64,
}

/// Small priority queue for thumbnail jobs. The window is tiny
/// (visible rows + prefetch), so a Vec with min-rank pop is cheaper
/// and simpler than a heap that cannot re-rank in place.
#[derive(Default)]
struct ThumbQueue {
    jobs: Vec<QueuedThumb>,
    queued: HashSet<PathBuf>,
    next_seq: u64,
}

impl ThumbQueue {
    #[cfg(test)]
    fn request(&mut self, path: PathBuf) -> bool {
        if self.queued.contains(&path) || self.jobs.len() >= MAX_PENDING {
            return false;
        }
        self.queued.insert(path.clone());
        let seq = self.next_seq;
        self.next_seq += 1;
        self.jobs.push(QueuedThumb { path, rank: LOW_RANK, seq });
        true
    }

    /// Make `paths` (best first) the pending window: re-rank jobs
    /// already queued, enqueue missing ones, and prune pending jobs
    /// outside the window so fast scrolling cannot leave workers
    /// extracting rows the user has already passed. Paths in
    /// `blocked_a`/`blocked_b` (in flight / awaiting drain) are not
    /// duplicated.
    fn prioritize(
        &mut self,
        paths: &[PathBuf],
        blocked_a: &HashSet<PathBuf>,
        blocked_b: &HashSet<PathBuf>,
    ) {
        let wanted: HashSet<&PathBuf> = paths.iter().collect();
        self.jobs.retain(|job| wanted.contains(&job.path));
        self.queued.retain(|path| wanted.contains(path));
        for (rank, path) in paths.iter().enumerate() {
            if blocked_a.contains(path) || blocked_b.contains(path) {
                continue;
            }
            if let Some(job) = self.jobs.iter_mut().find(|job| &job.path == path) {
                job.rank = rank;
            } else if self.jobs.len() < MAX_PENDING {
                self.queued.insert(path.clone());
                let seq = self.next_seq;
                self.next_seq += 1;
                self.jobs.push(QueuedThumb {
                    path: path.clone(),
                    rank,
                    seq,
                });
            }
        }
    }

    fn has_exempt(&self, exempt: &HashSet<PathBuf>) -> bool {
        self.jobs.iter().any(|job| exempt.contains(&job.path))
    }

    fn pop_best_exempt(&mut self, exempt: &HashSet<PathBuf>) -> Option<PathBuf> {
        let idx = self
            .jobs
            .iter()
            .enumerate()
            .filter(|(_, job)| exempt.contains(&job.path))
            .min_by_key(|(_, job)| (job.rank, job.seq))
            .map(|(idx, _)| idx)?;
        let job = self.jobs.swap_remove(idx);
        self.queued.remove(&job.path);
        Some(job.path)
    }

    fn pop_best(&mut self) -> Option<PathBuf> {
        let idx = self
            .jobs
            .iter()
            .enumerate()
            .min_by_key(|(_, job)| (job.rank, job.seq))
            .map(|(idx, _)| idx)?;
        let job = self.jobs.swap_remove(idx);
        self.queued.remove(&job.path);
        Some(job.path)
    }

    fn is_empty(&self) -> bool {
        self.jobs.is_empty()
    }
}

/// Handle to the thumbnail background workers.
///
/// Cheap to create: threads start immediately but libmpv instances
/// and D3D11 devices are created lazily on first use, so `start`
/// never blocks and never fails. If the DLL cannot be loaded, every
/// request simply completes with `None`.
///
/// Dropping the worker asks the threads to exit: each finishes at
/// most the file it is currently processing (bounded by the
/// per-file timeout), discards the pending queue and tears its mpv
/// instance down. Drop does not join, so it never blocks the UI.
pub struct ThumbWorker {
    #[cfg(windows)]
    shared: std::sync::Arc<win::Shared>,
    #[cfg(not(windows))]
    stub: std::sync::Mutex<StubState>,
}

#[cfg(not(windows))]
#[derive(Default)]
struct StubState {
    seen: HashSet<PathBuf>,
    results: Vec<(PathBuf, Option<ThumbImage>)>,
}

impl ThumbWorker {
    /// Start the workers. `dll_path` is the `libmpv-2.dll` to load
    /// (same one the main player uses). After each completed
    /// thumbnail the worker posts `msg` to `hwnd_raw`; the UI
    /// thread should then call [`ThumbWorker::drain`]. Pass
    /// `hwnd_raw = 0` to disable notifications and poll instead.
    pub fn start(
        dll_path: PathBuf,
        cache_dir: PathBuf,
        disk_cache: bool,
        hwnd_raw: isize,
        msg: u32,
    ) -> Self {
        #[cfg(windows)]
        {
            Self {
                shared: win::start(dll_path, cache_dir, disk_cache, hwnd_raw, msg),
            }
        }
        #[cfg(not(windows))]
        {
            let _ = (dll_path, cache_dir, disk_cache, hwnd_raw, msg);
            Self {
                stub: std::sync::Mutex::new(StubState::default()),
            }
        }
    }

    /// Submit the current visible+prefetch window, best first.
    /// Pending work outside the window is pruned and the rest is
    /// re-ranked, so scrolling immediately redirects the workers.
    pub fn prioritize(&self, paths: Vec<PathBuf>) {
        #[cfg(windows)]
        {
            self.shared.prioritize(&paths);
        }
        #[cfg(not(windows))]
        {
            let mut stub = self.stub.lock().unwrap_or_else(|e| e.into_inner());
            for path in paths {
                if stub.seen.insert(path.clone()) {
                    stub.results.push((path, None));
                }
            }
        }
    }

    /// Turn the on-disk cache on or off (settings switch).
    pub fn set_disk_cache(&self, on: bool) {
        #[cfg(windows)]
        {
            self.shared.disk_cache.store(on, std::sync::atomic::Ordering::Relaxed);
        }
        #[cfg(not(windows))]
        {
            let _ = on;
        }
    }

    /// Pause/resume extraction entirely (progress drag, >1.5x
    /// playback): thumbnail decode must not fight the player/HDD.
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

    /// build-new 79: while paused for the post-load hold, these
    /// paths (selected row +/-2) may still extract, one at a
    /// time, so the rows around the click fill in before the
    /// video's first frame instead of waiting behind it.
    pub fn set_exempt(&self, paths: Vec<PathBuf>) {
        #[cfg(windows)]
        {
            self.shared.set_exempt(paths);
        }
        #[cfg(not(windows))]
        {
            let _ = paths;
        }
    }

    /// Throttle to a single active worker (e.g. >1x playback)
    /// instead of pausing outright.
    pub fn set_throttled(&self, throttled: bool) {
        #[cfg(windows)]
        {
            self.shared.set_throttled(throttled);
        }
        #[cfg(not(windows))]
        {
            let _ = throttled;
        }
    }

    /// Take all completed results since the last call. `None`
    /// means extraction failed — show a placeholder. Drained
    /// buffers are owned by the caller; workers retain nothing.
    pub fn drain(&self) -> Vec<(PathBuf, Option<ThumbImage>)> {
        #[cfg(windows)]
        {
            self.shared.drain()
        }
        #[cfg(not(windows))]
        {
            let mut stub = self.stub.lock().unwrap_or_else(|e| e.into_inner());
            let results = std::mem::take(&mut stub.results);
            for (path, _) in &results {
                stub.seen.remove(path);
            }
            results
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
    use super::{PathBuf, ThumbImage, ThumbQueue};
    use crate::mpv_ffi::*;
    use std::collections::HashSet;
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
    /// stacked sidebar sizes; the UI center-crops to the row box.
    /// Worst case 576x576x4 = ~1.32MB per thumbnail in memory,
    /// bounded by the app-side LRU cache.
    const BOX_W: u32 = 576;
    const BOX_H: u32 = 576;
    /// Undrained-results cap (UI normally drains on every
    /// notification); oldest result is dropped beyond it so pixels
    /// cannot pile up. Dropped paths may be requested again.
    const MAX_RESULTS: usize = 128;
    /// Total budget per file, loadfile through readback. A slow or
    /// corrupt file must not occupy a worker for long while the
    /// visible rows wait.
    const FILE_TIMEOUT: Duration = Duration::from_secs(5);
    /// After PLAYBACK_RESTART, how long to still wait for the
    /// render update flag before rendering whatever frame mpv holds.
    const RESTART_GRACE: Duration = Duration::from_millis(200);


    /// `mpv_event_start_file` from client.h.
    #[repr(C)]
    struct mpv_event_start_file {
        playlist_entry_id: i64,
    }

    #[derive(Default)]
    struct State {
        queue: ThumbQueue,
        in_flight: HashSet<PathBuf>,
        /// Completed but not yet drained (dedup only; pixels are in
        /// `results` and ownership passes to the app on drain).
        ready: HashSet<PathBuf>,
        results: Vec<(PathBuf, Option<ThumbImage>)>,
        shutdown: bool,
        paused: bool,
        /// build-new 79: paths allowed to extract while paused
        /// (selected row +/-2 during the post-load hold).
        exempt: HashSet<PathBuf>,
        /// build-new 79: in-flight paths the latest window no
        /// longer wants; workers abort them at the next event
        /// slice instead of fighting the new video for the HDD.
        cancelled: HashSet<PathBuf>,
        throttled: bool,
        active: usize,
        workers: usize,
    }

    impl State {
        fn active_limit(&self) -> usize {
            if self.paused {
                // Exempt rows still run, but only one at a time:
                // they share the disk with the opening video.
                if self.queue.has_exempt(&self.exempt) { 1 } else { 0 }
            } else if self.throttled {
                1
            } else {
                self.workers.max(1)
            }
        }
    }

    pub struct Shared {
        state: Mutex<State>,
        cond: Condvar,
        pub disk_cache: std::sync::atomic::AtomicBool,
        cache_dir: PathBuf,
    }

    impl Shared {
        fn lock(&self) -> MutexGuard<'_, State> {
            // Never propagate poisoning into the UI thread or kill
            // a worker over a panic elsewhere; state is plain data.
            self.state.lock().unwrap_or_else(|e| e.into_inner())
        }

        pub fn prioritize(&self, paths: &[PathBuf]) {
            let mut st = self.lock();
            if st.shutdown {
                return;
            }
            // Disjoint field borrows: queue mutably, dedup sets shared.
            let State {
                queue,
                in_flight,
                ready,
                ..
            } = &mut *st;
            queue.prioritize(paths, in_flight, ready);
            // build-new 79: in-flight extractions outside the new
            // window are cancelled; ones back inside are revived.
            let wanted: HashSet<&PathBuf> = paths.iter().collect();
            st.cancelled.retain(|path| !wanted.contains(path));
            for path in st.in_flight.clone() {
                if !wanted.contains(&path) {
                    st.cancelled.insert(path);
                }
            }
            drop(st);
            self.cond.notify_all();
        }

        pub fn drain(&self) -> Vec<(PathBuf, Option<ThumbImage>)> {
            let mut st = self.lock();
            let results = std::mem::take(&mut st.results);
            for (path, _) in &results {
                st.ready.remove(path);
            }
            results
        }

        pub fn shutdown(&self) {
            self.lock().shutdown = true;
            self.cond.notify_all();
        }

        pub fn set_paused(&self, paused: bool) {
            self.lock().paused = paused;
            self.cond.notify_all();
        }

        pub fn set_exempt(&self, paths: Vec<PathBuf>) {
            self.lock().exempt = paths.into_iter().collect();
            self.cond.notify_all();
        }

        fn is_cancelled(&self, path: &PathBuf) -> bool {
            self.lock().cancelled.contains(path)
        }

        /// Cancelled work leaves no result: the app must not
        /// record it as a failure/retry.
        fn finish_cancelled(&self, path: PathBuf) {
            let mut st = self.lock();
            st.in_flight.remove(&path);
            st.cancelled.remove(&path);
            st.active = st.active.saturating_sub(1);
            drop(st);
            self.cond.notify_all();
        }

        pub fn set_throttled(&self, throttled: bool) {
            self.lock().throttled = throttled;
            self.cond.notify_all();
        }

        fn finish(&self, path: PathBuf, image: Option<ThumbImage>) {
            let mut st = self.lock();
            st.in_flight.remove(&path);
            st.active = st.active.saturating_sub(1);
            if st.results.len() >= MAX_RESULTS {
                let (dropped, _) = st.results.remove(0);
                st.ready.remove(&dropped);
            }
            st.ready.insert(path.clone());
            st.results.push((path, image));
            drop(st);
            // A slot may have opened for a throttled/paused queue.
            self.cond.notify_all();
        }
    }

    fn worker_count() -> usize {
        // 3 parallel extractors on a normal desktop CPU, 2 on
        // small machines. More would fight playback and thrash an
        // HDD with simultaneous seeks; each worker is below-normal
        // priority and single-threaded lavc decode.
        match std::thread::available_parallelism() {
            Ok(n) if n.get() >= 6 => 3,
            _ => 2,
        }
    }

    pub fn start(
        dll_path: PathBuf,
        cache_dir: PathBuf,
        disk_cache: bool,
        hwnd_raw: isize,
        msg: u32,
    ) -> Arc<Shared> {
        let workers = worker_count();
        let shared = Arc::new(Shared {
            state: Mutex::new(State {
                workers,
                ..State::default()
            }),
            cond: Condvar::new(),
            disk_cache: std::sync::atomic::AtomicBool::new(disk_cache),
            cache_dir,
        });
        for i in 0..workers {
            let worker_shared = Arc::clone(&shared);
            let worker_dll = dll_path.clone();
            // If spawning fails the handle still works; remaining
            // workers drain the queue. Practically unreachable.
            let _ = std::thread::Builder::new()
                .name(format!("glassview-thumbs-{i}"))
                .spawn(move || worker_loop(worker_shared, worker_dll, hwnd_raw, msg, i == 0));
        }
        shared
    }

    fn worker_loop(
        shared: Arc<Shared>,
        dll_path: PathBuf,
        hwnd_raw: isize,
        msg: u32,
        prune_first: bool,
    ) {
        // Below-normal priority: thumbnail decode must never
        // starve playback/input on the UI thread.
        unsafe {
            use windows::Win32::System::Threading::{
                GetCurrentThread, SetThreadPriority, THREAD_PRIORITY_BELOW_NORMAL,
            };
            let _ = SetThreadPriority(GetCurrentThread(), THREAD_PRIORITY_BELOW_NORMAL);
        }
        // mpv/D3D11 do not strictly need COM on this thread (no
        // audio, no hwdec), but initializing MTA is cheap insurance
        // for any COM use inside libmpv.
        let com_ok = unsafe { CoInitializeEx(None, COINIT_MULTITHREADED).is_ok() };

        let mut extractor = Extractor::new(dll_path);
        if prune_first {
            crate::thumb_cache::prune(&shared.cache_dir, crate::thumb_cache::cap_bytes());
        }
        loop {
            let path = {
                let mut st = shared.lock();
                loop {
                    if st.shutdown {
                        drop(st);
                        drop(extractor);
                        if com_ok {
                            unsafe { CoUninitialize() };
                        }
                        return;
                    }
                    if st.active < st.active_limit() && !st.queue.is_empty() {
                        let exempt = st.exempt.clone();
                        let popped = if st.paused {
                            st.queue.pop_best_exempt(&exempt)
                        } else {
                            st.queue.pop_best()
                        };
                        if let Some(path) = popped {
                            st.in_flight.insert(path.clone());
                            st.active += 1;
                            break path;
                        }
                    }
                    st = shared
                        .cond
                        .wait(st)
                        .unwrap_or_else(|e| e.into_inner());
                }
            };

            // A panic while processing one file must not kill the
            // worker. The mpv instance is discarded afterwards (its
            // state is unknown) and recreated for the next file.
            if shared.is_cancelled(&path) {
                shared.finish_cancelled(path);
                continue;
            }
            let cancel_path = path.clone();
            let cancel_shared = Arc::clone(&shared);
            let cancelled = move || cancel_shared.is_cancelled(&cancel_path);
            let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                let entry = if shared.disk_cache.load(std::sync::atomic::Ordering::Relaxed) {
                    crate::thumb_cache::entry_path(&shared.cache_dir, &path)
                } else {
                    None
                };
                if let Some(image) = entry.as_deref().and_then(crate::thumb_cache::load) {
                    return Some(image);
                }
                let image = extractor.extract(&path, &cancelled);
                if let (Some(entry), Some(image)) = (&entry, &image) {
                    crate::thumb_cache::store(entry, image);
                }
                image
            }));
            let image = match result {
                Ok(image) => image,
                Err(_) => {
                    extractor.reset();
                    None
                }
            };

            if shared.is_cancelled(&path) {
                // Superseded while extracting: discard, no
                // failure record, no disk-cache write happened
                // for a cancelled extract (extract returns None
                // early; a completed image is simply dropped).
                shared.finish_cancelled(path);
                continue;
            }
            shared.finish(path, image);
            if hwnd_raw != 0 {
                // The window may already be destroyed if a worker
                // outlived it; PostMessageW then fails harmlessly.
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

        fn extract(&mut self, path: &PathBuf, cancelled: &dyn Fn() -> bool) -> Option<ThumbImage> {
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
            match inst.extract(path, cancelled) {
                Outcome::Image(image) => Some(image),
                Outcome::Cancelled => None,
                Outcome::InstanceDead => {
                    self.instance = None;
                    None
                }
                Outcome::Failed => {
                    // build-new 90: software decode failed (4K /
                    // AV1 / HEVC 10bit can time out single-
                    // threaded); retry this file once with
                    // hardware decode. Normal files never touch
                    // hwdec, so playback contention is unchanged;
                    // only the failures pay for the second try.
                    if cancelled() {
                        return None;
                    }
                    let inst = self.instance.as_mut()?;
                    inst.set_hwdec(true);
                    let retry = inst.extract(path, cancelled);
                    inst.set_hwdec(false);
                    match retry {
                        Outcome::Image(image) => Some(image),
                        Outcome::InstanceDead => {
                            self.instance = None;
                            None
                        }
                        Outcome::Failed | Outcome::Cancelled => None,
                    }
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
        /// build-new 79: window moved on; aborted early.
        Cancelled,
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
            // player's GPU/hwdec sessions (2-3 thumbnail instances
            // plus the player would multiply driver decode queues
            // and can stutter playback). Parallelism comes from the
            // worker pool instead: one lavc thread each, lowres
            // decode where the codec supports it, loop filter and
            // other quality-only work skipped — a 576px thumbnail
            // does not need full-quality reconstruction.
            for (name, value) in [
                ("config", "no"),
                ("load-scripts", "no"),
                ("vo", "libmpv"),
                ("hwdec", "no"),
                ("ao", "null"),
                ("aid", "no"),
                ("sid", "no"),
                // build-new 52: open straight at 40% (no first
                // frame decode + seek) and never scan the folder
                // for external files.
                ("start", "40%"),
                ("sub-auto", "no"),
                ("audio-file-auto", "no"),
                ("cover-art-auto", "no"),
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
                ("vd-lavc-threads", "1"),
                ("vd-lavc-lowres", "1"),
                ("vd-lavc-skiploopfilter", "all"),
                ("vd-lavc-fast", "yes"),
                ("cache", "no"),
                ("demuxer-readahead-secs", "0"),
                ("demuxer-max-bytes", "8388608"),
                ("demuxer-max-back-bytes", "1048576"),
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

        /// build-new 90: toggle hardware decode for the retry
        /// pass. Set before loadfile so it applies to the new
        /// file; zero-copy matches the main player (frames stay
        /// on the GPU into the D3D11 render context). mpv falls
        /// back to software by itself for unsupported codecs.
        fn set_hwdec(&self, on: bool) {
            if on {
                self.command("set d3d11va-zero-copy yes");
                self.command("set hwdec d3d11va");
            } else {
                self.command("set hwdec no");
            }
        }

        fn command(&self, cmd: &str) -> bool {
            match CString::new(cmd) {
                Ok(c) => unsafe { (self.api().command_string)(self.handle, c.as_ptr()) >= 0 },
                Err(_) => false,
            }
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

        fn extract(&mut self, path: &PathBuf, cancelled: &dyn Fn() -> bool) -> Outcome {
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
            // Playlist entry ids increase monotonically. Remember
            // the current one so events from the previous file
            // (which we no longer stop/drain) can be told apart
            // from this load's events even if they arrive late.
            let prev_entry_id = self.get_int("playlist-entry-id").unwrap_or(-1);
            let deadline = Instant::now() + FILE_TIMEOUT;
            if !self.command(&format!("raw loadfile \"{escaped}\" replace")) {
                return Outcome::Failed;
            }
            let outcome = self.extract_loaded(deadline, prev_entry_id, cancelled);
            // No `stop` + END_FILE drain between files: that wait
            // cost up to 500ms per thumbnail. The next loadfile
            // `replace` unloads this file, and entry-id filtering
            // in extract_loaded ignores its stale END_FILE.
            self.drain_events();
            outcome
        }

        fn extract_loaded(&mut self, deadline: Instant, prev_entry_id: i64, cancelled: &dyn Fn() -> bool) -> Outcome {
            // ---- wait for FILE_LOADED --------------------------------
            let mut entry_id: Option<i64> = None;
            loop {
                let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
                    return Outcome::Failed;
                };
                if cancelled() {
                    self.command("stop");
                    return Outcome::Cancelled;
                }
                match self.next_event(remaining.min(Duration::from_millis(50))) {
                    None => continue,
                    Some(ev) => match ev.id {
                        MPV_EVENT_SHUTDOWN => return Outcome::InstanceDead,
                        MPV_EVENT_START_FILE => {
                            if ev.entry_id.map(|id| id > prev_entry_id).unwrap_or(false) {
                                entry_id = ev.entry_id;
                            }
                        }
                        MPV_EVENT_FILE_LOADED => {
                            // Only ours: a stale FILE_LOADED from a
                            // previous timed-out load has no accepted
                            // START_FILE yet.
                            if entry_id.is_some() {
                                break;
                            }
                        }
                        MPV_EVENT_END_FILE => {
                            // Ignore stale END_FILEs from the previous
                            // file; ours ends the attempt (bad format,
                            // missing file, no playable stream...) and
                            // nothing is loaded anymore.
                            if entry_id.is_some() && ev.entry_id == entry_id {
                                return Outcome::Failed;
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
                return Outcome::Failed;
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
                return Outcome::Failed;
            };

            // ---- the file opens at `start=40%` ------------------------
            match self.wait_frame(deadline, entry_id, cancelled) {
                Wait::Ready | Wait::RenderAnyway => {}
                Wait::Failed => return Outcome::Failed,
                Wait::Dead => return Outcome::InstanceDead,
                Wait::Cancelled => {
                    self.command("stop");
                    return Outcome::Cancelled;
                }
            }
            if !self.render_into(&rt) {
                return Outcome::InstanceDead;
            }

            // ---- read back --------------------------------------------
            match self.readback(&rt, &staging, out_w, out_h) {
                Some(image) => Outcome::Image(image),
                None => Outcome::Failed,
            }
        }

        /// Poll until the start position has been reached
        /// (PLAYBACK_RESTART) and a frame is renderable.
        fn wait_frame(&self, deadline: Instant, entry_id: Option<i64>, cancelled: &dyn Fn() -> bool) -> Wait {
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
                        Some(MPV_END_FILE_REASON_EOF) => {
                            Some(Wait::RenderAnyway)
                        }
                        _ => Some(Wait::Failed),
                    },
                    _ => None,
                }
            };
            loop {
                if cancelled() {
                    return Wait::Cancelled;
                }
                // Drain pending events without blocking.
                while let Some(ev) = self.next_event(Duration::ZERO) {
                    if let Some(wait) = handle(ev, &mut restart_at) {
                        return wait;
                    }
                }

                if self.frame_ready() {
                    if restart_at.is_some() {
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
                if let Some(ev) = self.next_event(Duration::from_millis(5)) {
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
        Cancelled,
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


#[cfg(test)]
mod tests {
    use super::*;

    fn paths(names: &[&str]) -> Vec<PathBuf> {
        names.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn queue_pops_visible_window_in_priority_order() {
        let mut q = ThumbQueue::default();
        let empty = HashSet::new();
        q.prioritize(&paths(&["c.mp4", "a.mp4", "b.mp4"]), &empty, &empty);
        assert_eq!(q.pop_best(), Some(PathBuf::from("c.mp4")));
        assert_eq!(q.pop_best(), Some(PathBuf::from("a.mp4")));
        assert_eq!(q.pop_best(), Some(PathBuf::from("b.mp4")));
        assert_eq!(q.pop_best(), None);
    }

    #[test]
    fn queue_reranks_and_prunes_stale_window() {
        let mut q = ThumbQueue::default();
        let empty = HashSet::new();
        q.prioritize(&paths(&["a.mp4", "b.mp4", "c.mp4"]), &empty, &empty);
        // User scrolls: c becomes visible, a/b fall out of window.
        q.prioritize(&paths(&["c.mp4", "d.mp4"]), &empty, &empty);
        assert_eq!(q.pop_best(), Some(PathBuf::from("c.mp4")));
        assert_eq!(q.pop_best(), Some(PathBuf::from("d.mp4")));
        assert_eq!(q.pop_best(), None, "stale a/b must be pruned");
    }

    #[test]
    fn queue_dedups_in_flight_and_ready() {
        let mut q = ThumbQueue::default();
        let in_flight: HashSet<PathBuf> = paths(&["a.mp4"]).into_iter().collect();
        let ready: HashSet<PathBuf> = paths(&["b.mp4"]).into_iter().collect();
        q.prioritize(&paths(&["a.mp4", "b.mp4", "c.mp4"]), &in_flight, &ready);
        assert_eq!(q.pop_best(), Some(PathBuf::from("c.mp4")));
        assert_eq!(q.pop_best(), None);
        // After drain/eviction the app may request it again.
        assert!(q.request(PathBuf::from("a.mp4")));
        assert!(!q.request(PathBuf::from("a.mp4")));
    }
}
