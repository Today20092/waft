//! Read the system accent as sRGB bytes. The UI chooses accessible shades for each mode.

// Synchronous commands run on the UI thread, where AppKit and Windows UI settings live.
#[cfg(any(windows, target_os = "macos", target_os = "ios"))]
#[tauri::command]
#[specta::specta]
pub fn device_accent() -> Option<[u8; 3]> {
    #[cfg(windows)]
    {
        use windows::UI::ViewManagement::{UIColorType, UISettings};
        let color = UISettings::new()
            .ok()?
            .GetColorValue(UIColorType::Accent)
            .ok()?;
        Some([color.R, color.G, color.B])
    }
    #[cfg(target_os = "macos")]
    {
        use objc2_app_kit::{NSColor, NSColorSpace};
        let color =
            NSColor::controlAccentColor().colorUsingColorSpace(&NSColorSpace::sRGBColorSpace())?;
        rgb([
            color.redComponent(),
            color.greenComponent(),
            color.blueComponent(),
        ])
    }
    #[cfg(target_os = "ios")]
    {
        // Home Screen icon tint isn't an in-app colour preference.
        None
    }
}

#[cfg(target_os = "android")]
#[tauri::command]
#[specta::specta]
pub async fn device_accent() -> Option<[u8; 3]> {
    #[derive(serde::Deserialize)]
    struct Accent {
        rgb: Option<[u8; 3]>,
    }
    crate::android::call_async::<Accent>("deviceAccent", serde_json::json!({}))
        .await
        .ok()?
        .rgb
}

#[cfg(target_os = "linux")]
#[tauri::command]
#[specta::specta]
pub async fn device_accent() -> Option<[u8; 3]> {
    let bus = zbus::Connection::session().await.ok()?;
    let reply = bus
        .call_method(
            Some("org.freedesktop.portal.Desktop"),
            "/org/freedesktop/portal/desktop",
            Some("org.freedesktop.portal.Settings"),
            "ReadOne",
            &("org.freedesktop.appearance", "accent-color"),
        )
        .await
        .ok()?;
    let color: zbus::zvariant::OwnedValue = reply.body().deserialize().ok()?;
    let (r, g, b): (f64, f64, f64) = color.try_into().ok()?;
    rgb([r, g, b])
}

#[cfg(any(target_os = "macos", target_os = "linux", test))]
fn rgb(channels: [f64; 3]) -> Option<[u8; 3]> {
    // The desktop portal uses out-of-range components for an unset accent.
    channels
        .iter()
        .all(|c| (0.0..=1.0).contains(c))
        .then(|| channels.map(|c| (c * 255.0).round() as u8))
}

#[cfg(test)]
#[test]
fn unset_accent_has_no_colour() {
    assert_eq!(rgb([-1.0, 0.4, 0.8]), None);
    assert_eq!(rgb([0.0, 0.5, 1.0]), Some([0, 128, 255]));
}
