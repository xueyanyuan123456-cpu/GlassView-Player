//! Embed the application icon (assets/app.ico, multi-size
//! 16..=256, transparent background) into the exe as resource
//! id 1, so Explorer / taskbar / Alt-Tab show it and
//! LoadIconW(instance, MAKEINTRESOURCE(1)) finds it.
//!
//! Only runs when building ON Windows FOR Windows (CI): a
//! Linux host cross-checking the windows target has no rc.exe
//! and must not fail; the icon is a link-time resource, so
//! `cargo check` never needs it.

fn main() {
    println!("cargo:rerun-if-changed=assets/app.ico");
    #[cfg(windows)]
    {
        if std::env::var("CARGO_CFG_TARGET_OS").as_deref() == Ok("windows") {
            let mut res = winres::WindowsResource::new();
            res.set_icon("assets/app.ico");
            if let Err(err) = res.compile() {
                // Fail the build loudly: a silently icon-less
                // exe is exactly the regression this prevents.
                panic!("winres icon embed failed: {err}");
            }
        }
    }
}
