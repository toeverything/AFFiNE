//! The windowing platform of the native desktop app.

#[cfg(target_os = "macos")]
mod macos;
#[cfg(not(target_os = "macos"))]
mod stub;

#[cfg(target_os = "macos")]
pub use macos::run;
#[cfg(not(target_os = "macos"))]
pub use stub::run;

/// Host wall time in Unix milliseconds, read through the UI platform clock.
pub fn unix_ms() -> i64 {
    ui::system_now()
        .duration_since(std::time::UNIX_EPOCH)
        .ok()
        .and_then(|elapsed| i64::try_from(elapsed.as_millis()).ok())
        .unwrap_or(0)
}
