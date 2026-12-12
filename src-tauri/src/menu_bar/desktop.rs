use super::{Image, Item, Rendered, Runtime, Status, badge, title};

// Windows has no inline title. Linux panels may omit labels or tooltips.
// Keep the same summary in the native menu on both platforms.
pub(super) fn render_tray<R: Runtime>(
    item: &Item<R>,
    logo: Image<'static>,
    visible: bool,
    status: Status,
    prior: Option<Rendered>,
) -> tauri::Result<Option<Rendered>> {
    let tray = &item.tray;
    if !visible {
        if prior.is_some() {
            tray.set_visible(false)?;
        }
        return Ok(None);
    }
    let quota_changed = prior.is_none_or(|last| last.status.remaining != status.remaining);
    let speed = title(status.tps);
    if quota_changed {
        // Back the monochrome glyph with a light disk for both light and dark panels.
        let icon = badge(&logo, status.remaining, false);
        let mut pixels = icon.rgba().to_vec();
        let center = icon.width() as f32 / 2.0;
        for (index, pixel) in pixels.chunks_exact_mut(4).enumerate() {
            let x = (index % icon.width() as usize) as f32 + 0.5 - center;
            let y = (index / icon.width() as usize) as f32 + 0.5 - center;
            if x.hypot(y) < center - 4.0 {
                let alpha = pixel[3] as u16;
                for channel in &mut pixel[..3] {
                    *channel = ((*channel as u16 * alpha + 255 * (255 - alpha)) / 255) as u8;
                }
                pixel[3] = 255;
            }
        }
        tray.set_icon(Some(Image::new_owned(pixels, icon.width(), icon.height())))?;
    }
    if quota_changed || prior.is_none_or(|last| title(last.status.tps) != speed) {
        let mut text = format!("{} · {speed}", item.name);
        if let Some(remaining) = status.remaining {
            text.push_str(&format!(" · 剩余 {:.0}%", remaining * 100.0));
        }
        item.summary.set_text(&text)?;
        #[cfg(windows)]
        tray.set_tooltip(Some(&text))?;
        #[cfg(target_os = "linux")]
        tray.set_title(Some(&speed))?;
    }
    if prior.is_none() {
        tray.set_visible(true)?;
    }
    Ok(Some(Rendered { status }))
}
