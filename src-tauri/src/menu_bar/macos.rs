use super::{Image, Item, Rendered, Runtime, SPEED_UNIT, Status, badge, title};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor,
    NSForegroundColorAttributeName,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSMutableCopying, NSRange};

fn style_speed_unit(tray: &tray_icon::TrayIcon) {
    let Some(button) =
        MainThreadMarker::new().and_then(|marker| tray.ns_status_item()?.button(marker))
    else {
        return;
    };
    let attributed = button.attributedTitle().mutableCopy();
    let Some(start) = attributed.length().checked_sub(SPEED_UNIT.len()) else {
        return;
    };
    // AppKit expects an NSColor value for foregroundColor. The range is in UTF-16 units.
    unsafe {
        attributed.addAttribute_value_range(
            NSForegroundColorAttributeName,
            &NSColor::secondaryLabelColor(),
            NSRange::new(start, SPEED_UNIT.len()),
        );
    }
    button.setAttributedTitle(&attributed);
}

fn status_bar_is_dark(tray: &tray_icon::TrayIcon) -> Option<bool> {
    let button = tray.ns_status_item()?.button(MainThreadMarker::new()?)?;
    let appearance = button.effectiveAppearance();
    // These AppKit names are process-lifetime constants.
    let dark_aqua = unsafe { NSAppearanceNameDarkAqua };
    let preferred = NSArray::from_slice(&[unsafe { NSAppearanceNameAqua }, dark_aqua]);
    appearance
        .bestMatchFromAppearancesWithNames(&preferred)
        .map(|name| &*name == dark_aqua)
}

pub(super) fn render_tray<R: Runtime>(
    item: &Item<R>,
    logo: Image<'static>,
    visible: bool,
    status: Status,
    prior: Option<Rendered>,
) -> tauri::Result<Option<Rendered>> {
    item.tray
        .with_inner_tray_icon(move |native| -> tauri::Result<Option<Rendered>> {
            let showing = native.ns_status_item().is_some();
            if !visible {
                if showing {
                    native.set_visible(false)?;
                }
                return Ok(None);
            }
            if !showing {
                native.set_visible(true)?;
            }
            if let Some(item) = native.ns_status_item()
                && !item.isVisible()
            {
                item.setVisible(true);
            }
            let dark =
                status_bar_is_dark(native).unwrap_or_else(|| prior.is_some_and(|drawn| drawn.dark));
            if !showing
                || prior.is_none_or(|drawn| {
                    drawn.dark != dark || drawn.status.remaining != status.remaining
                })
            {
                let image = badge(&logo, status.remaining, dark);
                // 36 Retina pixels are 18 points. Keep the ring aligned with other status items.
                let icon = tray_icon::Icon::from_rgba_with_scale(
                    image.rgba().to_vec(),
                    image.width(),
                    image.height(),
                    2.0,
                )?;
                native.set_icon(Some(icon))?;
            }
            let text = title(status.tps);
            if !showing
                || prior.is_none_or(|drawn| drawn.dark != dark || title(drawn.status.tps) != text)
            {
                // Keep the plain title cached for item recreation and native hit testing.
                native.set_title(Some(text));
                style_speed_unit(native);
            }
            Ok(Some(Rendered { status, dark }))
        })?
}
