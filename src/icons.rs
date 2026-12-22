//! Lucide's typed catalog and the application's single icon renderer.
//!
//! Keep glyphs paired with the font from the same dependency version.
pub use lucide_icons::Icon;
use nsh_core::element::{AssetFile, AssetKind};
use nsh_core::prelude::*;

/// NSH serves and packages this font for generated runners and TSX entries.
pub const ASSETS: &[AssetFile] = &[AssetFile {
    uri: "asset:/@nsh-app-pomoterra/lucide.ttf",
    source: Some(concat!(env!("OUT_DIR"), "/lucide.ttf")),
    kind: AssetKind::Font,
}];

/// Draw the check directly in its box, without relying on font baseline metrics.
pub fn checkmark(color: u32, size: f32) -> nsh_core::element::Svg {
    nsh_core::element::svg(nsh_core::element::ImageSrc::svg_markup(&format!(
        r##"<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 24 24"><path d="m3 12 6 6L21 6" fill="none" stroke="#{color:06x}" stroke-width="2" stroke-linecap="round" stroke-linejoin="round"/></svg>"##,
    )))
    .w(px(size))
    .h(px(size))
    .flex_shrink_0()
    .accessibility_elements_hidden(true)
}

/// A decorative icon in a fixed square, sized in logical pixels.
/// Put the accessible action name on the enclosing control.
pub fn icon(name: Icon, color: u32, size: f32) -> View {
    view()
        .w(px(size))
        .h(px(size))
        .flex_shrink_0()
        .items_center()
        .justify_center()
        .accessibility_elements_hidden(true)
        .child(
            text(char::from(name).to_string())
                .font_family("lucide")
                .text_size(px(size))
                .text_color(rgb(color))
                .allow_font_scaling(false),
        )
}
