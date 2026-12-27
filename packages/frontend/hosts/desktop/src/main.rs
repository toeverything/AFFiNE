//! `affine-desktop`: the native AFFiNE desktop app.

#![forbid(unsafe_code)]

#[cfg(not(target_arch = "wasm32"))]
fn main() {
    let args = affine_desktop_host::launch::LaunchArgs::parse(std::env::args().skip(1));
    if let Err(error) = affine_desktop_host::platform::run(args, None) {
        eprintln!("AFFiNE could not start: {error:#}");
        std::process::exit(1);
    }
}

#[cfg(target_arch = "wasm32")]
fn main() {}
