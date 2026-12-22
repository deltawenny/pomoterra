//! Runs the Rust root in a GPUI host (`gpui`) or the native backend (default).

#[cfg(all(target_os = "linux", feature = "gpui"))]
use nsh_platform_gpui as platform;
#[cfg(all(target_os = "linux", not(feature = "gpui")))]
use nsh_platform_linux as platform;

#[cfg(target_os = "linux")]
fn main() -> impl std::process::Termination {
    env_logger::init();
    #[cfg(feature = "gpui")]
    platform::set_ui_sets(vec![nsh_base::registry(), nsh_app_pomoterra::registry()]);
    platform::run_app(
        platform::AppSource::Rust(
            platform::Root::of::<nsh_app_pomoterra::App>().font(lucide_icons::LUCIDE_FONT_BYTES),
        ),
        platform::AppOptions {
            title: "Pomoterra".to_owned(),
            app_id: "com.deltawenny.pomoterra".to_owned(),
            size: nsh_app_pomoterra::MIN_WINDOW_SIZE,
            ..Default::default()
        },
    )
}

#[cfg(not(target_os = "linux"))]
compile_error!("The Pomoterra desktop launcher is supported only on Linux.");
