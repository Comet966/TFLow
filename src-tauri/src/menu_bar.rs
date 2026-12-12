use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use agent_usage::{
    AppearancePreferences, LIVE_TPS_INTERVAL, LIVE_TPS_WINDOW, MenuBarMode, Platform, QuotaBucket,
    UsageFilter, VisiblePlatforms,
};
use objc2_app_kit::{
    NSAppearanceCustomization, NSAppearanceNameAqua, NSAppearanceNameDarkAqua, NSColor,
    NSForegroundColorAttributeName,
};
use objc2_foundation::{MainThreadMarker, NSArray, NSMutableCopying, NSRange};
use tauri::{
    AppHandle, Manager, Runtime,
    image::Image,
    menu::{Menu, MenuItem},
    tray::{MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent},
};

use crate::{Backend, PLATFORMS};

const ICON_SIZE: usize = 36;
const LOGO_SIZE: usize = 23;
const SPEED_UNIT: &str = "TPS";

#[derive(Clone, Copy, Default, PartialEq)]
struct Status {
    tps: Option<f64>,
    remaining: Option<f64>,
}

fn badge(logo: &Image<'_>, remaining: Option<f64>, dark: bool) -> Image<'static> {
    let mut rgba = vec![0; ICON_SIZE * ICON_SIZE * 4];
    let color = if dark { [244, 247, 252] } else { [30, 47, 68] };
    let (track, available_color) = if dark {
        ([119, 144, 161], [113, 219, 169])
    } else {
        ([154, 176, 184], [22, 128, 83])
    };
    let center = ICON_SIZE as f64 / 2.0;
    let fraction = remaining.unwrap_or(0.0);
    let logo_width = logo.width() as usize;
    let logo_height = logo.height() as usize;
    let logo_offset = (ICON_SIZE - LOGO_SIZE) / 2;

    for y in 0..ICON_SIZE {
        for x in 0..ICON_SIZE {
            let dx = x as f64 + 0.5 - center;
            let dy = y as f64 + 0.5 - center;
            let distance = dx.hypot(dy);
            let angle = dx.atan2(-dy).rem_euclid(std::f64::consts::TAU);
            let ring_coverage = 1.4 - (distance - 15.25).abs();
            let pixel = &mut rgba[(y * ICON_SIZE + x) * 4..][..4];
            if ring_coverage > 0.0 {
                pixel[..3].copy_from_slice(if angle < fraction * std::f64::consts::TAU {
                    &available_color
                } else {
                    &track
                });
                pixel[3] = (ring_coverage.min(1.0) * 255.0) as u8;
            } else if (logo_offset..logo_offset + LOGO_SIZE).contains(&x)
                && (logo_offset..logo_offset + LOGO_SIZE).contains(&y)
            {
                let lx = (x - logo_offset) * logo_width / LOGO_SIZE;
                let ly = (y - logo_offset) * logo_height / LOGO_SIZE;
                pixel[..3].copy_from_slice(&color);
                pixel[3] = logo.rgba()[(ly * logo_width + lx) * 4 + 3];
            }
        }
    }
    Image::new_owned(rgba, ICON_SIZE as u32, ICON_SIZE as u32)
}

fn title(speed: Option<f64>) -> String {
    format!("{:.0} {SPEED_UNIT}", speed.unwrap_or_default().trunc())
}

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

fn remaining_quota(buckets: &[QuotaBucket]) -> Option<f64> {
    // A platform may have separate windows. Prefer the closest limit in the five-hour window.
    let minimum = |only_five_hour: bool| {
        buckets
            .iter()
            .filter(|bucket| !only_five_hour || bucket.window_minutes == Some(300))
            .map(|bucket| bucket.remaining_percent)
            .filter(|remaining| (0.0..=100.0).contains(remaining))
            .reduce(f64::min)
    };
    minimum(true)
        .or_else(|| minimum(false))
        .map(|remaining| remaining / 100.0)
}

fn visibility(
    preferences: &AppearancePreferences,
    status: &[Status; 2],
    available: [bool; 2],
    last_winner: &mut usize,
) -> [bool; 2] {
    let allowed = match preferences.visible_platforms {
        VisiblePlatforms::All => available,
        VisiblePlatforms::Codex => [available[0], false],
        VisiblePlatforms::Antigravity => [false, available[1]],
    };
    if preferences.menu_bar == MenuBarMode::Both || allowed == [false, false] {
        return allowed;
    }
    // Keep the current item on ties or when the two platforms are idle.
    let alternate = 1 - *last_winner;
    if !allowed[*last_winner]
        || (allowed[alternate] && status[alternate].tps > status[*last_winner].tps)
    {
        *last_winner = alternate;
    }
    [*last_winner == 0, *last_winner == 1]
}

#[derive(Clone, Copy)]
struct Rendered {
    status: Status,
    dark: bool,
}

fn render_tray<R: Runtime>(
    tray: &TrayIcon<R>,
    logo: Image<'static>,
    visible: bool,
    status: Status,
    prior: Option<Rendered>,
) -> tauri::Result<Option<Rendered>> {
    tray.with_inner_tray_icon(move |native| -> tauri::Result<Option<Rendered>> {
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

pub fn open_window<R: Runtime>(app: &AppHandle<R>) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn create_tray<R: Runtime>(
    app: &AppHandle<R>,
    platform: Platform,
    logo: &Image<'_>,
) -> tauri::Result<TrayIcon<R>> {
    let (id, name) = match platform {
        Platform::Codex => ("agent-usage-codex", "GPT"),
        Platform::Antigravity => ("agent-usage-antigravity", "Gemini"),
    };
    let open = MenuItem::with_id(app, "agent-usage-open", "打开 TFLow", true, None::<&str>)?;
    let quit = MenuItem::with_id(app, "agent-usage-quit", "退出 TFLow", true, None::<&str>)?;
    let menu = Menu::with_items(app, &[&open, &quit])?;
    TrayIconBuilder::with_id(id)
        .autosave_name(id)
        .menu(&menu)
        .tooltip(name)
        .icon_templated(badge(logo, None, false))
        .title(title(None))
        .show_menu_on_left_click(false)
        .on_tray_icon_event(|tray, event| {
            if matches!(
                event,
                TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                }
            ) {
                open_window(tray.app_handle());
            }
        })
        .build(app)
}

pub(super) fn attach<R: Runtime>(app: &AppHandle<R>, backend: Backend) -> tauri::Result<()> {
    let logos = [
        Image::from_bytes(include_bytes!("../icons/tray-gpt.png"))?,
        Image::from_bytes(include_bytes!("../icons/tray-gemini.png"))?,
    ];
    let trays = std::array::from_fn::<_, 2, _>(|index| {
        let platform = PLATFORMS[index];
        match create_tray(app, platform, &logos[index]) {
            Ok(tray) => Some(tray),
            Err(error) => {
                eprintln!("TFLow {platform:?} menu bar item failed to initialize: {error}");
                None
            }
        }
    });
    let available = trays.each_ref().map(Option::is_some);
    if available == [false, false] {
        return Ok(());
    }
    app.on_menu_event(|app, event| match event.id().as_ref() {
        "agent-usage-open" => open_window(app),
        "agent-usage-quit" => app.exit(0),
        _ => (),
    });

    tauri::async_runtime::spawn_blocking(move || {
        let mut status = [Status::default(); 2];
        let mut rendered = [None; 2];
        let mut render_failed = [false; 2];
        let mut last_winner = 0;
        let mut preferences = AppearancePreferences::default();
        let mut last_context_refresh = None;
        let mut last_tps_update = Instant::now();
        loop {
            let started = Instant::now();
            let refresh_context = last_context_refresh
                .is_none_or(|last: Instant| last.elapsed() >= Duration::from_millis(500));
            if refresh_context {
                last_context_refresh = Some(started);
                if let Ok(saved) = backend.appearance() {
                    preferences = saved;
                }
            }
            if let Ok(store) = backend.open() {
                let end_ms = SystemTime::now()
                    .duration_since(UNIX_EPOCH)
                    .map_or(0, |elapsed| elapsed.as_millis() as i64);
                if let Ok(summary) = store.live_speed_summary(end_ms, UsageFilter::default()) {
                    last_tps_update = started;
                    for (current, platform) in status.iter_mut().zip(PLATFORMS) {
                        current.tps = summary.totals.for_platform(platform);
                    }
                }
                if refresh_context {
                    for (current, platform) in status.iter_mut().zip(PLATFORMS) {
                        if let Ok(quota) = store.quota_status(platform) {
                            current.remaining = remaining_quota(&quota.buckets);
                        }
                    }
                }
            }
            if last_tps_update.elapsed() >= LIVE_TPS_WINDOW {
                for current in &mut status {
                    current.tps = None;
                }
            }
            let desired = visibility(&preferences, &status, available, &mut last_winner);
            // Show the incoming winner before hiding the outgoing item.
            let order = if desired == [false, true] {
                [1, 0]
            } else {
                [0, 1]
            };
            for index in order {
                let Some(tray) = &trays[index] else {
                    continue;
                };
                match render_tray(
                    tray,
                    logos[index].clone(),
                    desired[index],
                    status[index],
                    rendered[index],
                ) {
                    Ok(value) => {
                        rendered[index] = value;
                        render_failed[index] = false;
                    }
                    Err(error) if !render_failed[index] => {
                        eprintln!(
                            "TFLow {:?} menu bar item failed to update: {error}",
                            PLATFORMS[index]
                        );
                        render_failed[index] = true;
                    }
                    Err(_) => (),
                }
            }
            if !backend.wait_for_next_tick(started, LIVE_TPS_INTERVAL) {
                return;
            }
        }
    });
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bucket(window_minutes: i64, remaining_percent: f64) -> QuotaBucket {
        QuotaBucket {
            group_id: String::new(),
            group_name: None,
            bucket_id: String::new(),
            window: None,
            window_minutes: Some(window_minutes),
            remaining_percent,
            reset_at_ms: None,
        }
    }

    #[test]
    fn quota_ring_prefers_five_hour_bucket_and_uses_remaining_percentage() {
        let buckets = [bucket(10_080, 25.0), bucket(300, 86.6), bucket(300, 90.0)];
        assert!((remaining_quota(&buckets).unwrap() - 0.866).abs() < f64::EPSILON);
        assert_eq!(remaining_quota(&buckets[..1]), Some(0.25));
        assert_eq!(remaining_quota(&[]), None);

        let logo = Image::new_owned(vec![0; 4], 1, 1);
        let no_quota = badge(&logo, Some(0.0), false);
        let full_quota = badge(&logo, Some(1.0), false);
        let has_green = |image: &Image<'_>| {
            image
                .rgba()
                .chunks_exact(4)
                .any(|pixel| pixel[..3] == [22, 128, 83] && pixel[3] > 0)
        };
        assert!(!has_green(&no_quota));
        assert!(has_green(&full_quota));
    }

    #[test]
    fn fastest_compares_platform_totals_and_keeps_previous_badge_when_idle() {
        let mut preferences = AppearancePreferences::default();
        let idle = [Status::default(); 2];
        let status = [Some(78.0), Some(56.9)].map(|tps| Status {
            tps,
            remaining: None,
        });
        let mut last = 1;
        assert_eq!(
            visibility(&preferences, &idle, [true, true], &mut last),
            [true, true]
        );

        preferences.menu_bar = MenuBarMode::Fastest;
        assert_eq!(
            visibility(&preferences, &status, [true, true], &mut last),
            [true, false]
        );
        assert_eq!(title(status[last].tps), "78 TPS");
        assert_eq!(
            visibility(&preferences, &idle, [true, true], &mut last),
            [true, false]
        );
        assert_eq!(title(idle[last].tps), "0 TPS");

        assert_eq!(
            visibility(&preferences, &status, [false, true], &mut last),
            [false, true]
        );
        assert_eq!(
            visibility(&preferences, &idle, [false, false], &mut last),
            [false, false]
        );

        preferences.visible_platforms = VisiblePlatforms::Antigravity;
        assert_eq!(
            visibility(&preferences, &status, [true, true], &mut last),
            [false, true]
        );
        assert_eq!(title(status[last].tps), "56 TPS");
    }
}
