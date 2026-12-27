//! Thin FFI over libmpv's client + render APIs, loaded dynamically from
//! `dll/libmpv-2.dll` (build-new 47; root layout still works).
//!
//! Dynamic loading keeps the shell startable (with a clear error) when the
//! DLL is missing, and makes the pinned-kernel policy explicit: we only
//! ever load the DLL shipped in our own folder, never a system mpv.
//!
//! Constants and struct layouts verified against mpv v0.42.0 headers
//! (`include/mpv/client.h`, `render.h`, `render_d3d11.h`):
//! - client API version 2.6
//! - `MPV_RENDER_API_TYPE_D3D11` is the string `"d3d11"`
//! - `MPV_RENDER_PARAM_D3D11_INIT_PARAMS = 21`, `..._D3D11_FBO = 22`
//! - `mpv_d3d11_init_params { void *device }` (ID3D11Device*)
//! - `mpv_d3d11_fbo { void *tex }` (ID3D11Texture2D*, render-target bind,
//!   USAGE_DEFAULT, no MSAA/array/mips, BGRA8/RGBA8/RGB10A2/RGBA16F,
//!   no sRGB formats)

#![allow(non_camel_case_types, dead_code)]

use std::ffi::{c_char, c_int, c_void};

pub type mpv_handle = c_void;
pub type mpv_render_context = c_void;

pub const MPV_RENDER_PARAM_INVALID: c_int = 0;
pub const MPV_RENDER_PARAM_API_TYPE: c_int = 1;
pub const MPV_RENDER_PARAM_BLOCK_FOR_TARGET_TIME: c_int = 12;
pub const MPV_RENDER_PARAM_D3D11_INIT_PARAMS: c_int = 21;
pub const MPV_RENDER_PARAM_D3D11_FBO: c_int = 22;

pub const MPV_RENDER_API_TYPE_D3D11: &str = "d3d11";

/// `mpv_render_context_update()` return flag: a new frame is ready.
pub const MPV_RENDER_UPDATE_FRAME: u64 = 1;

#[repr(C)]
pub struct mpv_render_param {
    pub type_: c_int,
    pub data: *mut c_void,
}

#[repr(C)]
pub struct mpv_d3d11_init_params {
    pub device: *mut c_void, // ID3D11Device*
}

#[repr(C)]
pub struct mpv_d3d11_fbo {
    pub tex: *mut c_void, // ID3D11Texture2D*
}

pub type FnMpvCreate = unsafe extern "C" fn() -> *mut mpv_handle;
pub type FnMpvInitialize = unsafe extern "C" fn(*mut mpv_handle) -> c_int;
pub type FnMpvTerminateDestroy = unsafe extern "C" fn(*mut mpv_handle);
pub type FnMpvSetOptionString =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
pub type FnMpvSetPropertyString =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, *const c_char) -> c_int;
pub type FnMpvCommandString = unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> c_int;
/// Real libmpv async command (client.h): NULL-terminated argv.
/// There is no mpv_command_string_async export (build-new 77
/// invented it; load() failed and nothing played).
pub type FnMpvCommandAsync =
    unsafe extern "C" fn(*mut mpv_handle, u64, *const *const c_char) -> c_int;
pub type FnMpvSetPropertyAsync =
    unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int, *mut c_void) -> c_int;
pub type FnMpvObserveProperty =
    unsafe extern "C" fn(*mut mpv_handle, u64, *const c_char, c_int) -> c_int;
pub type FnMpvClientApiVersion = unsafe extern "C" fn() -> u64;
pub type FnMpvErrorString = unsafe extern "C" fn(c_int) -> *const c_char;
pub type FnMpvRenderContextCreate = unsafe extern "C" fn(
    *mut *mut mpv_render_context,
    *mut mpv_handle,
    *mut mpv_render_param,
) -> c_int;
pub type FnMpvRenderContextRender =
    unsafe extern "C" fn(*mut mpv_render_context, *mut mpv_render_param) -> c_int;
pub type FnMpvRenderContextUpdate = unsafe extern "C" fn(*mut mpv_render_context) -> u64;
pub type FnMpvRenderContextReportSwap = unsafe extern "C" fn(*mut mpv_render_context);
pub type FnMpvRenderContextFree = unsafe extern "C" fn(*mut mpv_render_context);
pub type FnMpvRenderContextSetUpdateCallback = unsafe extern "C" fn(
    *mut mpv_render_context,
    Option<unsafe extern "C" fn(*mut c_void)>,
    *mut c_void,
);

// Property formats (mpv_format in client.h).
pub const MPV_FORMAT_NONE: c_int = 0;
pub const MPV_FORMAT_STRING: c_int = 1;
pub const MPV_FORMAT_FLAG: c_int = 3;
pub const MPV_FORMAT_INT64: c_int = 4;
pub const MPV_FORMAT_DOUBLE: c_int = 5;

// Event ids (mpv_event_id in client.h).
pub const MPV_EVENT_NONE: c_int = 0;
pub const MPV_EVENT_SHUTDOWN: c_int = 1;
pub const MPV_EVENT_LOG_MESSAGE: c_int = 2;
pub const MPV_EVENT_START_FILE: c_int = 6;
pub const MPV_EVENT_END_FILE: c_int = 7;
pub const MPV_EVENT_FILE_LOADED: c_int = 8;
pub const MPV_EVENT_PLAYBACK_RESTART: c_int = 21;
pub const MPV_EVENT_COMMAND_REPLY: c_int = 5;
pub const MPV_EVENT_PROPERTY_CHANGE: c_int = 22;

/// `mpv_event_property` from client.h.
#[repr(C)]
pub struct mpv_event_property {
    pub name: *const c_char,
    pub format: c_int,
    pub data: *mut c_void,
}

/// `mpv_event` from client.h.
#[repr(C)]
pub struct mpv_event {
    pub event_id: c_int,
    pub error: c_int,
    pub reply_userdata: u64,
    pub data: *mut c_void,
}

/// `mpv_event_log_message` from client.h.
#[repr(C)]
pub struct mpv_event_log_message {
    pub prefix: *const c_char,
    pub level: *const c_char,
    pub text: *const c_char,
    pub log_level: c_int,
}

pub type FnMpvRequestLogMessages =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char) -> c_int;

/// `mpv_event_end_file` from client.h (reason: 0 EOF, 2 stop, 3 quit,
/// 4 error, 5 redirect).
#[repr(C)]
pub struct mpv_event_end_file {
    pub reason: c_int,
    pub error: c_int,
    pub playlist_entry_id: i64,
    pub playlist_insert_id: i64,
    pub playlist_insert_num_entries: c_int,
}

pub const MPV_END_FILE_REASON_EOF: c_int = 0;
pub const MPV_END_FILE_REASON_ERROR: c_int = 4;

pub type FnMpvGetProperty =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
pub type FnMpvSetProperty =
    unsafe extern "C" fn(*mut mpv_handle, *const c_char, c_int, *mut c_void) -> c_int;
pub type FnMpvWaitEvent = unsafe extern "C" fn(*mut mpv_handle, f64) -> *mut mpv_event;
pub type FnMpvSetWakeupCallback = unsafe extern "C" fn(
    *mut mpv_handle,
    Option<unsafe extern "C" fn(*mut c_void)>,
    *mut c_void,
);
pub type FnMpvFree = unsafe extern "C" fn(*mut c_void);

#[derive(Clone, Copy)]
pub struct MpvApi {
    pub create: FnMpvCreate,
    pub initialize: FnMpvInitialize,
    pub terminate_destroy: FnMpvTerminateDestroy,
    pub set_option_string: FnMpvSetOptionString,
    pub set_property_string: FnMpvSetPropertyString,
    pub command_string: FnMpvCommandString,
    pub command_async: FnMpvCommandAsync,
    pub set_property_async: FnMpvSetPropertyAsync,
    pub observe_property: FnMpvObserveProperty,
    pub client_api_version: FnMpvClientApiVersion,
    pub error_string: FnMpvErrorString,
    pub render_context_create: FnMpvRenderContextCreate,
    pub render_context_render: FnMpvRenderContextRender,
    pub render_context_update: FnMpvRenderContextUpdate,
    pub render_context_report_swap: FnMpvRenderContextReportSwap,
    pub render_context_free: FnMpvRenderContextFree,
    pub render_context_set_update_callback: FnMpvRenderContextSetUpdateCallback,
    pub get_property: FnMpvGetProperty,
    pub set_property: FnMpvSetProperty,
    pub wait_event: FnMpvWaitEvent,
    pub set_wakeup_callback: FnMpvSetWakeupCallback,
    pub free: FnMpvFree,
    pub request_log_messages: FnMpvRequestLogMessages,
}

#[cfg(windows)]
mod loader {
    use super::*;
    use std::os::windows::ffi::OsStrExt;
    use std::path::Path;
    use windows::core::{PCSTR, PCWSTR};
    use windows::Win32::Foundation::HMODULE;
    use windows::Win32::System::LibraryLoader::{
        GetProcAddress, LoadLibraryExW, LOAD_LIBRARY_SEARCH_DEFAULT_DIRS,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR, LOAD_LIBRARY_SEARCH_USER_DIRS,
    };

    pub struct LoadedMpv {
        _module: HMODULE,
        pub api: MpvApi,
    }

    pub fn load(dll_path: &Path) -> Result<LoadedMpv, String> {
        let wide: Vec<u16> = dll_path
            .as_os_str()
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // DLL_LOAD_DIR first: libmpv's 114 dependencies resolve
        // from the folder libmpv itself sits in (dll/ in the
        // build-new 47 layout, root in the old layout), ahead of
        // any same-named copy elsewhere. Default + user dirs
        // (dll/ registered in main) cover the rest.
        let module = unsafe {
            LoadLibraryExW(
                PCWSTR(wide.as_ptr()),
                None,
                LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR
                    | LOAD_LIBRARY_SEARCH_DEFAULT_DIRS
                    | LOAD_LIBRARY_SEARCH_USER_DIRS,
            )
        }
        .map_err(|e| format!("LoadLibraryExW({}) failed: {e}", dll_path.display()))?;

        macro_rules! sym {
            ($name:literal, $ty:ty) => {{
                let proc = unsafe {
                    GetProcAddress(module, PCSTR(concat!($name, "\0").as_ptr()))
                };
                match proc {
                    Some(p) => unsafe { std::mem::transmute::<_, $ty>(p) },
                    None => return Err(format!("libmpv-2.dll missing export {}", $name)),
                }
            }};
        }

        let api = MpvApi {
            create: sym!("mpv_create", FnMpvCreate),
            initialize: sym!("mpv_initialize", FnMpvInitialize),
            terminate_destroy: sym!("mpv_terminate_destroy", FnMpvTerminateDestroy),
            set_option_string: sym!("mpv_set_option_string", FnMpvSetOptionString),
            set_property_string: sym!("mpv_set_property_string", FnMpvSetPropertyString),
            command_string: sym!("mpv_command_string", FnMpvCommandString),
            command_async: sym!("mpv_command_async", FnMpvCommandAsync),
            set_property_async: sym!("mpv_set_property_async", FnMpvSetPropertyAsync),
            observe_property: sym!("mpv_observe_property", FnMpvObserveProperty),
            client_api_version: sym!("mpv_client_api_version", FnMpvClientApiVersion),
            error_string: sym!("mpv_error_string", FnMpvErrorString),
            render_context_create: sym!(
                "mpv_render_context_create",
                FnMpvRenderContextCreate
            ),
            render_context_render: sym!(
                "mpv_render_context_render",
                FnMpvRenderContextRender
            ),
            render_context_update: sym!(
                "mpv_render_context_update",
                FnMpvRenderContextUpdate
            ),
            render_context_report_swap: sym!(
                "mpv_render_context_report_swap",
                FnMpvRenderContextReportSwap
            ),
            render_context_free: sym!("mpv_render_context_free", FnMpvRenderContextFree),
            render_context_set_update_callback: sym!(
                "mpv_render_context_set_update_callback",
                FnMpvRenderContextSetUpdateCallback
            ),
            get_property: sym!("mpv_get_property", FnMpvGetProperty),
            set_property: sym!("mpv_set_property", FnMpvSetProperty),
            wait_event: sym!("mpv_wait_event", FnMpvWaitEvent),
            set_wakeup_callback: sym!("mpv_set_wakeup_callback", FnMpvSetWakeupCallback),
            free: sym!("mpv_free", FnMpvFree),
            request_log_messages: sym!("mpv_request_log_messages", FnMpvRequestLogMessages),
        };
        Ok(LoadedMpv {
            _module: module,
            api,
        })
    }
}

#[cfg(windows)]
pub use loader::{load, LoadedMpv};
