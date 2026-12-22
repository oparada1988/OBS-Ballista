use crate::draw::{
    draw_active_accent_wash, draw_metrics_sparkline, draw_text, fill_circle,
    fill_linear_gradient, fill_rounded_rect, fill_track_pill, format_duration_hms, lerp_rgba,
    stroke_arc, stroke_arc_track, stroke_circle, stroke_rounded_rect, TextAlign,
};
use crate::icons::{draw_symbolic_icon, SymIcon};
use crate::obs_client::ObsState;
use crate::theme::{draw_themed_card_frame, ThemeFrameKind, ThemeStyle};
use std::path::Path;
use tiny_skia::Pixmap;

fn offline_key(title: &str, icon: SymIcon) -> Pixmap {
    let mut pm = Pixmap::new(144, 144).unwrap();
    draw_symbolic_icon(&mut pm, icon, 72.0, 54.0, 56, [88, 96, 112, 200]);
    draw_text(&mut pm, title, 72.0, 106.0, 13.5, 128.0, true, TextAlign::Center, [176, 184, 200, 255], true);
    draw_text(&mut pm, "OBS Offline", 72.0, 125.0, 11.5, 126.0, false, TextAlign::Center, [108, 116, 132, 255], true);
    pm
}

fn draw_hold_progress_ring(pm: &mut Pixmap, progress: f32, col: [u8; 4]) {
    if progress <= 0.01 {
        return;
    }
    let sweep = progress.clamp(0.0, 1.0) * 360.0;
    stroke_arc(pm, 72.0, 72.0, 62.0, -90.0, sweep, col, 5.0);
}

// --- 1. SCENE SWITCHER (Key + Dial) ---

pub fn render_scene_key(
    connected: bool,
    scene_name: &str,
    studio_mode: bool,
    is_program: bool,
    is_preview: bool,
    active_accent: [u8; 4],
    flash: f32,
) -> Pixmap {
    if !connected {
        return offline_key(
            if scene_name.is_empty() { "SCENE" } else { scene_name },
            SymIcon::Display,
        );
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let accent = if is_program {
        active_accent
    } else if is_preview && studio_mode {
        [245, 158, 11, 255]
    } else {
        [148, 158, 174, 230]
    };

    if is_program {
        draw_active_accent_wash(&mut pm, active_accent, 0.30);
    } else if is_preview && studio_mode {
        draw_active_accent_wash(&mut pm, [245, 158, 11, 255], 0.24);
    }

    draw_symbolic_icon(&mut pm, SymIcon::Display, 72.0, 56.0, 62, accent);

    let label = if scene_name.is_empty() { "Pick Scene" } else { scene_name };
    let label_col = if is_program {
        [255, 255, 255, 255]
    } else if is_preview && studio_mode {
        [253, 230, 138, 255]
    } else {
        [216, 224, 236, 255]
    };
    draw_text(&mut pm, label, 72.0, 120.0, 15.0, 128.0, true, TextAlign::Center, label_col, true);

    if flash > 0.02 {
        let r = 26.0 + (1.0 - flash) * 34.0;
        stroke_circle(&mut pm, 72.0, 56.0, r, [accent[0], accent[1], accent[2], (210.0 * flash) as u8], 3.0);
    }
    pm
}

pub fn render_scene_dial(
    st: &ObsState,
    selected_idx: usize,
    active_accent: [u8; 4],
    theme_style: Option<&ThemeStyle>,
) -> Pixmap {
    let mut pm = Pixmap::new(200, 100).unwrap();
    if !st.connected || st.scenes.is_empty() {
        if let Some(ts) = theme_style {
            draw_themed_card_frame(&mut pm, ts, None, Some([112, 120, 136, 175]));
        }
        draw_symbolic_icon(&mut pm, SymIcon::Display, 100.0, 36.0, 26, [112, 120, 136, 210]);
        draw_text(
            &mut pm,
            if st.connected { "No Scenes" } else { "OBS Offline" },
            100.0,
            68.0,
            13.5,
            180.0,
            true,
            TextAlign::Center,
            [156, 166, 184, 255],
            true,
        );
        return pm;
    }
    let idx = selected_idx % st.scenes.len();
    let cur = &st.scenes[idx];
    let is_pgm = cur == &st.program_scene;
    let is_prv = st.studio_mode && cur == &st.preview_scene;
    let eff_accent = theme_style.map(|ts| ts.accent).unwrap_or(active_accent);
    let accent = if is_pgm {
        eff_accent
    } else if is_prv {
        [245, 158, 11, 255]
    } else {
        theme_style.map(|ts| ts.text_secondary).unwrap_or([148, 158, 174, 235])
    };
    if let Some(ts) = theme_style {
        let border_ov = if is_prv { Some([245, 158, 11, 230]) } else { None };
        draw_themed_card_frame(&mut pm, ts, None, border_ov);
    }

    draw_symbolic_icon(&mut pm, SymIcon::Display, 20.0, 20.0, 18, accent);
    draw_text(
        &mut pm,
        if is_pgm {
            "LIVE"
        } else if is_prv {
            "PREVIEW"
        } else {
            "SCENE"
        },
        34.0,
        24.5,
        11.5,
        92.0,
        true,
        TextAlign::Left,
        accent,
        true,
    );
    draw_text(
        &mut pm,
        &format!("{}/{}", idx + 1, st.scenes.len()),
        188.0,
        24.5,
        11.5,
        56.0,
        true,
        TextAlign::Right,
        [146, 156, 174, 255],
        true,
    );

    draw_text(&mut pm, cur, 100.0, 58.0, 18.0, 182.0, true, TextAlign::Center, [255, 255, 255, 255], true);

    // Carousel dots at bottom
    let n = st.scenes.len().min(10);
    let total_w = (n as f32 - 1.0) * 11.5;
    let sx = 100.0 - total_w * 0.5;
    for i in 0..n {
        let active_dot = i == (idx % n);
        let col = if active_dot { accent } else { [255, 255, 255, 76] };
        let r = if active_dot { 3.3 } else { 2.1 };
        fill_circle(&mut pm, sx + i as f32 * 11.5, 84.0, r + 1.0, [0, 0, 0, 110]);
        fill_circle(&mut pm, sx + i as f32 * 11.5, 84.0, r, col);
    }
    pm
}

// --- 2. SOURCE VISIBILITY (Key) ---

pub fn render_source_visibility_key(
    connected: bool,
    source_label: &str,
    scene_name: &str,
    visible: bool,
) -> Pixmap {
    if !connected {
        return offline_key(
            if source_label.is_empty() { "SOURCE" } else { source_label },
            SymIcon::ViewReveal,
        );
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    if visible {
        draw_active_accent_wash(&mut pm, [56, 189, 248, 255], 0.28);
        draw_symbolic_icon(&mut pm, SymIcon::ViewReveal, 72.0, 54.0, 62, [56, 189, 248, 255]);
    } else {
        draw_symbolic_icon(&mut pm, SymIcon::ViewConceal, 72.0, 54.0, 62, [132, 140, 156, 220]);
    }

    let title = if source_label.is_empty() { "Pick Source" } else { source_label };
    draw_text(
        &mut pm,
        title,
        72.0,
        109.0,
        14.0,
        128.0,
        true,
        TextAlign::Center,
        if visible { [255, 255, 255, 255] } else { [186, 194, 210, 255] },
        true,
    );
    let sub = if !visible {
        "Hidden"
    } else if !scene_name.is_empty() {
        scene_name
    } else {
        "Visible"
    };
    draw_text(
        &mut pm,
        sub,
        72.0,
        128.0,
        11.5,
        126.0,
        false,
        TextAlign::Center,
        if visible { [125, 211, 252, 225] } else { [124, 132, 148, 255] },
        true,
    );
    pm
}

// --- 3. STREAM CONTROL (Key, Custom Symbolic Broadcast-Wave Icon + Live Animated Waves) ---

pub fn render_stream_key(
    connected: bool,
    active: bool,
    reconnecting: bool,
    duration_ms: u64,
    bitrate_kbps: f64,
    pulse_phase: f32,
    hold_progress: f32,
) -> Pixmap {
    if !connected {
        return offline_key("STREAM", SymIcon::StreamFull);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let cx = 72.0f32;
    let cy = 54.0f32;

    if active || reconnecting {
        let base = if reconnecting {
            [245, 158, 11, 255]
        } else {
            [239, 68, 68, 255]
        };
        let wave_hi = if reconnecting {
            [253, 224, 71, 255]
        } else {
            [255, 120, 120, 255]
        };

        let pulse_center = 0.5 + 0.5 * pulse_phase.sin();
        let pulse_inner = 0.5 + 0.5 * (pulse_phase - 0.7).sin();
        let pulse_outer = 0.5 + 0.5 * (pulse_phase - 1.6).sin();

        // Borderless breathing translucent broadcast wash
        draw_active_accent_wash(&mut pm, base, 0.22 + 0.14 * pulse_center);

        // Layered symbolic SVG animation: solid core + staggered radiating inner/outer waves
        draw_symbolic_icon(&mut pm, SymIcon::StreamDot, cx, cy, 66, base);
        let a_in = (95.0 + 160.0 * pulse_inner) as u8;
        let a_out = (55.0 + 200.0 * pulse_outer) as u8;
        draw_symbolic_icon(&mut pm, SymIcon::StreamInner, cx, cy, 66, [wave_hi[0], wave_hi[1], wave_hi[2], a_in]);
        draw_symbolic_icon(&mut pm, SymIcon::StreamOuter, cx, cy, 66, [wave_hi[0], wave_hi[1], wave_hi[2], a_out]);

        if reconnecting {
            draw_text(&mut pm, "RECONNECT", 72.0, 108.0, 13.5, 128.0, true, TextAlign::Center, [251, 191, 36, 255], true);
            draw_text(&mut pm, "Retrying...", 72.0, 127.0, 11.5, 120.0, false, TextAlign::Center, [253, 230, 138, 220], true);
        } else {
            draw_text(&mut pm, "ON AIR", 72.0, 106.0, 14.0, 126.0, true, TextAlign::Center, [248, 113, 113, 255], true);
            let sub = if bitrate_kbps > 50.0 {
                format!("{} · {:.0}k", format_duration_hms(duration_ms), bitrate_kbps)
            } else {
                format_duration_hms(duration_ms)
            };
            draw_text(&mut pm, &sub, 72.0, 126.0, 12.0, 132.0, true, TextAlign::Center, [244, 248, 255, 255], true);
        }
    } else {
        draw_symbolic_icon(&mut pm, SymIcon::StreamFull, cx, cy, 66, [156, 168, 188, 240]);
        draw_text(&mut pm, "STREAM", 72.0, 107.0, 14.5, 126.0, true, TextAlign::Center, [238, 244, 252, 255], true);
        draw_text(&mut pm, "Offline", 72.0, 126.0, 12.0, 120.0, false, TextAlign::Center, [132, 142, 160, 255], true);
    }

    draw_hold_progress_ring(&mut pm, hold_progress, [255, 255, 255, 240]);
    pm
}

// --- 4. RECORD CONTROL (Key, Symbolic Record Icon + Breathing Pulse + Timer + Hold Ring) ---

pub fn render_record_key(
    connected: bool,
    active: bool,
    paused: bool,
    duration_ms: u64,
    pulse_phase: f32,
    hold_progress: f32,
) -> Pixmap {
    if !connected {
        return offline_key("RECORD", SymIcon::Record);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let cx = 72.0f32;
    let cy = 54.0f32;
    let pulse = 0.5 + 0.5 * pulse_phase.sin();

    if active && !paused {
        draw_active_accent_wash(&mut pm, [239, 68, 68, 255], 0.22 + 0.14 * pulse);
        // Subtle expanding recording ring
        let r_ring = 25.0 + pulse * 10.0;
        let a_ring = ((1.0 - pulse * 0.72) * 185.0) as u8;
        stroke_circle(&mut pm, cx, cy, r_ring, [239, 68, 68, a_ring], 2.4);
        draw_symbolic_icon(
            &mut pm,
            SymIcon::Record,
            cx,
            cy,
            52,
            [239, 68, 68, (200.0 + 55.0 * pulse) as u8],
        );
        draw_text(&mut pm, "REC", 72.0, 106.0, 14.0, 124.0, true, TextAlign::Center, [248, 113, 113, 255], true);
        draw_text(&mut pm, &format_duration_hms(duration_ms), 72.0, 126.0, 13.0, 126.0, true, TextAlign::Center, [255, 255, 255, 255], true);
    } else if active && paused {
        draw_active_accent_wash(&mut pm, [245, 158, 11, 255], 0.20 + 0.12 * pulse);
        draw_symbolic_icon(
            &mut pm,
            SymIcon::Pause,
            cx,
            cy,
            54,
            [251, 191, 36, (175.0 + 80.0 * pulse) as u8],
        );
        draw_text(&mut pm, "PAUSED", 72.0, 106.0, 14.0, 124.0, true, TextAlign::Center, [251, 191, 36, 255], true);
        draw_text(&mut pm, &format_duration_hms(duration_ms), 72.0, 126.0, 13.0, 126.0, true, TextAlign::Center, [254, 243, 199, 255], true);
    } else {
        draw_symbolic_icon(&mut pm, SymIcon::Record, cx, cy, 52, [206, 66, 66, 235]);
        draw_text(&mut pm, "RECORD", 72.0, 107.0, 14.5, 126.0, true, TextAlign::Center, [238, 244, 252, 255], true);
        draw_text(&mut pm, "Standby", 72.0, 126.0, 12.0, 120.0, false, TextAlign::Center, [132, 142, 160, 255], true);
    }

    draw_hold_progress_ring(&mut pm, hold_progress, [255, 255, 255, 240]);
    pm
}

// --- 5. RECORD PAUSE (Key) ---

pub fn render_record_pause_key(connected: bool, rec_active: bool, paused: bool, pulse_phase: f32) -> Pixmap {
    if !connected {
        return offline_key("PAUSE REC", SymIcon::Pause);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();
    let pulse = 0.55 + 0.45 * pulse_phase.sin();

    if paused {
        draw_active_accent_wash(&mut pm, [245, 158, 11, 255], 0.20 + 0.12 * pulse);
        draw_symbolic_icon(&mut pm, SymIcon::Pause, 72.0, 54.0, 56, [251, 191, 36, (255.0 * pulse) as u8]);
        draw_text(&mut pm, "PAUSED", 72.0, 108.0, 14.0, 128.0, true, TextAlign::Center, [251, 191, 36, 255], true);
        draw_text(&mut pm, "Tap to Resume", 72.0, 127.0, 11.5, 126.0, false, TextAlign::Center, [253, 230, 138, 230], true);
    } else if rec_active {
        draw_symbolic_icon(&mut pm, SymIcon::Pause, 72.0, 54.0, 56, [236, 244, 255, 255]);
        draw_text(&mut pm, "PAUSE REC", 72.0, 108.0, 14.0, 128.0, true, TextAlign::Center, [236, 244, 255, 255], true);
        draw_text(&mut pm, "Recording", 72.0, 127.0, 11.5, 126.0, false, TextAlign::Center, [148, 163, 184, 255], true);
    } else {
        draw_symbolic_icon(&mut pm, SymIcon::Pause, 72.0, 54.0, 56, [112, 122, 138, 210]);
        draw_text(&mut pm, "PAUSE REC", 72.0, 108.0, 14.0, 128.0, true, TextAlign::Center, [160, 170, 188, 255], true);
        draw_text(&mut pm, "Not Rec", 72.0, 127.0, 11.5, 126.0, false, TextAlign::Center, [110, 118, 134, 255], true);
    }
    pm
}

// --- 6. CHAPTER MARKER (Key, Symbolic Bookmark + Animated Ripple Burst) ---

pub fn render_chapter_marker_key(
    connected: bool,
    rec_active: bool,
    chapter_label: &str,
    count: u32,
    ripple: f32,
) -> Pixmap {
    if !connected {
        return offline_key("CHAPTER", SymIcon::Bookmark);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    if ripple > 0.02 {
        draw_active_accent_wash(&mut pm, [192, 132, 252, 255], 0.22 + 0.20 * ripple);
        let r = 20.0 + (1.0 - ripple) * 44.0;
        stroke_circle(&mut pm, 72.0, 54.0, r, [192, 132, 252, (235.0 * ripple) as u8], 3.4);
    } else if rec_active {
        draw_active_accent_wash(&mut pm, [168, 85, 247, 255], 0.24);
    }

    let bcol = if ripple > 0.1 {
        [233, 213, 255, 255]
    } else if rec_active {
        [192, 132, 252, 255]
    } else {
        [124, 134, 152, 215]
    };
    draw_symbolic_icon(&mut pm, SymIcon::Bookmark, 72.0, 54.0, 58, bcol);

    if ripple > 0.15 {
        draw_text(&mut pm, &format!("MARKED #{count}"), 72.0, 108.0, 13.5, 128.0, true, TextAlign::Center, [216, 180, 254, 255], true);
    } else {
        draw_text(
            &mut pm,
            if chapter_label.is_empty() { "CHAPTER" } else { chapter_label },
            72.0,
            108.0,
            13.5,
            128.0,
            true,
            TextAlign::Center,
            [238, 244, 255, 255],
            true,
        );
    }
    let sub = if !rec_active {
        "Start Rec First".to_string()
    } else if count > 0 {
        format!("{count} added")
    } else {
        "Hybrid MP4".to_string()
    };
    draw_text(&mut pm, &sub, 72.0, 127.0, 11.5, 126.0, false, TextAlign::Center, [148, 158, 176, 255], true);
    pm
}

// --- 7. REPLAY BUFFER (Key, Symbolic Replay Icon + Animated SAVED Burst) ---

pub fn render_replay_key(
    connected: bool,
    active: bool,
    mode: &str,
    saved_burst: f32,
    hold_progress: f32,
) -> Pixmap {
    if !connected {
        return offline_key("REPLAY", SymIcon::Replay);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let cx = 72.0f32;
    let cy = 54.0f32;
    if saved_burst > 0.02 {
        draw_active_accent_wash(&mut pm, [16, 185, 129, 255], 0.24 + 0.18 * saved_burst);
        let r = 20.0 + (1.0 - saved_burst) * 42.0;
        stroke_circle(&mut pm, cx, cy, r, [52, 211, 153, (235.0 * saved_burst) as u8], 3.8);
    } else if active {
        draw_active_accent_wash(&mut pm, [56, 189, 248, 255], 0.26);
    }

    let acol = if saved_burst > 0.05 {
        [52, 211, 153, 255]
    } else if active {
        [56, 189, 248, 255]
    } else {
        [142, 152, 170, 225]
    };
    draw_symbolic_icon(&mut pm, SymIcon::Replay, cx, cy, 60, acol);

    if saved_burst > 0.1 {
        draw_text(&mut pm, "CLIP SAVED!", 72.0, 108.0, 14.0, 128.0, true, TextAlign::Center, [52, 211, 153, 255], true);
        draw_text(&mut pm, "Buffer Active", 72.0, 126.0, 11.5, 126.0, false, TextAlign::Center, [167, 243, 208, 230], true);
    } else {
        let title = match mode {
            "save" => "SAVE REPLAY",
            "smart" => if active { "SAVE CLIP" } else { "START REPLAY" },
            _ => "REPLAY BUF",
        };
        draw_text(&mut pm, title, 72.0, 107.0, 13.5, 128.0, true, TextAlign::Center, [240, 246, 255, 255], true);
        let sub = match (mode, active) {
            ("smart", true) => "Hold to Stop",
            (_, true) => "Buffer Active",
            _ => "Standby",
        };
        draw_text(
            &mut pm,
            sub,
            72.0,
            126.0,
            11.5,
            126.0,
            false,
            TextAlign::Center,
            if active { [125, 211, 252, 230] } else { [132, 142, 160, 255] },
            true,
        );
    }

    draw_hold_progress_ring(&mut pm, hold_progress, [248, 113, 113, 240]);
    pm
}

// --- 8. VIRTUAL CAMERA (Key, Symbolic Webcam + Breathing Pulse) ---

pub fn render_virtualcam_key(
    connected: bool,
    active: bool,
    pulse_phase: f32,
    hold_progress: f32,
) -> Pixmap {
    if !connected {
        return offline_key("VIRTUAL CAM", SymIcon::CameraWeb);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let cx = 72.0f32;
    let cy = 54.0f32;
    let pulse = 0.5 + 0.5 * pulse_phase.sin();
    if active {
        draw_active_accent_wash(&mut pm, [6, 182, 212, 255], 0.20 + 0.12 * pulse);
        stroke_circle(
            &mut pm,
            cx,
            cy,
            26.0 + pulse * 9.0,
            [34, 211, 238, ((1.0 - pulse * 0.72) * 175.0) as u8],
            2.4,
        );
    }

    let col = if active { [34, 211, 238, 255] } else { [142, 152, 170, 225] };
    draw_symbolic_icon(&mut pm, SymIcon::CameraWeb, cx, cy, 60, col);

    draw_text(&mut pm, "VIRTUAL CAM", 72.0, 107.0, 13.0, 128.0, true, TextAlign::Center, [240, 246, 255, 255], true);
    draw_text(
        &mut pm,
        if active { "ACTIVE" } else { "Off" },
        72.0,
        126.0,
        12.0,
        120.0,
        active,
        TextAlign::Center,
        if active { [34, 211, 238, 255] } else { [132, 142, 160, 255] },
        true,
    );
    draw_hold_progress_ring(&mut pm, hold_progress, [255, 255, 255, 240]);
    pm
}

// --- 9. STUDIO MODE & TRANSITION (Key + Dial) ---

pub fn render_studio_transition_key(
    connected: bool,
    mode: &str,
    studio_mode: bool,
    transition_name: &str,
    current_transition: &str,
    duration_ms: i64,
    flash: f32,
) -> Pixmap {
    if !connected {
        return offline_key("STUDIO", SymIcon::ViewDual);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let is_active = match mode {
        "studio_toggle" => studio_mode,
        "set_transition" => !transition_name.is_empty() && transition_name == current_transition,
        _ => studio_mode,
    };
    let col = if flash > 0.1 {
        [250, 204, 21, 255]
    } else if is_active {
        [167, 139, 250, 255]
    } else {
        [142, 152, 170, 225]
    };

    if is_active || flash > 0.1 {
        draw_active_accent_wash(&mut pm, col, if flash > 0.1 { 0.36 } else { 0.28 });
    }
    draw_symbolic_icon(&mut pm, SymIcon::ViewDual, 72.0, 54.0, 60, col);

    if flash > 0.02 {
        let r = 24.0 + (1.0 - flash) * 34.0;
        stroke_circle(&mut pm, 72.0, 54.0, r, [250, 204, 21, (220.0 * flash) as u8], 3.0);
    }

    match mode {
        "studio_toggle" => {
            draw_text(&mut pm, "STUDIO MODE", 72.0, 106.0, 13.0, 128.0, true, TextAlign::Center, [242, 248, 255, 255], true);
            draw_text(
                &mut pm,
                if studio_mode { "ENABLED" } else { "Off" },
                72.0,
                126.0,
                12.0,
                120.0,
                studio_mode,
                TextAlign::Center,
                if studio_mode { [196, 181, 253, 255] } else { [132, 142, 160, 255] },
                true,
            );
        }
        "set_transition" => {
            let tname = if transition_name.is_empty() { current_transition } else { transition_name };
            draw_text(&mut pm, tname, 72.0, 106.0, 13.5, 128.0, true, TextAlign::Center, [242, 248, 255, 255], true);
            draw_text(&mut pm, &format!("{duration_ms} ms"), 72.0, 126.0, 12.0, 120.0, false, TextAlign::Center, [196, 181, 253, 255], true);
        }
        _ => {
            draw_text(&mut pm, "TRANSITION", 72.0, 106.0, 13.5, 128.0, true, TextAlign::Center, [242, 248, 255, 255], true);
            let sub = if studio_mode {
                format!("{current_transition} · {duration_ms}ms")
            } else {
                "Enable Studio".to_string()
            };
            draw_text(&mut pm, &sub, 72.0, 126.0, 11.0, 128.0, false, TextAlign::Center, [196, 181, 253, 255], true);
        }
    }
    pm
}

pub fn render_studio_transition_dial(st: &ObsState, theme_style: Option<&ThemeStyle>) -> Pixmap {
    let mut pm = Pixmap::new(200, 100).unwrap();
    if !st.connected {
        if let Some(ts) = theme_style {
            draw_themed_card_frame(&mut pm, ts, None, Some([112, 120, 136, 175]));
        }
        draw_symbolic_icon(&mut pm, SymIcon::ViewDual, 100.0, 36.0, 26, [112, 120, 136, 210]);
        draw_text(&mut pm, "OBS Offline", 100.0, 68.0, 13.5, 180.0, true, TextAlign::Center, [156, 166, 184, 255], true);
        return pm;
    }
    if let Some(ts) = theme_style {
        draw_themed_card_frame(&mut pm, ts, None, None);
    }
    let accent = theme_style.map(|ts| ts.accent).unwrap_or([167, 139, 250, 255]);
    draw_symbolic_icon(&mut pm, SymIcon::ViewDual, 20.0, 20.0, 18, accent);
    draw_text(&mut pm, "TRANSITION", 34.0, 24.5, 11.5, 96.0, true, TextAlign::Left, accent, true);
    draw_text(&mut pm, &format!("{} ms", st.transition_duration_ms), 188.0, 24.5, 12.5, 76.0, true, TextAlign::Right, [246, 250, 255, 255], true);
    draw_text(&mut pm, &st.current_transition, 100.0, 56.0, 16.5, 180.0, true, TextAlign::Center, [255, 255, 255, 255], true);

    // Duration bar (0..2500ms)
    let frac = (st.transition_duration_ms as f32 / 2500.0).clamp(0.0, 1.0);
    fill_track_pill(&mut pm, 14.0, 76.0, 172.0, 7.0, 3.5, 34);
    fill_rounded_rect(&mut pm, 14.0, 76.0, (172.0 * frac).max(4.0), 7.0, 3.5, accent);
    pm
}

// --- 10. MEDIA SOURCE CONTROL (Key + Dial Scrubber) ---

pub fn render_media_key(
    connected: bool,
    source_name: &str,
    media_state: &str,
    cursor_ms: i64,
    duration_ms: i64,
    time_display: &str,
) -> Pixmap {
    if !connected {
        return offline_key(
            if source_name.is_empty() { "MEDIA" } else { source_name },
            SymIcon::Play,
        );
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let playing = media_state.contains("PLAYING") || media_state.contains("BUFFERING");
    let paused = media_state.contains("PAUSED");
    let accent = if playing {
        [74, 222, 128, 255]
    } else if paused {
        [251, 191, 36, 255]
    } else {
        [180, 190, 208, 240]
    };

    if playing {
        draw_active_accent_wash(&mut pm, [34, 197, 94, 255], 0.26);
        draw_symbolic_icon(&mut pm, SymIcon::Pause, 72.0, 48.0, 54, accent);
    } else {
        if paused {
            draw_active_accent_wash(&mut pm, [245, 158, 11, 255], 0.22);
        }
        draw_symbolic_icon(&mut pm, SymIcon::Play, 72.0, 48.0, 54, accent);
    }

    // Sleek progress bar
    let frac = if duration_ms > 0 {
        (cursor_ms as f32 / duration_ms as f32).clamp(0.0, 1.0)
    } else {
        0.0
    };
    fill_track_pill(&mut pm, 16.0, 82.0, 112.0, 6.0, 3.0, 34);
    if frac > 0.005 {
        fill_rounded_rect(&mut pm, 16.0, 82.0, 112.0 * frac, 6.0, 3.0, accent);
    }

    let title = if source_name.is_empty() { "Pick Media" } else { source_name };
    draw_text(&mut pm, title, 72.0, 108.0, 13.5, 128.0, true, TextAlign::Center, [242, 248, 255, 255], true);

    let time_str = if duration_ms > 0 && time_display == "down" {
        format!("-{}", format_duration_hms((duration_ms - cursor_ms).max(0) as u64))
    } else if duration_ms > 0 && time_display == "up" {
        format_duration_hms(cursor_ms.max(0) as u64)
    } else if playing {
        "Playing".to_string()
    } else if paused {
        "Paused".to_string()
    } else {
        "Stopped".to_string()
    };
    draw_text(&mut pm, &time_str, 72.0, 128.0, 12.0, 124.0, true, TextAlign::Center, [172, 184, 204, 255], true);
    pm
}

pub fn render_media_dial(
    connected: bool,
    source_name: &str,
    media_state: &str,
    cursor_ms: i64,
    duration_ms: i64,
    theme_style: Option<&ThemeStyle>,
) -> Pixmap {
    let mut pm = Pixmap::new(200, 100).unwrap();
    let playing = media_state.contains("PLAYING");
    let accent = if let Some(ts) = theme_style {
        if playing { ts.accent } else { ts.accent_secondary }
    } else if playing {
        [74, 222, 128, 255]
    } else {
        [129, 140, 248, 255]
    };

    if !connected || source_name.is_empty() {
        if let Some(ts) = theme_style {
            draw_themed_card_frame(&mut pm, ts, None, Some([112, 120, 136, 175]));
        }
        draw_symbolic_icon(&mut pm, SymIcon::Play, 100.0, 36.0, 24, [112, 120, 136, 210]);
        draw_text(
            &mut pm,
            if connected { "Pick Media Source" } else { "OBS Offline" },
            100.0,
            68.0,
            13.5,
            182.0,
            true,
            TextAlign::Center,
            [156, 166, 184, 255],
            true,
        );
        return pm;
    }
    if let Some(ts) = theme_style {
        draw_themed_card_frame(&mut pm, ts, None, None);
    }

    draw_symbolic_icon(
        &mut pm,
        if playing { SymIcon::Pause } else { SymIcon::Play },
        20.0,
        21.0,
        18,
        accent,
    );
    draw_text(&mut pm, source_name, 34.0, 26.0, 13.5, 108.0, true, TextAlign::Left, [244, 248, 255, 255], true);
    draw_text(&mut pm, if playing { "PLAY" } else { "PAUSE" }, 188.0, 25.0, 11.0, 52.0, true, TextAlign::Right, accent, true);

    let frac = if duration_ms > 0 { (cursor_ms as f32 / duration_ms as f32).clamp(0.0, 1.0) } else { 0.0 };
    fill_track_pill(&mut pm, 14.0, 51.0, 172.0, 8.0, 4.0, 34);
    fill_rounded_rect(&mut pm, 14.0, 51.0, (172.0 * frac).max(4.0), 8.0, 4.0, accent);
    let kx = (14.0 + frac * 172.0).clamp(18.0, 182.0);
    fill_circle(&mut pm, kx, 55.0, 7.2, [0, 0, 0, 180]);
    fill_circle(&mut pm, kx, 55.0, 6.2, [255, 255, 255, 255]);

    draw_text(&mut pm, &format_duration_hms(cursor_ms.max(0) as u64), 14.0, 83.0, 12.0, 84.0, true, TextAlign::Left, [210, 220, 234, 255], true);
    draw_text(&mut pm, &format_duration_hms(duration_ms.max(0) as u64), 186.0, 83.0, 12.0, 84.0, false, TextAlign::Right, [138, 148, 166, 255], true);
    pm
}

// --- 11. SOURCE FILTER (Key + Dial Parameter Adjuster) ---

pub fn render_filter_key(connected: bool, source_name: &str, filter_name: &str, enabled: bool) -> Pixmap {
    if !connected {
        return offline_key(
            if filter_name.is_empty() { "FILTER" } else { filter_name },
            SymIcon::FilterGear,
        );
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let col = if enabled { [244, 114, 182, 255] } else { [134, 144, 162, 220] };
    if enabled {
        draw_active_accent_wash(&mut pm, [236, 72, 153, 255], 0.28);
    }
    draw_symbolic_icon(&mut pm, SymIcon::FilterGear, 72.0, 54.0, 60, col);

    let title = if filter_name.is_empty() { "Pick Filter" } else { filter_name };
    draw_text(
        &mut pm,
        title,
        72.0,
        108.0,
        13.5,
        128.0,
        true,
        TextAlign::Center,
        if enabled { [255, 255, 255, 255] } else { [186, 194, 210, 255] },
        true,
    );
    let sub = if !enabled {
        "Off"
    } else if !source_name.is_empty() {
        source_name
    } else {
        "Enabled"
    };
    draw_text(
        &mut pm,
        sub,
        72.0,
        127.0,
        11.5,
        126.0,
        false,
        TextAlign::Center,
        if enabled { [249, 168, 212, 235] } else { [124, 132, 148, 255] },
        true,
    );
    pm
}

pub fn render_filter_dial(
    connected: bool,
    filter_name: &str,
    param_name: &str,
    value: f64,
    enabled: bool,
    theme_style: Option<&ThemeStyle>,
) -> Pixmap {
    let mut pm = Pixmap::new(200, 100).unwrap();
    let accent = if let Some(ts) = theme_style {
        if enabled { ts.accent } else { ts.text_secondary }
    } else if enabled {
        [244, 114, 182, 255]
    } else {
        [134, 144, 162, 225]
    };

    if !connected || filter_name.is_empty() {
        if let Some(ts) = theme_style {
            draw_themed_card_frame(&mut pm, ts, None, Some([112, 120, 136, 175]));
        }
        draw_symbolic_icon(&mut pm, SymIcon::FilterGear, 100.0, 36.0, 24, [112, 120, 136, 210]);
        draw_text(
            &mut pm,
            if connected { "Pick Filter" } else { "OBS Offline" },
            100.0,
            68.0,
            13.5,
            180.0,
            true,
            TextAlign::Center,
            [156, 166, 184, 255],
            true,
        );
        return pm;
    }
    if let Some(ts) = theme_style {
        let border_ov = if !enabled { Some([112, 120, 136, 185]) } else { None };
        draw_themed_card_frame(&mut pm, ts, None, border_ov);
    }

    draw_symbolic_icon(&mut pm, SymIcon::FilterGear, 20.0, 21.0, 18, accent);
    draw_text(&mut pm, filter_name, 34.0, 25.0, 13.5, 116.0, true, TextAlign::Left, [244, 248, 255, 255], true);
    draw_text(&mut pm, if enabled { "ON" } else { "OFF" }, 188.0, 25.0, 11.5, 36.0, true, TextAlign::Right, accent, true);

    let p_lbl = if param_name.is_empty() { "Press to Toggle" } else { param_name };
    draw_text(&mut pm, p_lbl, 14.0, 56.0, 12.5, 106.0, false, TextAlign::Left, [176, 188, 208, 255], true);
    if !param_name.is_empty() {
        draw_text(&mut pm, &format!("{value:.2}"), 188.0, 58.0, 18.0, 82.0, true, TextAlign::Right, accent, true);
    }
    draw_text(&mut pm, "Rotate: Adjust · Press: Toggle", 100.0, 85.0, 10.0, 184.0, false, TextAlign::Center, [120, 130, 148, 255], true);
    pm
}

// --- 12. SCREENSHOT (Key, Symbolic Camera + Shutter Flash Burst) ---

pub fn render_screenshot_key(connected: bool, target_name: &str, flash: f32) -> Pixmap {
    if !connected {
        return offline_key("SNAPSHOT", SymIcon::CameraPhoto);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    draw_symbolic_icon(&mut pm, SymIcon::CameraPhoto, 72.0, 54.0, 60, [125, 211, 252, 255]);

    draw_text(&mut pm, "SCREENSHOT", 72.0, 108.0, 13.0, 128.0, true, TextAlign::Center, [242, 248, 255, 255], true);
    let sub = if target_name.is_empty() { "Program Scene" } else { target_name };
    draw_text(&mut pm, sub, 72.0, 127.0, 11.5, 126.0, false, TextAlign::Center, [142, 154, 174, 255], true);

    if flash > 0.02 {
        fill_rounded_rect(&mut pm, 0.0, 0.0, 144.0, 144.0, 0.0, [255, 255, 255, (215.0 * flash) as u8]);
    }
    pm
}

// --- 13. COLLECTION & PROFILE SWITCHER (Key) ---

pub fn render_collection_profile_key(
    connected: bool,
    kind: &str,
    target_name: &str,
    is_active: bool,
) -> Pixmap {
    if !connected {
        return offline_key(
            if kind == "profile" { "PROFILE" } else { "COLLECTION" },
            SymIcon::FolderProfile,
        );
    }
    let mut pm = Pixmap::new(144, 144).unwrap();

    let accent = if kind == "profile" {
        [251, 191, 36, 255]
    } else {
        [96, 165, 250, 255]
    };
    let col = if is_active { accent } else { [142, 152, 170, 225] };
    if is_active {
        draw_active_accent_wash(&mut pm, accent, 0.28);
    }
    draw_symbolic_icon(&mut pm, SymIcon::FolderProfile, 72.0, 52.0, 58, col);

    let hdr = if kind == "profile" { "PROFILE" } else { "COLLECTION" };
    draw_text(&mut pm, hdr, 72.0, 99.0, 10.5, 120.0, true, TextAlign::Center, col, true);
    let lbl = if target_name.is_empty() { "Select..." } else { target_name };
    draw_text(&mut pm, lbl, 72.0, 121.0, 13.5, 128.0, true, TextAlign::Center, [244, 248, 255, 255], true);
    pm
}

// --- 14. OBS LIVE STATS MONITOR (Pure #000000 Black + Ballista System Metrics Styles) ---

struct ObsMetricView {
    short_label: &'static str,
    display_value: String,
    key_value: String,
    detail_label: String,
    peak_label: String,
    pct: f32,
    history: Vec<f32>,
    min_v: f32,
    max_v: f32,
    accent: [u8; 4],
}

fn build_obs_metric_view(
    st: &ObsState,
    metric_idx: usize,
    auto_heat: bool,
    custom_accent: [u8; 4],
) -> ObsMetricView {
    let drop_pct = st.dropped_percent();
    match metric_idx % 4 {
        0 => {
            let fps = st.stats.active_fps;
            let hist: Vec<f32> = st.stats.fps_history.iter().copied().collect();
            let max_fps = hist.iter().copied().fold(60.0f32, f32::max).max(30.0);
            let peak_fps = hist.iter().copied().fold(fps as f32, f32::max);
            let pct = ((fps as f32 / max_fps) * 100.0).clamp(0.0, 100.0);
            let heat = if fps > 0.1 && fps < 24.0 {
                [239, 68, 68, 255]
            } else if fps > 0.1 && fps < 54.0 {
                [245, 158, 11, 255]
            } else {
                [34, 197, 94, 255]
            };
            ObsMetricView {
                short_label: "FPS",
                display_value: format!("{fps:.1} fps"),
                key_value: format!("{fps:.1}"),
                detail_label: format!("{:.1}ms", st.stats.avg_frame_time_ms),
                peak_label: format!("Peak {:.0}", peak_fps),
                pct,
                history: hist,
                min_v: 0.0,
                max_v: max_fps * 1.05,
                accent: if auto_heat { heat } else { custom_accent },
            }
        }
        1 => {
            let br = st.stats.bitrate_kbps;
            let hist: Vec<f32> = st.stats.bitrate_history.iter().copied().collect();
            let max_br = hist.iter().copied().fold(6000.0f32, f32::max).max(1000.0);
            let peak_br = hist.iter().copied().fold(br as f32, f32::max);
            let pct = ((br as f32 / max_br) * 100.0).clamp(0.0, 100.0);
            let val_str = if br >= 1000.0 {
                format!("{:.1}M", br / 1000.0)
            } else {
                format!("{br:.0}k")
            };
            let heat = if st.stream.active {
                [56, 189, 248, 255]
            } else {
                [132, 146, 168, 255]
            };
            ObsMetricView {
                short_label: "RATE",
                display_value: if br >= 1000.0 {
                    format!("{:.1} Mbps", br / 1000.0)
                } else {
                    format!("{br:.0} kbps")
                },
                key_value: val_str,
                detail_label: if st.stream.active { "LIVE".into() } else { "OFF".into() },
                peak_label: format!("Peak {:.0}k", peak_br),
                pct,
                history: hist,
                min_v: 0.0,
                max_v: max_br,
                accent: if auto_heat { heat } else { custom_accent },
            }
        }
        2 => {
            let hist: Vec<f32> = st.stats.dropped_history.iter().copied().collect();
            let peak_d = hist.iter().copied().fold(drop_pct as f32, f32::max);
            let pct = (drop_pct as f32 * 10.0).clamp(0.0, 100.0);
            let heat = if drop_pct >= 2.0 {
                [239, 68, 68, 255]
            } else if drop_pct >= 0.2 {
                [245, 158, 11, 255]
            } else {
                [34, 197, 94, 255]
            };
            ObsMetricView {
                short_label: "DROP",
                display_value: format!("{drop_pct:.1}%"),
                key_value: format!("{drop_pct:.1}%"),
                detail_label: format!("{} fr", st.stream.skipped_frames.max(st.stats.output_skipped)),
                peak_label: format!("Peak {:.1}%", peak_d),
                pct,
                history: hist,
                min_v: 0.0,
                max_v: 10.0,
                accent: if auto_heat { heat } else { custom_accent },
            }
        }
        _ => {
            let cpu = st.stats.cpu_usage;
            let hist: Vec<f32> = st.stats.cpu_history.iter().copied().collect();
            let peak_c = hist.iter().copied().fold(cpu as f32, f32::max);
            let pct = (cpu as f32).clamp(0.0, 100.0);
            let heat = if cpu >= 75.0 {
                [239, 68, 68, 255]
            } else if cpu >= 45.0 {
                [245, 158, 11, 255]
            } else {
                [34, 197, 94, 255]
            };
            ObsMetricView {
                short_label: "CPU",
                display_value: format!("{cpu:.1}%"),
                key_value: format!("{cpu:.0}%"),
                detail_label: format!("{:.0}MB", st.stats.memory_mb),
                peak_label: format!("Peak {:.0}%", peak_c),
                pct,
                history: hist,
                min_v: 0.0,
                max_v: 100.0,
                accent: if auto_heat { heat } else { custom_accent },
            }
        }
    }
}

/// Renders an OBS Live Stats key (144x144) on a transparent canvas matching Ballista System Metrics:
/// `0 = Percentage`, `1 = Live Graph`, `2 = Radial Gauge`.
pub fn render_stats_key(
    st: &ObsState,
    metric_idx: usize,
    style_idx: usize,
    auto_heat: bool,
    custom_accent: [u8; 4],
    theme_style: Option<&ThemeStyle>,
) -> Pixmap {
    if !st.connected {
        if let Some(ts) = theme_style {
            let mut pm = Pixmap::new(144, 144).unwrap();
            let tag = if ts.hud_prefix.is_empty() {
                None
            } else {
                Some(format!("{}OFF", ts.hud_prefix))
            };
            draw_themed_card_frame(&mut pm, ts, tag.as_deref(), Some([112, 120, 136, 170]));
            draw_symbolic_icon(&mut pm, SymIcon::StatsMonitor, 72.0, 62.0, 48, [120, 130, 150, 200]);
            draw_text(&mut pm, "OFFLINE", 72.0, 122.0, 14.0, 120.0, true, TextAlign::Center, [160, 170, 190, 230], true);
            return pm;
        }
        return offline_key("OBS STATS", SymIcon::StatsMonitor);
    }
    let mut pm = Pixmap::new(144, 144).unwrap();
    let eff_custom = theme_style.map(|ts| ts.accent).unwrap_or(custom_accent);
    let m = build_obs_metric_view(st, metric_idx, auto_heat, eff_custom);
    let is_cyber = theme_style
        .map(|ts| ts.frame == ThemeFrameKind::CyberpunkHud)
        .unwrap_or(false);
    if let Some(ts) = theme_style {
        let tag = if ts.hud_prefix.is_empty() {
            None
        } else {
            Some(format!("{}{}", ts.hud_prefix, m.short_label))
        };
        draw_themed_card_frame(&mut pm, ts, tag.as_deref(), None);
    }
    let inset_x = if theme_style.is_some() { 15.0f32 } else { 10.0f32 };
    let top_shift = if is_cyber { 9.0f32 } else if theme_style.is_some() { 3.0f32 } else { 0.0f32 };

    match style_idx % 3 {
        1 => {
            // LIVE GRAPH (32-sample sparkline + gridlines + tip dot)
            let pad_x = inset_x;
            draw_text(&mut pm, m.short_label, pad_x, 26.0 + top_shift, 14.5, 56.0, true, TextAlign::Left, m.accent, true);
            draw_text(&mut pm, &m.key_value, 144.0 - pad_x, 27.0 + top_shift, 17.5, 72.0, true, TextAlign::Right, [255, 255, 255, 255], true);
            let gy = 39.0 + top_shift;
            let gh = (118.0 - gy).max(52.0);
            draw_metrics_sparkline(
                &mut pm,
                pad_x,
                gy,
                144.0 - pad_x * 2.0,
                gh,
                &m.history,
                32,
                m.min_v,
                m.max_v,
                m.accent,
                2.4,
                true,
            );
            draw_text(&mut pm, &m.detail_label, 72.0, 133.0, 11.0, 116.0, false, TextAlign::Center, [160, 166, 184, 230], true);
        }
        2 => {
            // RADIAL GAUGE (270° rounded-cap arc)
            let cx = 72.0f32;
            let cy = 67.0 + top_shift * 0.45;
            let radius = if theme_style.is_some() { 41.0f32 } else { 47.0f32 };
            let lw = if theme_style.is_some() { 8.5f32 } else { 9.5f32 };
            stroke_arc_track(&mut pm, cx, cy, radius, 135.0, 270.0, lw);
            let frac = (m.pct / 100.0).clamp(0.02, 1.0);
            stroke_arc(&mut pm, cx, cy, radius, 135.0, 270.0 * frac, m.accent, lw);
            draw_text(&mut pm, &m.key_value, cx, cy + 8.5, 24.0, 78.0, true, TextAlign::Center, [255, 255, 255, 255], true);
            draw_text(&mut pm, m.short_label, cx, 129.0, 13.5, 112.0, true, TextAlign::Center, [192, 198, 218, 255], true);
        }
        _ => {
            // PERCENTAGE / VALUE + SLEEK PILL / CYBER BAR
            let pad_x = if theme_style.is_some() { 16.0f32 } else { 14.0f32 };
            draw_text(&mut pm, m.short_label, 72.0, 29.0 + top_shift, 15.5, 116.0, true, TextAlign::Center, m.accent, true);
            draw_text(&mut pm, &m.key_value, 72.0, 77.0 + top_shift * 0.4, 32.0, 118.0, true, TextAlign::Center, [255, 255, 255, 255], true);
            draw_text(&mut pm, &m.detail_label, 72.0, 100.0 + top_shift * 0.3, 12.5, 112.0, false, TextAlign::Center, [175, 182, 204, 240], true);

            let bar_w = 144.0 - pad_x * 2.0;
            let bar_h = 9.5f32;
            let bar_y = 115.0f32;
            let bar_r = if is_cyber { 1.8 } else { 4.75 };
            fill_track_pill(&mut pm, pad_x, bar_y, bar_w, bar_h, bar_r, 36);
            let fill_w = (bar_w * (m.pct / 100.0).clamp(0.0, 1.0)).max(bar_h).min(bar_w);
            fill_rounded_rect(&mut pm, pad_x, bar_y, fill_w, bar_h, bar_r, m.accent);
        }
    }
    pm
}

/// Renders an OBS Live Stats Stream Deck + Dial card (200x100) matching Ballista System Metrics'
/// 3 styles + 4 bottom pagination dots, automatically framed when an OBS Icon Theme is active.
pub fn render_stats_dial(
    st: &ObsState,
    metric_idx: usize,
    style_idx: usize,
    auto_heat: bool,
    custom_accent: [u8; 4],
    theme_style: Option<&ThemeStyle>,
) -> Pixmap {
    let mut pm = Pixmap::new(200, 100).unwrap();
    if !st.connected {
        if let Some(ts) = theme_style {
            draw_themed_card_frame(&mut pm, ts, None, Some([112, 120, 136, 175]));
        }
        draw_symbolic_icon(&mut pm, SymIcon::StatsMonitor, 100.0, 36.0, 24, [112, 120, 136, 210]);
        draw_text(&mut pm, "OBS Stats · Offline", 100.0, 68.0, 13.0, 182.0, true, TextAlign::Center, [156, 166, 184, 255], true);
        return pm;
    }

    if let Some(ts) = theme_style {
        draw_themed_card_frame(&mut pm, ts, None, None);
    }
    let eff_custom = theme_style.map(|ts| ts.accent).unwrap_or(custom_accent);
    let m = build_obs_metric_view(st, metric_idx, auto_heat, eff_custom);
    let pad_x = if theme_style.is_some() { 14.0f32 } else { 12.0f32 };
    let dot_y = 89.5f32;

    match style_idx % 3 {
        2 => {
            // RADIAL GAUGE Left + Telemetry Right
            let r = 32.0f32;
            let cx = pad_x + r + 8.0;
            let cy = 47.0f32;
            let lw = 6.5f32;
            stroke_arc_track(&mut pm, cx, cy, r, 135.0, 270.0, lw);
            let frac = (m.pct / 100.0).clamp(0.02, 1.0);
            stroke_arc(&mut pm, cx, cy, r, 135.0, 270.0 * frac, m.accent, lw);
            draw_text(&mut pm, &m.key_value, cx, cy + 6.0, 16.5, r * 1.9, true, TextAlign::Center, [255, 255, 255, 255], true);

            let rx = cx + r + 14.0;
            let rw = (200.0 - rx - pad_x).max(40.0);
            draw_text(&mut pm, m.short_label, rx, 28.0, 15.0, rw, true, TextAlign::Left, m.accent, true);
            draw_text(&mut pm, &m.detail_label, rx, 50.0, 13.5, rw, false, TextAlign::Left, [220, 224, 240, 255], true);
            draw_text(&mut pm, &m.peak_label, rx, 70.0, 11.5, rw, false, TextAlign::Left, [156, 162, 184, 255], true);
        }
        0 => {
            // PERCENTAGE / VALUE + BIG BAR + DETAIL
            draw_text(&mut pm, m.short_label, pad_x, 22.0, 14.5, 80.0, true, TextAlign::Left, m.accent, true);
            draw_text(&mut pm, &m.detail_label, 200.0 - pad_x, 22.0, 12.5, 96.0, false, TextAlign::Right, [190, 194, 214, 255], true);
            draw_text(&mut pm, &m.display_value, 100.0, 57.0, 28.0, 176.0, true, TextAlign::Center, [255, 255, 255, 255], true);

            let bar_h = 8.0f32;
            let bar_y = 74.0f32;
            let bar_w = 200.0 - pad_x * 2.0;
            fill_track_pill(&mut pm, pad_x, bar_y, bar_w, bar_h, 4.0, 36);
            let fill_w = (bar_w * (m.pct / 100.0).clamp(0.0, 1.0)).max(bar_h).min(bar_w);
            fill_rounded_rect(&mut pm, pad_x, bar_y, fill_w, bar_h, 4.0, m.accent);
        }
        _ => {
            // LIVE GRAPH (64-sample sparkline + gridlines + glowing white live tip dot)
            draw_text(&mut pm, m.short_label, pad_x, 22.0, 15.0, 56.0, true, TextAlign::Left, m.accent, true);
            draw_text(&mut pm, &m.detail_label, pad_x + 48.0, 22.0, 12.5, 62.0, false, TextAlign::Left, [188, 192, 212, 255], true);
            draw_text(&mut pm, &m.display_value, 200.0 - pad_x, 23.0, 17.5, 88.0, true, TextAlign::Right, [255, 255, 255, 255], true);

            draw_metrics_sparkline(
                &mut pm,
                pad_x,
                32.0,
                200.0 - pad_x * 2.0,
                50.0,
                &m.history,
                64,
                m.min_v,
                m.max_v,
                m.accent,
                2.2,
                true,
            );
        }
    }

    // Bottom 4 metric pager dots
    let dot_count = 4usize;
    let dot_gap = 10.5f32;
    let total_dots_w = (dot_count - 1) as f32 * dot_gap;
    let start_dx = (200.0 - total_dots_w) * 0.5;
    for i in 0..dot_count {
        let dx = start_dx + i as f32 * dot_gap;
        if i == (metric_idx % dot_count) {
            fill_circle(&mut pm, dx, dot_y, 3.8, [0, 0, 0, 110]);
            fill_circle(&mut pm, dx, dot_y, 2.9, m.accent);
        } else {
            fill_circle(&mut pm, dx, dot_y, 2.9, [0, 0, 0, 100]);
            fill_circle(&mut pm, dx, dot_y, 2.0, [255, 255, 255, 76]);
        }
    }
    pm
}

// --- Store Asset Generator (`--generate-assets`) ---

pub fn generate_store_assets(assets_dir: &Path) -> Result<(), String> {
    std::fs::create_dir_all(assets_dir).map_err(|e| e.to_string())?;

    // 1. Plugin Icon (512x512) — Modern Studio Broadcast Badge + Stereo VU Bars
    let mut icon = Pixmap::new(512, 512).unwrap();
    fill_linear_gradient(
        &mut icon,
        0.0,
        0.0,
        512.0,
        512.0,
        96.0,
        (0.0, 0.0),
        (512.0, 512.0),
        &[(0.0, [18, 26, 44, 255]), (0.55, [15, 20, 34, 255]), (1.0, [24, 14, 38, 255])],
    );
    stroke_rounded_rect(&mut icon, 10.0, 10.0, 492.0, 492.0, 90.0, [56, 189, 248, 170], 8.0);

    stroke_circle(&mut icon, 256.0, 232.0, 152.0, [56, 189, 248, 95], 12.0);
    stroke_arc(&mut icon, 256.0, 232.0, 152.0, 135.0, 185.0, [16, 185, 129, 255], 16.0);
    stroke_arc(&mut icon, 256.0, 232.0, 152.0, 320.0, 55.0, [245, 158, 11, 255], 16.0);
    stroke_arc(&mut icon, 256.0, 232.0, 152.0, 15.0, 30.0, [239, 68, 68, 255], 16.0);

    for (bx, lvl) in [(178.0f32, 0.78f32), (232.0, 0.92), (286.0, 0.68)] {
        let top = 128.0;
        let bh = 200.0;
        let bot = top + bh;
        fill_rounded_rect(&mut icon, bx, top, 42.0, bh, 12.0, [10, 14, 24, 240]);
        let fh = bh * lvl;
        fill_linear_gradient(
            &mut icon,
            bx + 4.0,
            bot - fh,
            34.0,
            fh,
            9.0,
            (bx, bot),
            (bx, top),
            &[
                (0.0, [16, 185, 129, 255]),
                (0.62, [74, 222, 128, 255]),
                (0.80, [245, 158, 11, 255]),
                (0.95, [239, 68, 68, 255]),
            ],
        );
        fill_rounded_rect(&mut icon, bx + 4.0, bot - fh - 14.0, 34.0, 7.0, 3.0, [255, 255, 255, 245]);
    }

    fill_rounded_rect(&mut icon, 146.0, 378.0, 220.0, 66.0, 20.0, [220, 38, 38, 240]);
    fill_circle(&mut icon, 190.0, 411.0, 11.0, [255, 255, 255, 255]);
    draw_text(&mut icon, "OBS", 282.0, 429.0, 46.0, 160.0, true, TextAlign::Center, [255, 255, 255, 255], true);

    icon.save_png(assets_dir.join("icon.png")).map_err(|e| e.to_string())?;

    // 2. Spotlight Banner (1168x420)
    let mut banner = Pixmap::new(1168, 420).unwrap();
    fill_linear_gradient(
        &mut banner,
        0.0,
        0.0,
        1168.0,
        420.0,
        0.0,
        (0.0, 0.0),
        (1168.0, 420.0),
        &[(0.0, [13, 18, 32, 255]), (0.55, [19, 24, 42, 255]), (1.0, [36, 16, 36, 255])],
    );
    fill_circle(&mut banner, 940.0, 210.0, 210.0, [16, 185, 129, 14]);
    fill_circle(&mut banner, 260.0, 120.0, 180.0, [56, 189, 248, 12]);

    fill_rounded_rect(&mut banner, 64.0, 76.0, 168.0, 34.0, 10.0, [220, 38, 38, 235]);
    draw_text(&mut banner, "NATIVE RUST · 30 FPS", 148.0, 99.0, 13.5, 158.0, true, TextAlign::Center, [255, 255, 255, 255], false);
    draw_text(&mut banner, "OBS Studio", 64.0, 186.0, 64.0, 560.0, true, TextAlign::Left, [248, 250, 255, 255], true);
    draw_text(&mut banner, "Live Dial VU Meters · Symbolic Keys · Full Broadcast Suite", 64.0, 236.0, 23.0, 600.0, false, TextAlign::Left, [186, 206, 232, 255], true);

    for (i, tag) in ["obs-websocket v5", "2-State Keys", "Stream Deck +", "15 Unified Actions"].iter().enumerate() {
        let tx = 64.0 + i as f32 * 148.0;
        fill_rounded_rect(&mut banner, tx, 284.0, 138.0, 36.0, 10.0, [28, 38, 58, 225]);
        stroke_rounded_rect(&mut banner, tx, 284.0, 138.0, 36.0, 10.0, [56, 189, 248, 120], 1.5);
        draw_text(&mut banner, tag, tx + 69.0, 307.0, 13.5, 126.0, true, TextAlign::Center, [224, 242, 254, 255], false);
    }

    let card_x = 710.0;
    let card_y = 68.0;
    fill_rounded_rect(&mut banner, card_x, card_y, 396.0, 284.0, 24.0, [4, 5, 8, 245]);
    stroke_rounded_rect(&mut banner, card_x, card_y, 396.0, 284.0, 24.0, [56, 189, 248, 140], 2.5);
    let keys_demo = [
        (SymIcon::Display, [56, 189, 248, 255], "Gaming", true),
        (SymIcon::StreamFull, [239, 68, 68, 255], "ON AIR", true),
        (SymIcon::Mic, [74, 222, 128, 255], "Wave XLR", false),
    ];
    for (i, (ic, col, lbl, glow)) in keys_demo.iter().enumerate() {
        let kx = card_x + 24.0 + i as f32 * 122.0;
        let ky = card_y + 24.0;
        if *glow {
            let top = lerp_rgba([0, 0, 0, 255], *col, 0.30);
            let mid = lerp_rgba([0, 0, 0, 255], *col, 0.10);
            fill_linear_gradient(
                &mut banner,
                kx,
                ky,
                104.0,
                136.0,
                14.0,
                (kx, ky),
                (kx, ky + 136.0),
                &[(0.0, top), (0.58, mid), (1.0, [0, 0, 0, 255])],
            );
        } else {
            fill_rounded_rect(&mut banner, kx, ky, 104.0, 136.0, 14.0, [0, 0, 0, 255]);
        }
        draw_symbolic_icon(&mut banner, *ic, kx + 52.0, ky + 56.0, 50, *col);
        draw_text(&mut banner, lbl, kx + 52.0, ky + 114.0, 13.0, 92.0, true, TextAlign::Center, [244, 248, 255, 255], false);
    }
    fill_rounded_rect(&mut banner, card_x + 24.0, card_y + 178.0, 348.0, 82.0, 14.0, [0, 0, 0, 255]);
    draw_symbolic_icon(&mut banner, SymIcon::Mic, card_x + 48.0, card_y + 198.0, 18, [74, 222, 128, 255]);
    draw_text(&mut banner, "Wave XLR  ·  Live Dial VU Strip", card_x + 64.0, card_y + 203.0, 13.0, 290.0, true, TextAlign::Left, [236, 244, 255, 255], false);
    fill_linear_gradient(&mut banner, card_x + 42.0, card_y + 216.0, 260.0, 12.0, 4.0, (card_x + 42.0, 0.0), (card_x + 354.0, 0.0), &[(0.0, [16, 185, 129, 255]), (0.72, [245, 158, 11, 255]), (0.95, [239, 68, 68, 255])]);
    fill_rounded_rect(&mut banner, card_x + 42.0, card_y + 238.0, 312.0, 7.0, 3.5, [255, 255, 255, 36]);
    fill_rounded_rect(&mut banner, card_x + 42.0, card_y + 238.0, 234.0, 7.0, 3.5, [56, 189, 248, 255]);
    fill_circle(&mut banner, card_x + 276.0, card_y + 241.5, 7.5, [255, 255, 255, 255]);

    banner.save_png(assets_dir.join("thumbnail.png")).map_err(|e| e.to_string())?;
    Ok(())
}
