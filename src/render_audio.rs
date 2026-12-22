use crate::dbfs::{db_to_percent, format_db, AudioAnimState};
use crate::draw::{
    draw_active_accent_wash, draw_text, fill_circle, fill_linear_gradient, fill_rounded_rect,
    fill_track_pill, lerp_rgba, stroke_circle, stroke_line, TextAlign,
};
use crate::icons::{draw_symbolic_icon, SymIcon};
use crate::theme::{draw_themed_card_frame, ThemeFrameKind, ThemeStyle};
use tiny_skia::Pixmap;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VuStyle {
    SmoothBars,
    LedConsole,
}

impl VuStyle {
    pub fn from_str(s: &str) -> Self {
        match s {
            "led" | "segmented" => Self::LedConsole,
            _ => Self::SmoothBars,
        }
    }
}

#[allow(dead_code)]
pub struct AudioRenderParams<'a> {
    pub connected: bool,
    pub source_name: &'a str,
    pub input_kind: &'a str,
    pub volume_db: f64,
    pub muted: bool,
    pub monitor_type: &'a str,
    pub key_mode: &'a str,
    pub style: VuStyle,
    pub show_muted_ghost: bool,
    pub anim: AudioAnimState,
    pub pulse_phase: f32,
    pub theme_style: Option<ThemeStyle>,
}

fn is_mic_like(name: &str, kind: &str) -> bool {
    let ln = name.to_lowercase();
    let lk = kind.to_lowercase();
    lk.contains("input_capture")
        || lk.contains("alsa_input")
        || ln.contains("mic")
        || ln.contains("voice")
        || ln.contains("xlr")
        || ln.contains("shure")
        || ln.contains("wave")
}

fn monitor_badge(mon: &str) -> Option<&'static str> {
    match mon {
        "OBS_MONITORING_TYPE_MONITOR_ONLY" => Some("MON"),
        "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT" => Some("M+O"),
        _ => None,
    }
}

/// Returns OBS-studio LED color at VU fraction `f` (`0.0 = -60dB`, `0.667 = -20dB`, `0.85 = -9dB`, `1.0 = 0dB`).
fn vu_color_at(f: f32) -> [u8; 4] {
    if f < 0.62 {
        lerp_rgba([16, 185, 129, 255], [74, 222, 128, 255], f / 0.62)
    } else if f < 0.84 {
        lerp_rgba([163, 230, 53, 255], [245, 158, 11, 255], (f - 0.62) / 0.22)
    } else {
        lerp_rgba(
            [249, 115, 22, 255],
            [239, 68, 68, 255],
            ((f - 0.84) / 0.16).clamp(0.0, 1.0),
        )
    }
}

/// Renders a clean mute-only 144x144 Source Audio LCD Key on a transparent canvas
/// using real monochrome symbolic icons (zero VU meter, zero box borders) so custom
/// key background colors show seamlessly underneath (and pure `#000000` black by default).
pub fn render_audio_key(p: &AudioRenderParams<'_>) -> Pixmap {
    let mut pm = Pixmap::new(144, 144).unwrap();

    let mic = is_mic_like(p.source_name, p.input_kind);

    if !p.connected {
        let ic = if mic { SymIcon::Mic } else { SymIcon::VolumeHigh };
        draw_symbolic_icon(&mut pm, ic, 72.0, 54.0, 56, [88, 96, 112, 200]);
        let title = if p.source_name.is_empty() { "SOURCE AUDIO" } else { p.source_name };
        draw_text(&mut pm, title, 72.0, 106.0, 13.5, 128.0, true, TextAlign::Center, [176, 184, 200, 255], true);
        draw_text(&mut pm, "OBS Offline", 72.0, 125.0, 11.5, 126.0, false, TextAlign::Center, [108, 116, 132, 255], true);
        return pm;
    }

    if p.source_name.is_empty() {
        draw_symbolic_icon(&mut pm, SymIcon::VolumeHigh, 72.0, 54.0, 58, [56, 189, 248, 245]);
        draw_text(&mut pm, "SOURCE AUDIO", 72.0, 106.0, 13.5, 128.0, true, TextAlign::Center, [238, 244, 252, 255], true);
        draw_text(&mut pm, "Pick Source", 72.0, 125.0, 11.5, 126.0, false, TextAlign::Center, [132, 142, 160, 255], true);
        return pm;
    }

    let icon = match (mic, p.muted) {
        (true, false) => SymIcon::Mic,
        (true, true) => SymIcon::MicMuted,
        (false, false) => SymIcon::VolumeHigh,
        (false, true) => SymIcon::VolumeMuted,
    };

    if p.muted {
        draw_active_accent_wash(&mut pm, [239, 68, 68, 255], 0.30);
        draw_symbolic_icon(&mut pm, icon, 72.0, 54.0, 62, [248, 113, 113, 255]);
    } else {
        draw_symbolic_icon(&mut pm, icon, 72.0, 54.0, 62, [74, 222, 128, 255]);
    }

    draw_text(
        &mut pm,
        p.source_name,
        72.0,
        109.0,
        14.0,
        128.0,
        true,
        TextAlign::Center,
        [248, 250, 255, 255],
        true,
    );

    let sub = if p.muted {
        "MUTED".to_string()
    } else if let Some(mon) = monitor_badge(p.monitor_type) {
        format!("{} · {mon}", format_db(p.volume_db))
    } else {
        match p.key_mode {
            "ptm" => format!("PTM · {}", format_db(p.volume_db)),
            "ptt" => format!("PTT · {}", format_db(p.volume_db)),
            "monitor" => "Monitor".to_string(),
            _ => format_db(p.volume_db),
        }
    };
    let sub_col = if p.muted {
        [248, 113, 113, 255]
    } else {
        [152, 166, 188, 255]
    };
    draw_text(&mut pm, &sub, 72.0, 128.0, 11.5, 128.0, p.muted, TextAlign::Center, sub_col, true);
    pm
}

/// Renders a 200x100 live Stream Deck + / + XL Touchscreen Mixer Strip on a transparent canvas
/// with selectable `Smooth Stereo Bars` (default) or `Segmented LED Console` VU meter so
/// Touch Strip wallpapers and custom dial background colors show seamlessly underneath.
pub fn render_audio_dial(p: &AudioRenderParams<'_>) -> Pixmap {
    let mut pm = Pixmap::new(200, 100).unwrap();

    let mic = is_mic_like(p.source_name, p.input_kind);

    if !p.connected || p.source_name.is_empty() {
        if let Some(ref ts) = p.theme_style {
            draw_themed_card_frame(&mut pm, ts, None, Some([112, 120, 136, 175]));
        }
        draw_symbolic_icon(&mut pm, SymIcon::VolumeHigh, 100.0, 36.0, 24, [112, 120, 136, 210]);
        let msg = if !p.connected { "OBS Offline" } else { "Select Audio Source" };
        draw_text(&mut pm, msg, 100.0, 68.0, 13.5, 184.0, true, TextAlign::Center, [156, 166, 184, 255], true);
        return pm;
    }

    let mb = p.anim.mute_blend;
    let ghost_talking = p.show_muted_ghost
        && mb > 0.55
        && (p.anim.left.ghost > 0.14 || p.anim.right.ghost > 0.14);

    if let Some(ref ts) = p.theme_style {
        let border_override = if p.anim.clip_glow > 0.35 && mb < 0.5 {
            Some([239, 68, 68, 240])
        } else if ghost_talking {
            Some([251, 191, 36, 235])
        } else if mb > 0.55 {
            Some(ts.muted_accent)
        } else {
            None
        };
        draw_themed_card_frame(&mut pm, ts, None, border_override);
    }

    // Top Header: Symbolic Mic/Speaker Icon + Source Name + Monitor tag + dB/Status readout
    let icon = match (mic, mb > 0.5) {
        (true, false) => SymIcon::Mic,
        (true, true) => SymIcon::MicMuted,
        (false, false) => SymIcon::VolumeHigh,
        (false, true) => SymIcon::VolumeMuted,
    };
    let icon_col = if ghost_talking {
        [251, 191, 36, 255]
    } else {
        lerp_rgba([74, 222, 128, 255], [248, 113, 113, 255], mb)
    };
    draw_symbolic_icon(&mut pm, icon, 20.0, 20.0, 18, icon_col);

    let has_mon = monitor_badge(p.monitor_type);
    let name_max_w = if has_mon.is_some() { 76.0 } else { 102.0 };
    draw_text(
        &mut pm,
        p.source_name,
        34.0,
        24.5,
        13.5,
        name_max_w,
        true,
        TextAlign::Left,
        [244, 248, 255, 255],
        true,
    );

    if let Some(mbadge) = has_mon {
        draw_text(&mut pm, mbadge, 124.0, 24.0, 10.0, 28.0, true, TextAlign::Center, [56, 189, 248, 255], true);
    }

    let right_text = if p.anim.clip_glow > 0.35 && mb < 0.5 {
        "CLIP".to_string()
    } else if ghost_talking {
        "LIVE!".to_string()
    } else if mb > 0.55 {
        "MUTED".to_string()
    } else {
        format_db(p.volume_db)
    };
    let right_col = if p.anim.clip_glow > 0.35 && mb < 0.5 {
        [239, 68, 68, 255]
    } else if ghost_talking {
        [251, 191, 36, 255]
    } else if mb > 0.55 {
        [248, 113, 113, 255]
    } else if let Some(ref ts) = p.theme_style {
        ts.accent_secondary
    } else {
        [186, 230, 253, 255]
    };
    draw_text(&mut pm, &right_text, 188.0, 24.5, 12.5, 56.0, true, TextAlign::Right, right_col, true);

    // Center: Twin Live Horizontal Stereo VU Meters (L & R) — Classic Green/Amber/Red Broadcast Palette
    let vu_x = if p.theme_style.is_some() { 14.0f32 } else { 12.0f32 };
    let vu_w = if p.theme_style.is_some() { 172.0f32 } else { 176.0f32 };
    let bar_h = 11.0f32;

    match p.style {
        VuStyle::SmoothBars => {
            let draw_smooth_bar = |pm: &mut Pixmap, by: f32, level: f32, peak: f32, ghost: f32| {
                fill_track_pill(pm, vu_x, by, vu_w, bar_h, 3.5, 28);
                if level > 0.005 {
                    let fw = (level.clamp(0.0, 1.0) * vu_w).max(2.0);
                    fill_linear_gradient(
                        pm,
                        vu_x,
                        by,
                        fw,
                        bar_h,
                        3.5,
                        (vu_x, by),
                        (vu_x + vu_w, by),
                        &[
                            (0.0, [16, 185, 129, 255]),
                            (0.62, [74, 222, 128, 255]),
                            (0.80, [245, 158, 11, 255]),
                            (0.94, [239, 68, 68, 255]),
                        ],
                    );
                }
                if peak > 0.015 {
                    let px = (vu_x + peak.clamp(0.0, 1.0) * vu_w - 2.0)
                        .clamp(vu_x + 1.0, vu_x + vu_w - 3.0);
                    let pcol = if peak >= 0.96 {
                        [255, 92, 92, 255]
                    } else {
                        [255, 255, 255, 250]
                    };
                    fill_rounded_rect(pm, px, by + 0.5, 2.6, bar_h - 1.0, 1.0, pcol);
                }
                if p.show_muted_ghost && mb > 0.4 && ghost > 0.05 {
                    let gw = (ghost.clamp(0.0, 1.0) * vu_w).max(3.0);
                    let pulse = 0.45 + 0.35 * p.pulse_phase.sin();
                    fill_rounded_rect(
                        pm,
                        vu_x,
                        by + 1.0,
                        gw,
                        bar_h - 2.0,
                        2.5,
                        [245, 158, 11, (200.0 * pulse * mb) as u8],
                    );
                }
            };

            draw_smooth_bar(&mut pm, 38.0, p.anim.left.level, p.anim.left.peak, p.anim.left.ghost);
            draw_smooth_bar(&mut pm, 53.0, p.anim.right.level, p.anim.right.peak, p.anim.right.ghost);

            // Subtle OBS threshold ticks at -20dB (0.667) and -9dB (0.85)
            for frac in [0.667f32, 0.85] {
                let tx = vu_x + frac * vu_w;
                stroke_line(&mut pm, tx, 37.0, tx, 65.0, [255, 255, 255, 48], 1.0);
            }
        }
        VuStyle::LedConsole => {
            const SEGMENTS: usize = 22;
            let gap = 2.0f32;
            let seg_w = (vu_w - gap * (SEGMENTS as f32 - 1.0)) / SEGMENTS as f32;
            let draw_led_row = |pm: &mut Pixmap, by: f32, level: f32, peak: f32, ghost: f32| {
                let lit_count = (level.clamp(0.0, 1.0) * SEGMENTS as f32).round() as usize;
                let peak_idx = if peak > 0.02 {
                    Some(((peak.clamp(0.0, 1.0) * SEGMENTS as f32).ceil() as usize).saturating_sub(1).min(SEGMENTS - 1))
                } else {
                    None
                };
                let ghost_count = if p.show_muted_ghost && mb > 0.4 && ghost > 0.05 {
                    (ghost.clamp(0.0, 1.0) * SEGMENTS as f32).round() as usize
                } else {
                    0
                };
                let pulse = 0.50 + 0.40 * p.pulse_phase.sin();

                for s in 0..SEGMENTS {
                    let sx = vu_x + s as f32 * (seg_w + gap);
                    let frac = (s as f32 + 0.5) / SEGMENTS as f32;
                    if s < lit_count {
                        fill_rounded_rect(pm, sx, by, seg_w, bar_h, 1.8, vu_color_at(frac));
                    } else if peak_idx == Some(s) {
                        let pcol = if frac >= 0.90 {
                            [255, 92, 92, 255]
                        } else {
                            [255, 255, 255, 245]
                        };
                        fill_rounded_rect(pm, sx, by, seg_w, bar_h, 1.8, pcol);
                    } else if s < ghost_count {
                        fill_rounded_rect(pm, sx, by, seg_w, bar_h, 1.8, [245, 158, 11, (205.0 * pulse * mb) as u8]);
                    } else {
                        fill_track_pill(pm, sx, by, seg_w, bar_h, 1.8, 26);
                    }
                }
            };

            draw_led_row(&mut pm, 38.0, p.anim.left.level, p.anim.left.peak, p.anim.left.ghost);
            draw_led_row(&mut pm, 53.0, p.anim.right.level, p.anim.right.peak, p.anim.right.ghost);
        }
    }

    // Bottom: Interactive OBS Logarithmic Volume Fader Track + Crisp White Knob
    let fader_y = 80.0f32;
    let fader_pct = p.anim.fader_blend.clamp(0.0, 1.0);
    let target_pct = db_to_percent(p.volume_db) as f32;
    let shown_pct = if p.anim.initialized { fader_pct } else { target_pct };

    let is_cyber = p
        .theme_style
        .as_ref()
        .map(|ts| ts.frame == ThemeFrameKind::CyberpunkHud)
        .unwrap_or(false);
    let rail_rad = if is_cyber { 1.5 } else { 3.5 };
    fill_track_pill(&mut pm, vu_x, fader_y - 3.5, vu_w, 7.0, rail_rad, 34);
    let active_rail = p
        .theme_style
        .as_ref()
        .map(|ts| ts.accent)
        .unwrap_or([56, 189, 248, 255]);
    let muted_rail = p
        .theme_style
        .as_ref()
        .map(|ts| ts.muted_accent)
        .unwrap_or([239, 68, 68, 215]);
    let rail_col = lerp_rgba(active_rail, muted_rail, mb);
    let fw = (shown_pct * vu_w).max(2.0);
    fill_rounded_rect(&mut pm, vu_x, fader_y - 3.5, fw, 7.0, rail_rad, rail_col);

    let knob_x = (vu_x + shown_pct * vu_w).clamp(vu_x + 6.0, vu_x + vu_w - 6.0);
    if is_cyber {
        fill_rounded_rect(&mut pm, knob_x - 4.5, fader_y - 7.0, 9.0, 14.0, 1.5, [10, 14, 22, 245]);
        fill_rounded_rect(&mut pm, knob_x - 3.0, fader_y - 5.5, 6.0, 11.0, 1.0, [255, 255, 255, 255]);
    } else {
        fill_circle(&mut pm, knob_x, fader_y, 7.2, [0, 0, 0, 220]);
        stroke_circle(&mut pm, knob_x, fader_y, 6.0, [255, 255, 255, 255], 2.4);
    }

    pm
}
