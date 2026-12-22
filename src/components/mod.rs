//! Layout sections composed by the application root.
use nsh_core::prelude::*;
mod combobox;
mod config;
mod controls;
mod header;
mod history;
mod input;
mod profiles;
mod session_note;
mod settings;
mod timer_display;

pub(crate) use config::config_tab;
pub(crate) use controls::timer_controls;
pub(crate) use header::{Tab, tab_header};
pub(crate) use history::history_tab;
#[cfg(any(
    test,
    all(feature = "native", not(feature = "gpui"), target_os = "linux")
))]
pub(crate) use profiles::choose as choose_profile;
pub(crate) use profiles::{profile_picker, quick_profile_switcher};
pub(crate) use session_note::session_note;
pub(crate) use settings::settings_tab;
pub(crate) use timer_display::timer_display;

const BLUE: u32 = 0x0083c9;
const GREEN: u32 = 0x008c69;

fn phase_color(phase: crate::store::Phase) -> u32 {
    match phase {
        crate::store::Phase::Focus => BLUE,
        crate::store::Phase::Break => GREEN,
    }
}
pub(crate) const GREY: u32 = 0x686868;

/// Shared typography for primary section headings; catalogs supply uppercase titles.
fn section_title(label: &'static str) -> Text {
    text(crate::i18n::tr(label))
        .text_size(px(14.0))
        .font_weight(FontWeight::NORMAL)
        .text_color(rgb(0x222222))
}
