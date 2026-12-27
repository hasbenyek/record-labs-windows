//! Embedded Record Labs application icons (512x512 PNG + multi-size Windows ICO).

use image::ImageFormat;

pub const APP_ICON_PNG: &[u8] = include_bytes!("../../../assets/icons/record-labs-icon.png");
pub const APP_ICON_ICO: &[u8] = include_bytes!("../../../assets/icons/record-labs-icon.ico");

/// Decodes the embedded square app icon into tight RGBA8 pixels + `(width, height)`.
pub fn decode_app_icon_rgba() -> Result<(Vec<u8>, u32, u32), String> {
    let img = image::load_from_memory_with_format(APP_ICON_PNG, ImageFormat::Png)
        .map_err(|e| format!("failed to decode embedded app icon PNG: {e}"))?
        .to_rgba8();
    let (w, h) = img.dimensions();
    Ok((img.into_raw(), w, h))
}

/// Returns an `iced::window::Icon` built from the embedded Record Labs PNG icon.
pub fn window_icon() -> Option<iced::window::Icon> {
    let (rgba, w, h) = decode_app_icon_rgba().ok()?;
    iced::window::icon::from_rgba(rgba, w, h).ok()
}

/// Returns an `iced::widget::image::Handle` for displaying the Record Labs logo inside UI views.
pub fn icon_handle() -> iced::widget::image::Handle {
    iced::widget::image::Handle::from_bytes(APP_ICON_PNG)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_png_and_ico_are_valid_and_non_empty() {
        let (rgba, w, h) = decode_app_icon_rgba().unwrap();
        assert_eq!(w, 512);
        assert_eq!(h, 512);
        assert_eq!(rgba.len(), 512 * 512 * 4);
        assert!(APP_ICON_ICO.len() > 1024);
        // ICO reserved/type header: 0x0000, 0x0001
        assert_eq!(&APP_ICON_ICO[..4], &[0, 0, 1, 0]);
    }
}
