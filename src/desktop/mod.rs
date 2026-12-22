//! Integration for the native Linux desktop backend.
use std::sync::atomic::{AtomicBool, Ordering};

static CLOSE_TO_TRAY: AtomicBool = AtomicBool::new(true);
static SHOW_REQUESTED: AtomicBool = AtomicBool::new(false);
static TRAY_AVAILABLE: AtomicBool = AtomicBool::new(false);

pub(crate) fn tray_available() -> bool {
    TRAY_AVAILABLE.load(Ordering::Acquire)
}

pub(crate) fn update_settings(settings: &crate::persistence::AppSettings) {
    CLOSE_TO_TRAY.store(settings.close_to_tray, Ordering::Relaxed);
}

pub(crate) fn close_to_tray() -> bool {
    CLOSE_TO_TRAY.load(Ordering::Relaxed)
}

pub(crate) fn request_show() {
    SHOW_REQUESTED.store(true, Ordering::Release);
}

/// Notification services may block; never call them on the timer/UI thread.
pub(crate) fn notify_completion(phase: crate::store::Phase, language: crate::i18n::Language) {
    let body = match phase {
        crate::store::Phase::Focus => "focus_complete",
        crate::store::Phase::Break => "break_complete",
    };
    let body = language.translate(body);
    let _ = std::thread::Builder::new()
        .name("completion-notification".into())
        .spawn(move || {
            if let Err(error) = notify_rust::Notification::new()
                .summary("Pomoterra")
                .body(&body)
                .appname("Pomoterra")
                .show()
            {
                eprintln!("Unable to show session notification: {error}");
            }
        });
}

pub(crate) fn take_show_request() -> bool {
    SHOW_REQUESTED.swap(false, Ordering::AcqRel)
}

mod linux;
mod tray_image;
mod tray_menu;

pub(crate) fn take_playback_request() -> Option<bool> {
    tray_menu::take_playback_request()
}

pub(crate) fn take_profile_request() -> Option<i64> {
    tray_menu::take_profile_request()
}

pub(crate) fn update_timer(
    timer: &crate::store::TimerState,
    library: &crate::persistence::Library,
    active: i64,
) {
    tray_image::publish(timer);
    tray_menu::publish(timer, library, active);
}

pub(crate) use linux::install;
