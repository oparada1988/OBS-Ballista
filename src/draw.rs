use ab_glyph::{Font, FontRef, PxScale, ScaleFont};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use tiny_skia::{
    Color, GradientStop, LineCap, LineJoin, LinearGradient, Paint, PathBuilder, Pixmap, Point,
    SpreadMode, Stroke, Transform,
};

static BOLD_FONT_BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();
static REG_FONT_BYTES: OnceLock<Option<Vec<u8>>> = OnceLock::new();

fn load_font(bold: bool) -> Option<FontRef<'static>> {
    let lock = if bold { &BOLD_FONT_BYTES } else { &REG_FONT_BYTES };
    let bytes = lock.get_or_init(|| {
        let candidates: &[&str] = if bold {
            &[
                "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Bold.ttf",
                "/usr/share/fonts/google-noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Bold.ttf",
                "/usr/share/fonts/dejavu-sans-fonts/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
                "/usr/share/fonts/truetype/adwaita/AdwaitaSans-Regular.ttf",
                "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
            ]
        } else {
            &[
                "/usr/share/fonts/truetype/adwaita/AdwaitaSans-Regular.ttf",
                "/usr/share/fonts/adwaita-sans-fonts/AdwaitaSans-Regular.ttf",
                "/usr/share/fonts/truetype/liberation/LiberationSans-Regular.ttf",
                "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
                "/usr/share/fonts/google-noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/truetype/noto/NotoSans-Regular.ttf",
                "/usr/share/fonts/TTF/DejaVuSans.ttf",
            ]
        };
        for c in candidates {
            if let Ok(data) = fs::read(c) {
                if FontRef::try_from_slice(&data).is_ok() {
                    return Some(data);
                }
            }
        }
        None
    });
    bytes.as_deref().and_then(|b| FontRef::try_from_slice(b).ok())
}

#[derive(Clone, Copy)]
pub enum TextAlign {
    Left,
    Center,
    Right,
}

pub fn rgba_color(c: [u8; 4]) -> Color {
    Color::from_rgba8(c[0], c[1], c[2], c[3])
}

pub fn parse_hex_rgba(hex: &str) -> Option<[u8; 4]> {
    let clean = hex.trim().trim_start_matches('#');
    if clean.len() == 6 {
        let r = u8::from_str_radix(&clean[0..2], 16).ok()?;
        let g = u8::from_str_radix(&clean[2..4], 16).ok()?;
        let b = u8::from_str_radix(&clean[4..6], 16).ok()?;
        Some([r, g, b, 255])
    } else {
        None
    }
}

pub fn lerp_rgba(a: [u8; 4], b: [u8; 4], t: f32) -> [u8; 4] {
    let t = t.clamp(0.0, 1.0);
    [
        (a[0] as f32 + (b[0] as f32 - a[0] as f32) * t).round() as u8,
        (a[1] as f32 + (b[1] as f32 - a[1] as f32) * t).round() as u8,
        (a[2] as f32 + (b[2] as f32 - a[2] as f32) * t).round() as u8,
        (a[3] as f32 + (b[3] as f32 - a[3] as f32) * t).round() as u8,
    ]
}

fn rounded_rect_path(x: f32, y: f32, w: f32, h: f32, r: f32) -> Option<tiny_skia::Path> {
    if w <= 0.1 || h <= 0.1 {
        return None;
    }
    let r = r.min(w * 0.5).min(h * 0.5).max(0.0);
    let mut pb = PathBuilder::new();
    pb.move_to(x + r, y);
    pb.line_to(x + w - r, y);
    if r > 0.0 {
        pb.quad_to(x + w, y, x + w, y + r);
    }
    pb.line_to(x + w, y + h - r);
    if r > 0.0 {
        pb.quad_to(x + w, y + h, x + w - r, y + h);
    }
    pb.line_to(x + r, y + h);
    if r > 0.0 {
        pb.quad_to(x, y + h, x, y + h - r);
    }
    pb.line_to(x, y + r);
    if r > 0.0 {
        pb.quad_to(x, y, x + r, y);
    }
    pb.close();
    pb.finish()
}

pub fn fill_rounded_rect(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, col: [u8; 4]) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(rgba_color(col));
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
}

pub fn stroke_rounded_rect(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    col: [u8; 4],
    stroke_w: f32,
) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(rgba_color(col));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_w,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

pub fn fill_linear_gradient(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    r: f32,
    p0: (f32, f32),
    p1: (f32, f32),
    stops: &[(f32, [u8; 4])],
) {
    let Some(path) = rounded_rect_path(x, y, w, h, r) else {
        return;
    };
    let gstops: Vec<GradientStop> = stops
        .iter()
        .map(|(pos, col)| GradientStop::new(*pos, rgba_color(*col)))
        .collect();
    let Some(shader) = LinearGradient::new(
        Point::from_xy(p0.0, p0.1),
        Point::from_xy(p1.0, p1.1),
        gstops,
        SpreadMode::Pad,
        Transform::identity(),
    ) else {
        return;
    };
    let mut paint = Paint {
        shader,
        anti_alias: true,
        ..Paint::default()
    };
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
}

pub fn fill_circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, col: [u8; 4]) {
    if r <= 0.1 {
        return;
    }
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(rgba_color(col));
    paint.anti_alias = true;
    pm.fill_path(&path, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
}

pub fn stroke_circle(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, col: [u8; 4], stroke_w: f32) {
    if r <= 0.1 {
        return;
    }
    let Some(path) = PathBuilder::from_circle(cx, cy, r) else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(rgba_color(col));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_w,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

pub fn stroke_line(
    pm: &mut Pixmap,
    x0: f32,
    y0: f32,
    x1: f32,
    y1: f32,
    col: [u8; 4],
    width: f32,
) {
    let mut pb = PathBuilder::new();
    pb.move_to(x0, y0);
    pb.line_to(x1, y1);
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(rgba_color(col));
    paint.anti_alias = true;
    let stroke = Stroke {
        width,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

pub fn stroke_arc(
    pm: &mut Pixmap,
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    sweep_deg: f32,
    col: [u8; 4],
    stroke_w: f32,
) {
    if sweep_deg.abs() < 0.5 || r <= 0.5 {
        return;
    }
    let steps = ((sweep_deg.abs() / 5.0).ceil() as usize).clamp(4, 96);
    let mut pb = PathBuilder::new();
    for i in 0..=steps {
        let t = i as f32 / steps as f32;
        let deg = start_deg + sweep_deg * t;
        let rad = deg.to_radians();
        let x = cx + r * rad.cos();
        let y = cy + r * rad.sin();
        if i == 0 {
            pb.move_to(x, y);
        } else {
            pb.line_to(x, y);
        }
    }
    let Some(path) = pb.finish() else {
        return;
    };
    let mut paint = Paint::default();
    paint.set_color(rgba_color(col));
    paint.anti_alias = true;
    let stroke = Stroke {
        width: stroke_w,
        line_cap: LineCap::Round,
        line_join: LineJoin::Round,
        ..Stroke::default()
    };
    pm.stroke_path(&path, &paint, &stroke, Transform::identity(), None);
}

/// Blits an RGB image scaled cleanly (nearest/bilinear) into a sub-rectangle of `pm`.
pub fn blit_rgb_into_rect(
    pm: &mut Pixmap,
    rgb: &[u8],
    src_w: u32,
    src_h: u32,
    dx: i32,
    dy: i32,
    dw: i32,
    dh: i32,
    alpha: f32,
) {
    if src_w == 0 || src_h == 0 || dw <= 0 || dh <= 0 {
        return;
    }
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let data = pm.data_mut();
    for y in 0..dh {
        let py = dy + y;
        if py < 0 || py >= ph {
            continue;
        }
        let sy = ((y as f32 / dh as f32) * src_h as f32) as u32;
        let sy = sy.min(src_h - 1);
        for x in 0..dw {
            let px = dx + x;
            if px < 0 || px >= pw {
                continue;
            }
            let sx = ((x as f32 / dw as f32) * src_w as f32) as u32;
            let sx = sx.min(src_w - 1);
            let sidx = ((sy * src_w + sx) * 3) as usize;
            if sidx + 2 >= rgb.len() {
                continue;
            }
            let didx = ((py as usize) * (pw as usize) + (px as usize)) * 4;
            let r = rgb[sidx] as f32;
            let g = rgb[sidx + 1] as f32;
            let b = rgb[sidx + 2] as f32;
            let new_a = (255.0 * a + data[didx + 3] as f32 * inv).round().clamp(0.0, 255.0) as u8;
            data[didx] = (r * a + data[didx] as f32 * inv).round().clamp(0.0, new_a as f32) as u8;
            data[didx + 1] = (g * a + data[didx + 1] as f32 * inv).round().clamp(0.0, new_a as f32) as u8;
            data[didx + 2] = (b * a + data[didx + 2] as f32 * inv).round().clamp(0.0, new_a as f32) as u8;
            data[didx + 3] = new_a;
        }
    }
}

/// Renders a Ballista System Metrics-style right-aligned sparkline with subtle horizontal
/// gridlines, vertical gradient area fill, crisp stroke, and glowing white live tip dot.
pub fn draw_metrics_sparkline(
    pm: &mut Pixmap,
    x: f32,
    y: f32,
    w: f32,
    h: f32,
    vals: &[f32],
    max_samples: usize,
    min_v: f32,
    max_v: f32,
    accent: [u8; 4],
    stroke_w: f32,
    show_tip_dot: bool,
) {
    if w <= 4.0 || h <= 4.0 {
        return;
    }
    // 3 subtle horizontal reference gridlines (matching Ballista system_metrics.rs)
    for frac in [0.25f32, 0.50, 0.75] {
        let gy = y + h * frac;
        stroke_line(pm, x, gy, x + w, gy, [255, 255, 255, 22], 1.0);
    }

    let max_samples = max_samples.max(2);
    let skip = vals.len().saturating_sub(max_samples);
    let slice = &vals[skip..];
    let n = slice.len();
    if n < 2 {
        return;
    }

    let span = (max_v - min_v).max(0.001);
    let step_x = w / (max_samples - 1) as f32;
    let start_offset = max_samples - n;

    let mut fill_pb = PathBuilder::new();
    let mut line_pb = PathBuilder::new();
    let first_x = x + start_offset as f32 * step_x;
    let mut last_x = first_x;
    let mut tip_y = y + h;

    fill_pb.move_to(first_x, y + h);
    for (i, &v) in slice.iter().enumerate() {
        let px = x + (start_offset + i) as f32 * step_x;
        let norm = ((v - min_v) / span).clamp(0.0, 1.0);
        let py = y + h * (1.0 - norm);
        fill_pb.line_to(px, py);
        if i == 0 {
            line_pb.move_to(px, py);
        } else {
            line_pb.line_to(px, py);
        }
        last_x = px;
        tip_y = py;
    }
    fill_pb.line_to(last_x, y + h);
    fill_pb.close();

    if let Some(fp) = fill_pb.finish() {
        if let Some(shader) = LinearGradient::new(
            Point::from_xy(0.0, y),
            Point::from_xy(0.0, y + h),
            vec![
                GradientStop::new(0.0, rgba_color([accent[0], accent[1], accent[2], 118])),
                GradientStop::new(1.0, rgba_color([accent[0], accent[1], accent[2], 10])),
            ],
            SpreadMode::Pad,
            Transform::identity(),
        ) {
            let paint = Paint {
                shader,
                anti_alias: true,
                ..Paint::default()
            };
            pm.fill_path(&fp, &paint, tiny_skia::FillRule::Winding, Transform::identity(), None);
        }
    }

    if let Some(lp) = line_pb.finish() {
        let mut paint = Paint::default();
        paint.set_color(rgba_color([accent[0], accent[1], accent[2], 250]));
        paint.anti_alias = true;
        let stroke = Stroke {
            width: stroke_w,
            line_cap: LineCap::Round,
            line_join: LineJoin::Round,
            ..Stroke::default()
        };
        pm.stroke_path(&lp, &paint, &stroke, Transform::identity(), None);
    }

    if show_tip_dot {
        fill_circle(pm, last_x, tip_y, 2.7, [255, 255, 255, 255]);
    }
}

fn measure_text(font: &FontRef<'_>, text: &str, px_size: f32) -> f32 {
    let scaled = font.as_scaled(PxScale::from(px_size));
    let mut w = 0.0f32;
    let mut prev = None;
    for ch in text.chars() {
        let gid = font.glyph_id(ch);
        if let Some(p) = prev {
            w += scaled.kern(p, gid);
        }
        w += scaled.h_advance(gid);
        prev = Some(gid);
    }
    w
}

fn clip_text(font: &FontRef<'_>, text: &str, px_size: f32, max_w: f32) -> String {
    if measure_text(font, text, px_size) <= max_w {
        return text.to_string();
    }
    let scaled = font.as_scaled(PxScale::from(px_size));
    let ell = "…";
    let ell_w = measure_text(font, ell, px_size);
    let mut out = String::new();
    let mut w = 0.0f32;
    for ch in text.chars() {
        let adv = scaled.h_advance(font.glyph_id(ch));
        if w + adv + ell_w > max_w {
            break;
        }
        out.push(ch);
        w += adv;
    }
    if out.is_empty() {
        text.chars().take(1).collect()
    } else {
        out.push_str(ell);
        out
    }
}

fn blend_rgba8(pm: &mut Pixmap, x: i32, y: i32, r: u8, g: u8, b: u8, alpha: f32) {
    let pw = pm.width() as i32;
    let ph = pm.height() as i32;
    if x < 0 || y < 0 || x >= pw || y >= ph || alpha <= 0.004 {
        return;
    }
    let idx = (y as usize * pm.width() as usize + x as usize) * 4;
    let data = pm.data_mut();
    let a = alpha.clamp(0.0, 1.0);
    let inv = 1.0 - a;
    let new_a = (255.0 * a + data[idx + 3] as f32 * inv).round().clamp(0.0, 255.0) as u8;
    data[idx] = (r as f32 * a + data[idx] as f32 * inv).round().clamp(0.0, new_a as f32) as u8;
    data[idx + 1] = (g as f32 * a + data[idx + 1] as f32 * inv).round().clamp(0.0, new_a as f32) as u8;
    data[idx + 2] = (b as f32 * a + data[idx + 2] as f32 * inv).round().clamp(0.0, new_a as f32) as u8;
    data[idx + 3] = new_a;
}

pub fn draw_text(
    pm: &mut Pixmap,
    text: &str,
    x: f32,
    y_baseline: f32,
    px_size: f32,
    max_w: f32,
    bold: bool,
    align: TextAlign,
    rgba: [u8; 4],
    shadow: bool,
) {
    let Some(font) = load_font(bold).or_else(|| load_font(!bold)) else {
        return;
    };
    let clipped = clip_text(&font, text, px_size, max_w);
    let total_w = measure_text(&font, &clipped, px_size);
    let start_x = match align {
        TextAlign::Left => x,
        TextAlign::Center => x - total_w * 0.5,
        TextAlign::Right => x - total_w,
    };

    let scaled = font.as_scaled(PxScale::from(px_size));

    let render_pass = |pm: &mut Pixmap, ox: f32, oy: f32, col: [u8; 4]| {
        let mut cursor_x = start_x + ox;
        let mut prev = None;
        let base_alpha = col[3] as f32 / 255.0;
        for ch in clipped.chars() {
            let gid = font.glyph_id(ch);
            if let Some(p) = prev {
                cursor_x += scaled.kern(p, gid);
            }
            let glyph = gid.with_scale_and_position(
                PxScale::from(px_size),
                ab_glyph::point(cursor_x, y_baseline + oy),
            );
            if let Some(outlined) = font.outline_glyph(glyph) {
                let bounds = outlined.px_bounds();
                outlined.draw(|gx, gy, cov| {
                    let px = bounds.min.x.floor() as i32 + gx as i32;
                    let py = bounds.min.y.floor() as i32 + gy as i32;
                    blend_rgba8(pm, px, py, col[0], col[1], col[2], cov * base_alpha);
                });
            }
            cursor_x += scaled.h_advance(gid);
            prev = Some(gid);
        }
    };

    if shadow {
        render_pass(pm, 0.8, 1.3, [0, 0, 0, ((rgba[3] as f32) * 0.82) as u8]);
    }
    render_pass(pm, 0.0, 0.0, rgba);
}

// --- Transparent Overlay & Borderless Active Accent Gradient Helpers ---

/// Paints a smooth, transparent-alpha vertical accent wash across the full key
/// (rich accent glow at the top fading cleanly to alpha=0 at the bottom so custom
/// key background colors show seamlessly underneath, and default `#000000` hardware
/// black looks identical to a top-to-black wash).
pub fn draw_active_accent_wash(pm: &mut Pixmap, accent: [u8; 4], strength: f32) {
    let w = pm.width() as f32;
    let h = pm.height() as f32;
    let s = strength.clamp(0.0, 0.75);
    let top_a = (255.0 * s).round().clamp(0.0, 255.0) as u8;
    let mid_a = (255.0 * s * 0.34).round().clamp(0.0, 255.0) as u8;
    let top = [accent[0], accent[1], accent[2], top_a];
    let mid = [accent[0], accent[1], accent[2], mid_a];
    let bot = [accent[0], accent[1], accent[2], 0];
    fill_linear_gradient(
        pm,
        0.0,
        0.0,
        w,
        h,
        0.0,
        (0.0, 0.0),
        (0.0, h),
        &[(0.0, top), (0.58, mid), (1.0, bot)],
    );
}

/// Paints a translucent meter/fader trough that stays invisible on pure black LCDs
/// while keeping bars & faders crisp and legible over bright or patterned wallpapers.
pub fn fill_track_pill(pm: &mut Pixmap, x: f32, y: f32, w: f32, h: f32, r: f32, highlight_alpha: u8) {
    fill_rounded_rect(pm, x, y, w, h, r, [0, 0, 0, 122]);
    fill_rounded_rect(pm, x, y, w, h, r, [255, 255, 255, highlight_alpha]);
}

/// Paints a radial gauge background arc with dark translucent backing for wallpaper legibility.
pub fn stroke_arc_track(pm: &mut Pixmap, cx: f32, cy: f32, r: f32, start_deg: f32, sweep_deg: f32, stroke_w: f32) {
    stroke_arc(pm, cx, cy, r, start_deg, sweep_deg, [0, 0, 0, 112], stroke_w + 1.4);
    stroke_arc(pm, cx, cy, r, start_deg, sweep_deg, [255, 255, 255, 34], stroke_w);
}

/// Atomically writes a resting PNG snapshot for `SetMedia` so Ballista saves a crisp static thumbnail.
pub fn write_png_atomic(cache_dir: &Path, stem: &str, pm: &Pixmap) -> Option<PathBuf> {
    let _ = fs::create_dir_all(cache_dir);
    let safe: String = stem
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '_' || c == '-' { c } else { '_' })
        .collect();
    let final_path = cache_dir.join(format!("{safe}.png"));
    let tmp_path = cache_dir.join(format!("{safe}.tmp.png"));
    pm.save_png(&tmp_path).ok()?;
    fs::rename(&tmp_path, &final_path).ok()?;
    Some(final_path)
}

pub fn format_duration_hms(ms: u64) -> String {
    let total_secs = ms / 1000;
    let h = total_secs / 3600;
    let m = (total_secs % 3600) / 60;
    let s = total_secs % 60;
    if h > 0 {
        format!("{h:02}:{m:02}:{s:02}")
    } else {
        format!("{m:02}:{s:02}")
    }
}
