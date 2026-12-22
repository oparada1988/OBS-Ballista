use crate::draw::{
    draw_text, fill_linear_gradient, parse_hex_rgba, stroke_arc, stroke_line, stroke_rounded_rect,
    TextAlign,
};
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, RgbaImage};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use std::sync::{Arc, Mutex};
use tiny_skia::{Color, FillRule, Paint, PathBuilder, Pixmap, Stroke, Transform};

#[allow(dead_code)]
#[derive(Debug, Clone, Deserialize)]
pub struct AvailableThemePack {
    pub id: String,
    pub name: String,
    #[serde(default)]
    pub version: String,
    #[serde(default)]
    pub dir: String,
    #[serde(default)]
    pub animated: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ThemeFrameKind {
    Glass,
    CyberpunkHud,
}

#[derive(Debug, Clone)]
pub struct ThemeStyle {
    pub frame: ThemeFrameKind,
    pub bg_top: [u8; 4],
    pub bg_bottom: [u8; 4],
    pub border: [u8; 4],
    pub accent: [u8; 4],
    pub accent_secondary: [u8; 4],
    pub muted_accent: [u8; 4],
    pub text_primary: [u8; 4],
    pub text_secondary: [u8; 4],
    pub scanlines: bool,
    pub hud_prefix: String,
}

impl ThemeStyle {
    pub fn default_for_pack(pack_id: &str) -> Self {
        let low = pack_id.to_lowercase();
        if low.contains("cyberpunk") {
            Self {
                frame: ThemeFrameKind::CyberpunkHud,
                bg_top: [14, 18, 28, 242],
                bg_bottom: [8, 11, 18, 248],
                border: [252, 238, 10, 235],
                accent: [252, 238, 10, 255],
                accent_secondary: [0, 240, 255, 255],
                muted_accent: [255, 42, 109, 255],
                text_primary: [244, 248, 255, 255],
                text_secondary: [148, 210, 224, 255],
                scanlines: true,
                hud_prefix: "SYS //".to_string(),
            }
        } else {
            Self {
                frame: ThemeFrameKind::Glass,
                bg_top: [26, 15, 48, 232],
                bg_bottom: [13, 8, 24, 242],
                border: [145, 70, 255, 215],
                accent: [145, 70, 255, 255],
                accent_secondary: [192, 132, 252, 255],
                muted_accent: [255, 59, 92, 255],
                text_primary: [246, 245, 255, 255],
                text_secondary: [185, 168, 222, 255],
                scanlines: false,
                hud_prefix: String::new(),
            }
        }
    }

    pub fn with_override_color(&self, hex_opt: Option<&str>) -> Self {
        let mut out = self.clone();
        if let Some(hex) = hex_opt {
            if let Some(col) = parse_hex_rgba(hex) {
                out.border = [col[0], col[1], col[2], out.border[3]];
                out.accent = col;
            }
        }
        out
    }

    fn from_raw(pack_id: &str, raw: Option<&RawThemeStyle>) -> Self {
        let mut st = Self::default_for_pack(pack_id);
        let Some(r) = raw else {
            return st;
        };
        if let Some(ref f) = r.frame {
            st.frame = match f.trim().to_lowercase().as_str() {
                "cyberpunk_hud" | "cyberpunk" | "hud" => ThemeFrameKind::CyberpunkHud,
                _ => ThemeFrameKind::Glass,
            };
        }
        if let Some(ref h) = r.bg_top {
            if let Some(c) = parse_hex_rgba(h) {
                st.bg_top = [c[0], c[1], c[2], st.bg_top[3]];
            }
        }
        if let Some(ref h) = r.bg_bottom {
            if let Some(c) = parse_hex_rgba(h) {
                st.bg_bottom = [c[0], c[1], c[2], st.bg_bottom[3]];
            }
        }
        if let Some(ref h) = r.border {
            if let Some(c) = parse_hex_rgba(h) {
                st.border = [c[0], c[1], c[2], st.border[3]];
            }
        }
        if let Some(ref h) = r.accent {
            if let Some(c) = parse_hex_rgba(h) {
                st.accent = c;
            }
        }
        if let Some(ref h) = r.accent_secondary {
            if let Some(c) = parse_hex_rgba(h) {
                st.accent_secondary = c;
            }
        }
        if let Some(ref h) = r.muted_accent {
            if let Some(c) = parse_hex_rgba(h) {
                st.muted_accent = c;
            }
        }
        if let Some(ref h) = r.text_primary {
            if let Some(c) = parse_hex_rgba(h) {
                st.text_primary = c;
            }
        }
        if let Some(ref h) = r.text_secondary {
            if let Some(c) = parse_hex_rgba(h) {
                st.text_secondary = c;
            }
        }
        if let Some(sl) = r.scanlines {
            st.scanlines = sl;
        }
        if let Some(ref pfx) = r.hud_prefix {
            st.hud_prefix = pfx.clone();
        }
        st
    }
}

#[derive(Debug, Deserialize)]
struct RawThemeStyle {
    frame: Option<String>,
    bg_top: Option<String>,
    bg_bottom: Option<String>,
    border: Option<String>,
    accent: Option<String>,
    accent_secondary: Option<String>,
    muted_accent: Option<String>,
    text_primary: Option<String>,
    text_secondary: Option<String>,
    scanlines: Option<bool>,
    hud_prefix: Option<String>,
}

#[derive(Debug, Deserialize)]
struct RawPackManifest {
    id: String,
    name: String,
    #[serde(default)]
    theme_style: Option<RawThemeStyle>,
    #[serde(default)]
    icons: Vec<RawPackIcon>,
}

#[derive(Debug, Deserialize)]
struct RawPackIcon {
    file: String,
    #[serde(default)]
    slot: Option<String>,
}

#[derive(Clone)]
pub struct ThemeFrame {
    pub pixmap: Pixmap,
    pub delay_ms: u32,
}

#[derive(Clone)]
pub struct ThemeSlotVisual {
    pub frames: Vec<ThemeFrame>,
    pub total_ms: u64,
}

impl ThemeSlotVisual {
    pub fn is_animated(&self) -> bool {
        self.frames.len() > 1 && self.total_ms > 0
    }

    pub fn frame_index_at(&self, elapsed_ms: u64) -> usize {
        if self.frames.len() <= 1 || self.total_ms == 0 {
            return 0;
        }
        let mut t = elapsed_ms % self.total_ms;
        for (idx, f) in self.frames.iter().enumerate() {
            let d = (f.delay_ms.max(20)) as u64;
            if t < d {
                return idx;
            }
            t -= d;
        }
        0
    }

    #[allow(dead_code)]
    pub fn frame_at(&self, elapsed_ms: u64) -> &Pixmap {
        let idx = self.frame_index_at(elapsed_ms);
        &self.frames[idx].pixmap
    }
}

#[allow(dead_code)]
#[derive(Clone)]
pub struct ObsIconTheme {
    pub pack_id: String,
    pub name: String,
    pub style: ThemeStyle,
    pub slots: HashMap<String, ThemeSlotVisual>,
    recolor_cache: Arc<Mutex<HashMap<(String, usize, String), Pixmap>>>,
}

/// Draws a themed Twitch Obsidian-Glass or Cyberpunk Tactical-HUD card frame on any
/// `144x144` key or `200x100` Stream Deck + dial Pixmap.
pub fn draw_themed_card_frame(
    pm: &mut Pixmap,
    style: &ThemeStyle,
    hud_tag: Option<&str>,
    border_override: Option<[u8; 4]>,
) {
    let w = pm.width() as f32;
    let h = pm.height() as f32;
    let border_col = border_override.unwrap_or(style.border);

    match style.frame {
        ThemeFrameKind::Glass => {
            let pad = 3.0f32;
            let rad = if w > h { 11.0 } else { 18.0 };
            fill_linear_gradient(
                pm,
                pad,
                pad,
                w - pad * 2.0,
                h - pad * 2.0,
                rad,
                (0.0, pad),
                (0.0, h - pad),
                &[(0.0, style.bg_top), (1.0, style.bg_bottom)],
            );
            // Subtle top-edge glass sheen wash
            let sheen_top = [border_col[0], border_col[1], border_col[2], 34];
            let sheen_bot = [border_col[0], border_col[1], border_col[2], 0];
            fill_linear_gradient(
                pm,
                pad + 1.0,
                pad + 1.0,
                w - (pad + 1.0) * 2.0,
                (h - pad * 2.0) * 0.45,
                rad - 1.0,
                (0.0, pad),
                (0.0, h * 0.5),
                &[(0.0, sheen_top), (1.0, sheen_bot)],
            );
            // Soft outer halo + crisp glass border
            stroke_rounded_rect(
                pm,
                pad,
                pad,
                w - pad * 2.0,
                h - pad * 2.0,
                rad,
                [border_col[0], border_col[1], border_col[2], 70],
                3.6,
            );
            stroke_rounded_rect(
                pm,
                pad,
                pad,
                w - pad * 2.0,
                h - pad * 2.0,
                rad,
                border_col,
                1.8,
            );
        }
        ThemeFrameKind::CyberpunkHud => {
            let pad = 3.5f32;
            let cut = if w > h { 11.0 } else { 15.0 };
            let x0 = pad;
            let y0 = pad;
            let x1 = w - pad;
            let y1 = h - pad;

            // Chamfered polygon path (top-left & bottom-right tactical bevels)
            let mut pb = PathBuilder::new();
            pb.move_to(x0 + cut, y0);
            pb.line_to(x1, y0);
            pb.line_to(x1, y1 - cut);
            pb.line_to(x1 - cut, y1);
            pb.line_to(x0, y1);
            pb.line_to(x0, y0 + cut);
            pb.close();

            if let Some(path) = pb.finish() {
                // Dark tactical plate fill
                let mut bg_paint = Paint::default();
                bg_paint.set_color(Color::from_rgba8(
                    style.bg_top[0],
                    style.bg_top[1],
                    style.bg_top[2],
                    style.bg_top[3],
                ));
                bg_paint.anti_alias = true;
                pm.fill_path(&path, &bg_paint, FillRule::Winding, Transform::identity(), None);

                // Subtle colored ambient corner glow at top
                let glow_top = [border_col[0], border_col[1], border_col[2], 26];
                let glow_bot = [border_col[0], border_col[1], border_col[2], 0];
                fill_linear_gradient(
                    pm,
                    x0 + 2.0,
                    y0 + 2.0,
                    (x1 - x0) - 4.0,
                    (y1 - y0) * 0.42,
                    2.0,
                    (0.0, y0),
                    (0.0, y0 + (y1 - y0) * 0.45),
                    &[(0.0, glow_top), (1.0, glow_bot)],
                );

                // Subtle CRT / HUD scanlines inside frame
                if style.scanlines {
                    let mut y = (y0 as i32) + 4;
                    let y_end = (y1 as i32) - 4;
                    while y < y_end {
                        stroke_line(
                            pm,
                            x0 + 4.0,
                            y as f32,
                            x1 - 4.0,
                            y as f32,
                            [255, 255, 255, 8],
                            1.0,
                        );
                        y += 3;
                    }
                }

                // Soft outer neon bloom + crisp chamfered border
                let mut halo_paint = Paint::default();
                halo_paint.set_color(Color::from_rgba8(border_col[0], border_col[1], border_col[2], 62));
                halo_paint.anti_alias = true;
                pm.stroke_path(
                    &path,
                    &halo_paint,
                    &Stroke { width: 3.6, ..Stroke::default() },
                    Transform::identity(),
                    None,
                );

                let mut border_paint = Paint::default();
                border_paint.set_color(Color::from_rgba8(
                    border_col[0],
                    border_col[1],
                    border_col[2],
                    border_col[3],
                ));
                border_paint.anti_alias = true;
                pm.stroke_path(
                    &path,
                    &border_paint,
                    &Stroke { width: 1.7, ..Stroke::default() },
                    Transform::identity(),
                    None,
                );
            }

            // Bottom-right solid cyber bevel accent triangle
            let mut tri = PathBuilder::new();
            let t_sz = (cut - 2.5).max(5.0);
            tri.move_to(x1 - 1.5, y1 - t_sz);
            tri.line_to(x1 - 1.5, y1 - 1.5);
            tri.line_to(x1 - t_sz, y1 - 1.5);
            tri.close();
            if let Some(tpath) = tri.finish() {
                let mut tp = Paint::default();
                tp.set_color(Color::from_rgba8(border_col[0], border_col[1], border_col[2], 225));
                tp.anti_alias = true;
                pm.fill_path(&tpath, &tp, FillRule::Winding, Transform::identity(), None);
            }

            // Left-edge vertical tactical accent bar
            stroke_line(
                pm,
                x0 + 2.5,
                y1 - 24.0,
                x0 + 2.5,
                y1 - 5.0,
                border_col,
                2.2,
            );

            // Optional micro HUD tag in top-left corner
            if let Some(tag) = hud_tag {
                if !tag.is_empty() {
                    draw_text(
                        pm,
                        tag,
                        x0 + cut + 1.0,
                        y0 + 13.0,
                        8.5,
                        w * 0.55,
                        true,
                        TextAlign::Left,
                        [border_col[0], border_col[1], border_col[2], 210],
                        false,
                    );
                }
            }
        }
    }
}

fn rgb_to_hsv(r: f32, g: f32, b: f32) -> (f32, f32, f32) {
    let max = r.max(g).max(b);
    let min = r.min(g).min(b);
    let d = max - min;
    let h = if d < 1e-6 {
        0.0
    } else if (max - r).abs() < 1e-6 {
        60.0 * (((g - b) / d).rem_euclid(6.0))
    } else if (max - g).abs() < 1e-6 {
        60.0 * (((b - r) / d) + 2.0)
    } else {
        60.0 * (((r - g) / d) + 4.0)
    };
    let s = if max < 1e-6 { 0.0 } else { d / max };
    (h, s, max)
}

fn hsv_to_rgb(h: f32, s: f32, v: f32) -> (f32, f32, f32) {
    let c = v * s;
    let x = c * (1.0 - (((h / 60.0).rem_euclid(2.0)) - 1.0).abs());
    let m = v - c;
    let (r1, g1, b1) = match (h.rem_euclid(360.0) / 60.0) as u32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    ((r1 + m).clamp(0.0, 1.0), (g1 + m).clamp(0.0, 1.0), (b1 + m).clamp(0.0, 1.0))
}

/// Smart chroma-preserving recolor: leaves dark glass/HUD backgrounds and pure white
/// highlights/text crisp and untouched while remapping colored borders, neon glows,
/// and accent glyphs smoothly to `target_rgba`.
pub fn recolor_pixmap_chroma(src: &Pixmap, target_rgba: [u8; 4]) -> Pixmap {
    let (th, ts, _) = rgb_to_hsv(
        target_rgba[0] as f32 / 255.0,
        target_rgba[1] as f32 / 255.0,
        target_rgba[2] as f32 / 255.0,
    );
    let mut out = src.clone();
    for px in out.data_mut().chunks_exact_mut(4) {
        let a = px[3];
        if a == 0 {
            continue;
        }
        let af = a as f32 / 255.0;
        // Unpremultiply
        let r = (px[0] as f32 / 255.0 / af).clamp(0.0, 1.0);
        let g = (px[1] as f32 / 255.0 / af).clamp(0.0, 1.0);
        let b = (px[2] as f32 / 255.0 / af).clamp(0.0, 1.0);
        let (_h, s, v) = rgb_to_hsv(r, g, b);

        // Preserve neutral dark glass/HUD backgrounds & crisp white text/icons
        if s < 0.14 || v < 0.11 {
            continue;
        }
        // Smooth blend ramp across saturation 0.14..0.30 so glows stay silky smooth
        let blend = ((s - 0.14) / 0.16).clamp(0.0, 1.0);
        let new_s = (s * (0.35 + 0.65 * ts)).clamp(0.0, 1.0);
        let (nr, ng, nb) = hsv_to_rgb(th, new_s, v);
        let fr = r + (nr - r) * blend;
        let fg = g + (ng - g) * blend;
        let fb = b + (nb - b) * blend;

        // Re-premultiply
        px[0] = (fr * af * 255.0).round().clamp(0.0, 255.0) as u8;
        px[1] = (fg * af * 255.0).round().clamp(0.0, 255.0) as u8;
        px[2] = (fb * af * 255.0).round().clamp(0.0, 255.0) as u8;
    }
    out
}

fn rgba_to_key_pixmap(img: &RgbaImage) -> Option<Pixmap> {
    let resized = if img.width() == 144 && img.height() == 144 {
        img.clone()
    } else {
        DynamicImage::ImageRgba8(img.clone())
            .resize_exact(144, 144, image::imageops::FilterType::Lanczos3)
            .to_rgba8()
    };
    let mut pm = Pixmap::new(144, 144)?;
    let dst = pm.data_mut();
    for (src, d) in resized.as_raw().chunks_exact(4).zip(dst.chunks_exact_mut(4)) {
        let a = src[3] as u32;
        d[0] = ((src[0] as u32 * a + 127) / 255) as u8;
        d[1] = ((src[1] as u32 * a + 127) / 255) as u8;
        d[2] = ((src[2] as u32 * a + 127) / 255) as u8;
        d[3] = src[3];
    }
    Some(pm)
}

fn decode_frames_from_file(path: &Path) -> Option<ThemeSlotVisual> {
    let ext = path
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    let mut raw_frames: Vec<(RgbaImage, u32)> = Vec::new();
    if ext == "webp" {
        if let Ok(f) = File::open(path) {
            if let Ok(dec) = WebPDecoder::new(BufReader::new(f)) {
                if dec.has_animation() {
                    for frame in dec.into_frames().take(96).flatten() {
                        let (num, denom) = frame.delay().numer_denom_ms();
                        let ms = if denom == 0 { num } else { num / denom }.max(35);
                        raw_frames.push((frame.into_buffer(), ms));
                    }
                }
            }
        }
    } else if ext == "gif" {
        if let Ok(f) = File::open(path) {
            if let Ok(dec) = GifDecoder::new(BufReader::new(f)) {
                for frame in dec.into_frames().take(96).flatten() {
                    let (num, denom) = frame.delay().numer_denom_ms();
                    let ms = if denom == 0 { num } else { num / denom }.max(35);
                    raw_frames.push((frame.into_buffer(), ms));
                }
            }
        }
    } else if ext == "png" || ext == "apng" {
        if let Ok(f) = File::open(path) {
            if let Ok(dec) = PngDecoder::new(BufReader::new(f)) {
                if dec.is_apng().unwrap_or(false) {
                    if let Ok(apng) = dec.apng() {
                        for frame in apng.into_frames().take(96).flatten() {
                            let (num, denom) = frame.delay().numer_denom_ms();
                            let ms = if denom == 0 { num } else { num / denom }.max(35);
                            raw_frames.push((frame.into_buffer(), ms));
                        }
                    }
                }
            }
        }
    }

    if raw_frames.is_empty() {
        let img = image::open(path).ok()?.to_rgba8();
        raw_frames.push((img, 0));
    }

    let mut frames = Vec::with_capacity(raw_frames.len());
    let mut total_ms: u64 = 0;
    for (rgba, delay_ms) in raw_frames {
        if let Some(pm) = rgba_to_key_pixmap(&rgba) {
            if frames.len() > 0 || delay_ms > 0 {
                total_ms = total_ms.saturating_add(delay_ms.max(35) as u64);
            }
            frames.push(ThemeFrame {
                pixmap: pm,
                delay_ms,
            });
        }
    }
    if frames.is_empty() {
        return None;
    }
    if frames.len() == 1 {
        total_ms = 0;
    }
    Some(ThemeSlotVisual { frames, total_ms })
}

impl ObsIconTheme {
    pub fn load(pack_dir: &Path) -> Option<Self> {
        let manifest_path = pack_dir.join("pack.json");
        let text = fs::read_to_string(&manifest_path).ok()?;
        let raw: RawPackManifest = serde_json::from_str(&text).ok()?;
        let style = ThemeStyle::from_raw(&raw.id, raw.theme_style.as_ref());
        let mut slots = HashMap::new();
        for icon in raw.icons {
            let Some(slot_key) = icon.slot.filter(|s| !s.trim().is_empty()) else {
                continue;
            };
            let full = pack_dir.join(&icon.file);
            if !full.is_file() {
                continue;
            }
            if let Some(vis) = decode_frames_from_file(&full) {
                slots.insert(slot_key, vis);
            }
        }
        if slots.is_empty() {
            return None;
        }
        Some(Self {
            pack_id: raw.id,
            name: raw.name,
            style,
            slots,
            recolor_cache: Arc::new(Mutex::new(HashMap::new())),
        })
    }

    pub fn slot_visual(&self, slot_key: &str) -> Option<&ThemeSlotVisual> {
        self.slots.get(slot_key)
    }

    pub fn effective_style(&self, theme_color_hex: Option<&str>) -> ThemeStyle {
        self.style.with_override_color(theme_color_hex)
    }

    pub fn render_themed_key(
        &self,
        slot_key: &str,
        elapsed_ms: u64,
        bottom_label: &str,
        label_col: [u8; 4],
        hold_progress: f32,
        hold_col: [u8; 4],
        theme_color_hex: Option<&str>,
    ) -> Option<Pixmap> {
        let vis = self.slots.get(slot_key)?;
        let fidx = vis.frame_index_at(elapsed_ms);
        let mut pm = if let Some(hex) = theme_color_hex.filter(|s| !s.trim().is_empty()) {
            if let Some(target_rgba) = parse_hex_rgba(hex) {
                let cache_key = (slot_key.to_string(), fidx, hex.to_lowercase());
                let cached = self
                    .recolor_cache
                    .lock()
                    .ok()
                    .and_then(|c| c.get(&cache_key).cloned());
                if let Some(hit) = cached {
                    hit
                } else {
                    let recolored = recolor_pixmap_chroma(&vis.frames[fidx].pixmap, target_rgba);
                    if let Ok(mut guard) = self.recolor_cache.lock() {
                        if guard.len() > 256 {
                            guard.clear();
                        }
                        guard.insert(cache_key, recolored.clone());
                    }
                    recolored
                }
            } else {
                vis.frames[fidx].pixmap.clone()
            }
        } else {
            vis.frames[fidx].pixmap.clone()
        };

        if !bottom_label.trim().is_empty() {
            draw_text(
                &mut pm,
                bottom_label,
                72.0,
                125.5,
                14.5,
                124.0,
                true,
                TextAlign::Center,
                [0, 0, 0, 215],
                true,
            );
            draw_text(
                &mut pm,
                bottom_label,
                72.0,
                124.0,
                14.5,
                124.0,
                true,
                TextAlign::Center,
                label_col,
                true,
            );
        }

        if hold_progress > 0.01 {
            let sweep = hold_progress.clamp(0.0, 1.0) * 360.0;
            stroke_arc(&mut pm, 72.0, 72.0, 62.0, -90.0, sweep, hold_col, 5.0);
        }

        Some(pm)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_real_twitch_and_cyberpunk_packs_with_animated_webp_and_recolor() {
        let twitch_dir = Path::new("/home/oscar/Github Projects/OBS-Twitch-Icons");
        if twitch_dir.join("pack.json").is_file() {
            let th = ObsIconTheme::load(twitch_dir).expect("load OBS-Twitch-Icons");
            assert_eq!(th.pack_id, "com_oparada_ObsTwitchIcons");
            assert_eq!(th.style.frame, ThemeFrameKind::Glass);
            assert!(th.slots.len() >= 32, "expected 33 slots, got {}", th.slots.len());
            let stream_live = th.slot_visual("stream.live").expect("stream.live slot");
            assert!(stream_live.is_animated(), "Twitch stream.live must be animated WebP");
            let pm = th
                .render_themed_key(
                    "stream.live",
                    180,
                    "00:12:34",
                    [255, 255, 255, 255],
                    0.0,
                    [255, 0, 60, 255],
                    Some("#00e5ff"),
                )
                .expect("render themed key with recolor");
            assert_eq!((pm.width(), pm.height()), (144, 144));
        }

        let cyber_dir = Path::new("/home/oscar/Github Projects/OBS-Cyberpunk-Icons");
        if cyber_dir.join("pack.json").is_file() {
            let th = ObsIconTheme::load(cyber_dir).expect("load OBS-Cyberpunk-Icons");
            assert_eq!(th.pack_id, "com_oparada_ObsCyberpunkIcons");
            assert_eq!(th.style.frame, ThemeFrameKind::CyberpunkHud);
            assert!(th.slots.len() >= 32, "expected 33 slots, got {}", th.slots.len());
            let scene_idle = th.slot_visual("scene.idle").expect("scene.idle");
            let scene_pgm = th.slot_visual("scene.program").expect("scene.program");
            assert!(!scene_idle.is_animated(), "Standby scene.idle must stay calm (1 frame)");
            assert!(scene_pgm.is_animated(), "Active scene.program must be burst-glitch animated WebP");
            assert_eq!(scene_pgm.frame_index_at(0), 0);
            assert_eq!(scene_pgm.frame_index_at(2000), 0);
            assert_ne!(scene_pgm.frame_index_at(2650), 0);
        }
    }
}
