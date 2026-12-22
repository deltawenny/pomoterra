//! A compact Pomodoro timer with configurable rules and scheduled breaks.
rust_i18n::i18n!("locales", fallback = "en");

mod audio;
mod components;
mod i18n;
mod icons;
mod persistence;
mod store;

#[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
mod desktop;
#[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
use components::choose_profile;

use chrono::{Datelike, Local, Timelike};
use components::{
    GREY, Tab, config_tab, history_tab, profile_picker, quick_profile_switcher, session_note,
    settings_tab, tab_header, timer_controls, timer_display,
};
use nsh_core::prelude::*;
use persistence::Library;
use std::time::{Duration, Instant};
use store::TimerState;

#[native_module("pomoterra/native")]
fn native(registry: &mut Registry) {
    registry.assets(icons::ASSETS);
    registry.register::<App>();
}

/// Commit completed sessions and the new checkpoint together; retry on failure.
fn flush_completed(timer: Signal<TimerState>, library: Signal<Library>, profile_id: i64) {
    let state = timer.get();
    if state.completed.is_empty() {
        return;
    }
    let data = library.get();
    let Some(profile) = data.profiles.iter().find(|p| p.id == profile_id) else {
        return;
    };
    let Some(database) = data.database.as_ref() else {
        return;
    };
    if let Err(error) = database.record_and_checkpoint(profile, &state) {
        library.update(|data| data.error = error);
        return;
    }
    timer.update(|state| state.completed.clear());
    match database.sessions() {
        Ok(sessions) => library.update(|data| {
            data.sessions = sessions;
            data.error.clear();
        }),
        Err(error) => library.update(|data| data.error = error),
    }
}

/// Retry failed checkpoints even when the timer is paused. Keep the last
/// successful snapshot separate from the current timer state.
fn checkpoint(
    state: &TimerState,
    id: i64,
    library: Signal<Library>,
    saved: Signal<Option<(i64, String)>>,
    failed: Signal<Option<String>>,
) {
    // A completion and its checkpoint belong to the same transaction.
    if !state.completed.is_empty() {
        return;
    }
    let Ok(json) = serde_json::to_string(state) else {
        return;
    };
    if saved.get_untracked().as_ref() == Some(&(id, json.clone())) {
        return;
    }
    if let Some(database) = library.get_untracked().database.as_ref() {
        match database.save_timer(id, state) {
            Ok(()) => {
                saved.set(Some((id, json)));
                if let Some(error) = failed.get_untracked() {
                    failed.set(None);
                    library.update(|data| {
                        if data.error == error {
                            data.error.clear();
                        }
                    });
                }
            }
            Err(error) => {
                failed.set(Some(error.clone()));
                library.update(|data| data.error = error);
            }
        }
    }
}

/// Minimum desktop content size in logical pixels, also used at startup.
/// Native window decorations are added by each platform, not included here.
pub const MIN_WINDOW_SIZE: (i32, i32) = (340, 552);

// NSH 0.10 creates the visible window asynchronously, after building its
// content. Install GTK tray integration on that window, not the hidden host.
#[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
fn install_desktop() {
    use nsh_platform_linux::gtk4::{self as gtk, prelude::*};

    let deadline = Instant::now() + Duration::from_secs(10);
    gtk::glib::timeout_add(Duration::from_millis(50), move || {
        for widget in gtk::Window::list_toplevels() {
            if let Ok(window) = widget.downcast::<gtk::Window>()
                && !window.is::<gtk::ApplicationWindow>()
                && window.title().as_deref() == Some("Pomoterra")
            {
                desktop::install(&window);
                return gtk::glib::ControlFlow::Break;
            }
        }
        if Instant::now() >= deadline {
            gtk::glib::ControlFlow::Break
        } else {
            gtk::glib::ControlFlow::Continue
        }
    });
}

/// The operating system supplies the window chrome.
#[component]
pub fn App() -> impl IntoElement {
    use nsh_core::{desktop::WindowAttributes, element::desktop as windowing};
    let dimensions = size(px(MIN_WINDOW_SIZE.0 as f32), px(MIN_WINDOW_SIZE.1 as f32));
    let mut attributes = WindowAttributes::default();
    attributes.min_size = Some(Some(dimensions));
    attributes.close_on_press = Some(false);
    windowing::window()
        .id("main")
        .title("Pomoterra")
        .default_size(dimensions)
        .attributes(attributes)
        .content(|| {
            let window = windowing::current_window();
            let close_window = window.clone();
            window.on_close_press(move |_| {
                #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
                if desktop::close_to_tray() && desktop::tray_available() {
                    close_window.hide();
                    return;
                }
                windowing::quit();
            });
            app_content()
        })
}

fn app_content() -> impl IntoElement {
    #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
    install_desktop();

    let mut loaded = Library::load();
    let active_id = loaded
        .database
        .as_ref()
        .and_then(|db| db.selected())
        .filter(|id| loaded.profiles.iter().any(|p| p.id == *id))
        .or_else(|| loaded.profiles.first().map(|p| p.id))
        .unwrap_or(0);
    let mut initial_timer = TimerState::default();
    if let Some(saved) = loaded.paused_timers.remove(&active_id) {
        initial_timer = saved;
    } else if let Some(profile) = loaded.profiles.iter().find(|p| p.id == active_id) {
        initial_timer.configure(|rules| *rules = profile.rules.clone());
    }
    let library = signal(loaded);
    i18n::provide(library);
    let active = signal(active_id);
    let timer = signal(initial_timer);
    #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
    effect(move || desktop::update_settings(&library.get().settings));
    #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
    effect(move || desktop::update_timer(&timer.get(), &library.get(), active.get()));
    // Observe only rule changes, not each countdown tick, before writing SQLite.
    let saved_rules = signal(timer.get().rules.clone());
    effect(move || {
        let rules = timer.get().rules.clone();
        if saved_rules.get() != rules {
            saved_rules.set(rules.clone());
            library.update(|data| {
                if data
                    .profiles
                    .iter()
                    .find(|p| p.id == active.get())
                    .is_some_and(|p| p.rules != rules)
                {
                    data.edit(active.get(), |profile| profile.rules = rules);
                }
            });
        }
    });
    // Checkpoint whenever displayed seconds or other progress changes. Ignore
    // running/deadline (not serialized), avoiding writes on every 200 ms tick.
    let saved_progress = signal(None::<(i64, String)>);
    let failed_checkpoint = signal(None::<String>);
    effect(move || {
        checkpoint(
            &timer.get(),
            active.get(),
            library,
            saved_progress,
            failed_checkpoint,
        )
    });
    let window = nsh_core::element::desktop::current_window();
    let announcements = signal(true);
    let selected = signal(Tab::Timer);

    set_interval(Duration::from_millis(200), move || {
        #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
        if let Some(id) = desktop::take_profile_request() {
            // Ignore stale menu entries and selecting the already-active profile.
            if id != active.get() && library.get().settings.quick_profiles.contains(&id) {
                choose_profile(timer, library, active, id);
            }
        }
        #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
        if let Some(running) = desktop::take_playback_request()
            && timer.get().running != running
        {
            timer.update(|state| state.toggle(Instant::now()));
        }
        if timer.get().running {
            let mut finished = false;
            let mut finished_phase = None;
            timer.update(|state| {
                let now = Instant::now();
                let phase = state.phase;
                finished = state.tick(now);
                if finished {
                    finished_phase = Some(phase);
                }
                let local = Local::now();
                state.check_special_break(
                    local.date_naive().num_days_from_ce(),
                    local.hour() * 60 + local.minute(),
                    now,
                );
            });
            if let Some(phase) = finished_phase {
                let settings = library.get().settings;
                if announcements.get() {
                    audio::play_completion();
                    announce_for_accessibility(
                        i18n::Language::from_preference(&settings.language).translate(
                            match phase {
                                store::Phase::Focus => "focus_complete",
                                store::Phase::Break => "break_complete",
                            },
                        ),
                    );
                }
                let show = match phase {
                    store::Phase::Focus => settings.show_after_focus,
                    store::Phase::Break => settings.show_after_break,
                };
                if show {
                    window.focus();
                }
                #[cfg(all(feature = "native", not(feature = "gpui"), target_os = "linux"))]
                {
                    if settings.system_notifications {
                        desktop::notify_completion(
                            phase,
                            i18n::Language::from_preference(&library.get().settings.language),
                        );
                    }
                }
                let continue_next = match phase {
                    store::Phase::Focus => settings.continue_after_focus,
                    store::Phase::Break => settings.continue_after_break,
                };
                if continue_next {
                    timer.update(|state| state.toggle(Instant::now()));
                }
            }
        }
        // Also catches completion discovered by pause and retries failed writes.
        if !timer.get().completed.is_empty() {
            flush_completed(timer, library, active.get());
        }
        checkpoint(
            &timer.get(),
            active.get(),
            library,
            saved_progress,
            failed_checkpoint,
        );
    });

    view()
        .flex_1()
        .bg(rgb(0xffffff))
        .text_color(rgb(GREY))
        .p_safe_area()
        .child(tab_header(selected, timer))
        .child(when(
            move || !library.get().error.is_empty(),
            move || {
                text(move || library.get().error.clone())
                    .text_size(px(12.0))
                    .text_color(rgb(0xb34230))
                    .px(px(16.0))
                    .py(px(8.0))
            },
        ))
        .child(
            view()
                .flex_1()
                .style_when(move || selected.get() != Tab::Settings, |s| s.hidden())
                .child(nsh_core::element::scroll().flex_1().child(settings_tab(
                    timer,
                    library,
                    active,
                    announcements,
                ))),
        )
        .child(
            view()
                .flex_1()
                .style_when(move || selected.get() != Tab::History, |s| s.hidden())
                .child(history_tab(library)),
        )
        .child(
            view()
                .flex_1()
                .style_when(move || selected.get() != Tab::Config, |s| s.hidden())
                .child(
                    nsh_core::element::scroll()
                        .flex_1()
                        .child(config_tab(timer, library, active)),
                ),
        )
        .child(
            view()
                .flex_1()
                .style_when(move || selected.get() != Tab::Timer, |s| s.hidden())
                .child(
                    view()
                        .px(px(16.0))
                        .pt(px(8.0))
                        .flex_shrink_0()
                        .child(profile_picker(timer, library, active, || {}))
                        .child(quick_profile_switcher(timer, library, active)),
                )
                .child(timer_display(timer))
                .child(
                    view()
                        .px(px(16.0))
                        .pb(px(17.0))
                        .flex_shrink_0()
                        .gap(px(18.0))
                        .child(session_note(timer))
                        .child(timer_controls(timer, announcements)),
                ),
        )
}
