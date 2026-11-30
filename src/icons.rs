use std::collections::HashMap;
use std::sync::{Arc, Mutex, OnceLock};
use tiny_skia::Pixmap;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum SymIcon {
    Mic,
    MicMuted,
    VolumeHigh,
    VolumeMuted,
    Display,
    ViewReveal,
    ViewConceal,
    StreamFull,
    StreamDot,
    StreamInner,
    StreamOuter,
    Record,
    Pause,
    Play,
    Replay,
    Bookmark,
    CameraWeb,
    ViewDual,
    FilterGear,
    CameraPhoto,
    FolderProfile,
    StatsMonitor,
}

const STREAM_DOT_SVG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<svg height="16px" viewBox="0 0 16 16" width="16px" xmlns="http://www.w3.org/2000/svg">
    <path d="M 10 8 A 2 2 0 1 1 6 8 A 2 2 0 1 1 10 8 Z" fill="#2e3436"/>
</svg>"##;

const STREAM_INNER_SVG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<svg height="16px" viewBox="0 0 16 16" width="16px" xmlns="http://www.w3.org/2000/svg">
    <path d="M 11.18 4.47 A 4.75 4.75 0 0 1 11.18 11.53 A 0.6 0.6 0 0 1 10.38 10.64 A 3.55 3.55 0 0 0 10.38 5.36 A 0.6 0.6 0 0 1 11.18 4.47 Z" fill="#2e3436"/>
    <path d="M 4.82 11.53 A 4.75 4.75 0 0 1 4.82 4.47 A 0.6 0.6 0 0 1 5.62 5.36 A 3.55 3.55 0 0 0 5.62 10.64 A 0.6 0.6 0 0 1 4.82 11.53 Z" fill="#2e3436"/>
</svg>"##;

const STREAM_OUTER_SVG: &str = r##"<?xml version="1.0" encoding="UTF-8"?>
<svg height="16px" viewBox="0 0 16 16" width="16px" xmlns="http://www.w3.org/2000/svg">
    <path d="M 12.53 2.21 A 7.35 7.35 0 0 1 12.53 13.79 A 0.6 0.6 0 0 1 11.79 12.85 A 6.15 6.15 0 0 0 11.79 3.15 A 0.6 0.6 0 0 1 12.53 2.21 Z" fill="#2e3436"/>
    <path d="M 3.47 13.79 A 7.35 7.35 0 0 1 3.47 2.21 A 0.6 0.6 0 0 1 4.21 3.15 A 6.15 6.15 0 0 0 4.21 12.85 A 0.6 0.6 0 0 1 3.47 13.79 Z" fill="#2e3436"/>
</svg>"##;

fn svg_source(icon: SymIcon) -> &'static str {
    match icon {
        SymIcon::Mic => include_str!("../assets/icons/audio-input-microphone-symbolic.svg"),
        SymIcon::MicMuted => include_str!("../assets/icons/microphone-sensitivity-muted-symbolic.svg"),
        SymIcon::VolumeHigh => include_str!("../assets/icons/audio-volume-high-symbolic.svg"),
        SymIcon::VolumeMuted => include_str!("../assets/icons/audio-volume-muted-symbolic.svg"),
        SymIcon::Display => include_str!("../assets/icons/video-display-symbolic.svg"),
        SymIcon::ViewReveal => include_str!("../assets/icons/view-reveal-symbolic.svg"),
        SymIcon::ViewConceal => include_str!("../assets/icons/view-conceal-symbolic.svg"),
        SymIcon::StreamFull => include_str!("../assets/obs-stream-symbolic.svg"),
        SymIcon::StreamDot => STREAM_DOT_SVG,
        SymIcon::StreamInner => STREAM_INNER_SVG,
        SymIcon::StreamOuter => STREAM_OUTER_SVG,
        SymIcon::Record => include_str!("../assets/icons/media-record-symbolic.svg"),
        SymIcon::Pause => include_str!("../assets/icons/media-playback-pause-symbolic.svg"),
        SymIcon::Play => include_str!("../assets/icons/media-playback-start-symbolic.svg"),
        SymIcon::Replay => include_str!("../assets/icons/media-playlist-repeat-symbolic.svg"),
        SymIcon::Bookmark => include_str!("../assets/icons/bookmark-new-symbolic.svg"),
        SymIcon::CameraWeb => include_str!("../assets/icons/camera-web-symbolic.svg"),
        SymIcon::ViewDual => include_str!("../assets/icons/view-dual-symbolic.svg"),
        SymIcon::FilterGear => include_str!("../assets/icons/emblem-system-symbolic.svg"),
        SymIcon::CameraPhoto => include_str!("../assets/icons/camera-photo-symbolic.svg"),
        SymIcon::FolderProfile => include_str!("../assets/icons/folder-saved-search-symbolic.svg"),
        SymIcon::StatsMonitor => include_str!("../assets/icons/utilities-system-monitor-symbolic.svg"),
    }
}

fn alpha_cache() -> &'static Mutex<HashMap<(SymIcon, u32), Arc<Vec<u8>>>> {
    static CACHE: OnceLock<Mutex<HashMap<(SymIcon, u32), Arc<Vec<u8>>>>> = OnceLock::new();
    CACHE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn rasterize_alpha_mask(icon: SymIcon, size_px: u32) -> Option<Arc<Vec<u8>>> {
    let px = size_px.clamp(8, 256);
    if let Ok(guard) = alpha_cache().lock() {
        if let Some(cached) = guard.get(&(icon, px)) {
            return Some(cached.clone());
        }
    }

    let opt = resvg::usvg::Options::default();
    let tree = resvg::usvg::Tree::from_str(svg_source(icon), &opt).ok()?;
    let sz = tree.size();
    let sx = px as f32 / sz.width().max(1.0);
    let sy = px as f32 / sz.height().max(1.0);
    let scale = sx.min(sy);
    let ox = (px as f32 - sz.width() * scale) * 0.5;
    let oy = (px as f32 - sz.height() * scale) * 0.5;

    let mut tmp = resvg::tiny_skia::Pixmap::new(px, px)?;
    let tf = resvg::tiny_skia::Transform::from_scale(scale, scale).post_translate(ox, oy);
    resvg::render(&tree, tf, &mut tmp.as_mut());

    // Extract pure alpha mask (symbolic icons are single-channel shapes)
    let mask: Vec<u8> = tmp.data().chunks_exact(4).map(|c| c[3]).collect();
    let arc = Arc::new(mask);
    if let Ok(mut guard) = alpha_cache().lock() {
        guard.insert((icon, px), arc.clone());
    }
    Some(arc)
}

fn composite_mask(
    pm: &mut Pixmap,
    mask: &[u8],
    s: i32,
    cx: f32,
    cy: f32,
    rgba: [u8; 4],
) {
    if rgba[3] == 0 {
        return;
    }
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let x0 = (cx - s as f32 * 0.5).round() as i32;
    let y0 = (cy - s as f32 * 0.5).round() as i32;

    let sr = rgba[0] as f32;
    let sg = rgba[1] as f32;
    let sb = rgba[2] as f32;
    let sa_mul = rgba[3] as f32 / 255.0;
    let dst = pm.data_mut();

    for my in 0..s {
        let dy = y0 + my;
        if dy < 0 || dy >= ph {
            continue;
        }
        let m_row = (my * s) as usize;
        let d_row = (dy * pw) as usize;
        for mx in 0..s {
            let ma = mask[m_row + mx as usize];
            if ma == 0 {
                continue;
            }
            let dx = x0 + mx;
            if dx < 0 || dx >= pw {
                continue;
            }
            let alpha = (ma as f32 / 255.0) * sa_mul;
            let inv = 1.0 - alpha;
            let idx = (d_row + dx as usize) * 4;
            // Premultiplied source-over onto premultiplied destination pixmap
            let dr = dst[idx] as f32;
            let dg = dst[idx + 1] as f32;
            let db = dst[idx + 2] as f32;
            let da = dst[idx + 3] as f32;

            let new_a = (255.0 * alpha + da * inv).round().clamp(0.0, 255.0) as u8;
            dst[idx] = (sr * alpha + dr * inv).round().clamp(0.0, new_a as f32) as u8;
            dst[idx + 1] = (sg * alpha + dg * inv).round().clamp(0.0, new_a as f32) as u8;
            dst[idx + 2] = (sb * alpha + db * inv).round().clamp(0.0, new_a as f32) as u8;
            dst[idx + 3] = new_a;
        }
    }
}

/// Composites a crisp monochrome symbolic SVG centered at `(cx, cy)` tinted to `rgba`,
/// with a subtle dark drop shadow that stays invisible on `#000000` black while keeping
/// icons legible over custom key background colors and patterned Touch Strip wallpapers.
pub fn draw_symbolic_icon(
    pm: &mut Pixmap,
    icon: SymIcon,
    cx: f32,
    cy: f32,
    size_px: u32,
    rgba: [u8; 4],
) {
    if rgba[3] == 0 {
        return;
    }
    let Some(mask) = rasterize_alpha_mask(icon, size_px) else {
        return;
    };
    let s = size_px.clamp(8, 256) as i32;
    let shadow_a = ((rgba[3] as f32) * 0.48).round().clamp(0.0, 255.0) as u8;
    if shadow_a > 6 {
        composite_mask(pm, &mask, s, cx + 0.8, cy + 1.4, [0, 0, 0, shadow_a]);
    }
    composite_mask(pm, &mask, s, cx, cy, rgba);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn all_embedded_symbolic_svgs_rasterize_cleanly() {
        let all = [
            SymIcon::Mic,
            SymIcon::MicMuted,
            SymIcon::VolumeHigh,
            SymIcon::VolumeMuted,
            SymIcon::Display,
            SymIcon::ViewReveal,
            SymIcon::ViewConceal,
            SymIcon::StreamFull,
            SymIcon::StreamDot,
            SymIcon::StreamInner,
            SymIcon::StreamOuter,
            SymIcon::Record,
            SymIcon::Pause,
            SymIcon::Play,
            SymIcon::Replay,
            SymIcon::Bookmark,
            SymIcon::CameraWeb,
            SymIcon::ViewDual,
            SymIcon::FilterGear,
            SymIcon::CameraPhoto,
            SymIcon::FolderProfile,
            SymIcon::StatsMonitor,
        ];
        for icon in all {
            let mask = rasterize_alpha_mask(icon, 64).expect("icon should rasterize");
            assert_eq!(mask.len(), 64 * 64);
            assert!(
                mask.iter().any(|&a| a > 128),
                "icon {:?} rendered completely transparent",
                icon
            );
        }
    }
}
