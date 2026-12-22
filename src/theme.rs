use crate::draw::{draw_text, stroke_arc, TextAlign};
use image::codecs::gif::GifDecoder;
use image::codecs::png::PngDecoder;
use image::codecs::webp::WebPDecoder;
use image::{AnimationDecoder, DynamicImage, RgbaImage};
use serde::Deserialize;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io::BufReader;
use std::path::Path;
use tiny_skia::Pixmap;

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

#[derive(Debug, Deserialize)]
struct RawPackManifest {
    id: String,
    name: String,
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
    pub slots: HashMap<String, ThemeSlotVisual>,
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
            slots,
        })
    }

    pub fn slot_visual(&self, slot_key: &str) -> Option<&ThemeSlotVisual> {
        self.slots.get(slot_key)
    }

    pub fn render_themed_key(
        &self,
        slot_key: &str,
        elapsed_ms: u64,
        bottom_label: &str,
        label_col: [u8; 4],
        hold_progress: f32,
        hold_col: [u8; 4],
    ) -> Option<Pixmap> {
        let vis = self.slots.get(slot_key)?;
        let mut pm = vis.frame_at(elapsed_ms).clone();

        if !bottom_label.trim().is_empty() {
            // Subtle dark shadow + crisp centered bottom label inside the clean bottom band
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
    fn loads_real_twitch_and_cyberpunk_packs_with_animated_webp_when_present() {
        let twitch_dir = Path::new("/home/oscar/Github Projects/OBS-Twitch-Icons");
        if twitch_dir.join("pack.json").is_file() {
            let th = ObsIconTheme::load(twitch_dir).expect("load OBS-Twitch-Icons");
            assert_eq!(th.pack_id, "com_oparada_ObsTwitchIcons");
            assert!(th.slots.len() >= 32, "expected 33 slots, got {}", th.slots.len());
            let stream_live = th.slot_visual("stream.live").expect("stream.live slot");
            assert!(stream_live.is_animated(), "Twitch stream.live must be animated WebP");
            assert_eq!(stream_live.frames.len(), 12);
            let pm = th
                .render_themed_key("stream.live", 180, "00:12:34", [255, 255, 255, 255], 0.0, [255, 0, 60, 255])
                .expect("render themed key");
            assert_eq!((pm.width(), pm.height()), (144, 144));
        }

        let cyber_dir = Path::new("/home/oscar/Github Projects/OBS-Cyberpunk-Icons");
        if cyber_dir.join("pack.json").is_file() {
            let th = ObsIconTheme::load(cyber_dir).expect("load OBS-Cyberpunk-Icons");
            assert_eq!(th.pack_id, "com_oparada_ObsCyberpunkIcons");
            assert!(th.slots.len() >= 32, "expected 33 slots, got {}", th.slots.len());
            // Verify Option A: standby is static 1-frame PNG, active is variable-delay burst-glitch WebP!
            let scene_idle = th.slot_visual("scene.idle").expect("scene.idle");
            let scene_pgm = th.slot_visual("scene.program").expect("scene.program");
            assert!(!scene_idle.is_animated(), "Standby scene.idle must stay calm (1 frame)");
            assert!(scene_pgm.is_animated(), "Active scene.program must be burst-glitch animated WebP");
            assert_eq!(scene_pgm.frames.len(), 4);
            // Calm hold: frame 0 for the first 2.5+ seconds!
            assert_eq!(scene_pgm.frame_index_at(0), 0);
            assert_eq!(scene_pgm.frame_index_at(2000), 0);
            assert_ne!(scene_pgm.frame_index_at(2650), 0);
        }
    }
}
