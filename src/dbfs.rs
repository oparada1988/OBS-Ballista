/// Exact OBS Studio logarithmic fader curve (matching OBS `obs-audio-controls.c` & Elgato `dbfs.js`)
/// plus broadcast-grade ballistic VU meter smoothing (fast attack, smooth IEC/PPM exponential decay,
/// floating peak-hold ticks, clip indicator, and muted-activity ghost metering).

pub const OBS_DB_MIN: f64 = -96.0;
pub const VU_FLOOR_DB: f32 = -60.0;

pub fn db_to_mul(db: f64) -> f64 {
    if db <= OBS_DB_MIN || !db.is_finite() {
        0.0
    } else {
        10.0_f64.powf(db / 20.0)
    }
}

pub fn mul_to_db(mul: f64) -> f64 {
    if mul <= 0.0 || !mul.is_finite() {
        f64::NEG_INFINITY
    } else {
        20.0 * mul.log10()
    }
}

/// Converts normalized OBS slider position `[0.0, 1.0]` to dBFS (`-inf ..= 0.0`).
pub fn percent_to_db(value: f64) -> f64 {
    const OFFSET: f64 = 6.0;
    const LIMIT: f64 = 96.0;
    if value <= 0.0 {
        return f64::NEG_INFINITY;
    }
    if value >= 1.0 {
        return 0.0;
    }
    let n = LIMIT + OFFSET;
    -(n * (n / OFFSET).powf(-value)) + OFFSET
}

/// Converts dBFS (`-96.0 ..= 0.0`) to normalized OBS slider position `[0.0, 1.0]`.
pub fn db_to_percent(db: f64) -> f64 {
    const OFFSET: f64 = 6.0;
    const LIMIT: f64 = 96.0;
    if !db.is_finite() || db <= -LIMIT {
        return 0.0;
    }
    if db >= 0.0 {
        return 1.0;
    }
    let n = LIMIT + OFFSET;
    let n10 = n.log10();
    ((n10 - (-db + OFFSET).log10()) / (n10 - OFFSET.log10())).clamp(0.0, 1.0)
}

/// Formats a dB readout cleanly like OBS Studio (`-12.4 dB`, `0.0 dB`, `-∞ dB`).
pub fn format_db(db: f64) -> String {
    if !db.is_finite() || db <= OBS_DB_MIN + 0.05 {
        "-∞ dB".to_string()
    } else if db.abs() < 0.05 {
        "0.0 dB".to_string()
    } else {
        format!("{db:.1} dB")
    }
}

/// Maps linear audio amplitude (`0.0..=1.0+`) onto OBS Studio's `-60 dB .. 0 dB` VU bar fraction `[0.0, 1.0]`.
/// On this scale:
/// - `-20 dB` (green -> amber threshold) = `0.667`
/// - `-9 dB`  (amber -> red threshold)   = `0.850`
/// - `-0.5 dB` (clip threshold)          = `0.992`
pub fn mul_to_vu_frac(mul: f32) -> f32 {
    if mul <= 0.000_001 || !mul.is_finite() {
        return 0.0;
    }
    let db = 20.0 * mul.log10();
    ((db - VU_FLOOR_DB) / (-VU_FLOOR_DB)).clamp(0.0, 1.0)
}

/// Raw instant audio telemetry for one OBS input from `InputVolumeMeters`.
#[derive(Debug, Clone, Copy, Default)]
pub struct RawMeterSample {
    /// Post-fader stereo peak multipliers (or duplicated mono).
    pub post_l: f32,
    pub post_r: f32,
    /// Post-fader RMS/magnitude multipliers.
    pub mag_l: f32,
    pub mag_r: f32,
    /// Pre-fader raw input peaks (still active when muted or fader is down!).
    pub pre_l: f32,
    pub pre_r: f32,
    /// True if source reported 2+ audio channels.
    pub is_stereo: bool,
    /// Timestamp (ms monotonic from plugin start) when this sample arrived.
    pub updated_ms: u64,
}

/// Per-channel ballistic smoother for silky 30 FPS VU rendering.
#[derive(Debug, Clone, Copy, Default)]
pub struct ChannelBallistics {
    /// Current smoothed level `[0.0, 1.0]`
    pub level: f32,
    /// Current floating peak-hold position `[0.0, 1.0]`
    pub peak: f32,
    /// Remaining peak hold timer in seconds
    pub peak_hold_sec: f32,
    /// Current smoothed pre-fader ghost level `[0.0, 1.0]` (used when muted)
    pub ghost: f32,
}

impl ChannelBallistics {
    pub fn step(&mut self, target_level: f32, target_ghost: f32, dt: f32) {
        let dt = dt.clamp(0.001, 0.12);

        // Fast studio attack (~12ms), smooth broadcast exponential falloff (~24 dB/s = 0.40 frac/s)
        if target_level > self.level {
            let attack = 1.0 - (-dt / 0.014).exp();
            self.level += (target_level - self.level) * attack;
            if (target_level - self.level).abs() < 0.003 {
                self.level = target_level;
            }
        } else {
            let decay_rate = 0.46; // smooth ~27 dB/sec falloff
            self.level = (self.level - decay_rate * dt).max(target_level).max(0.0);
        }

        // Floating peak-hold tick with 1.15s hold and smooth release
        if self.level >= self.peak {
            self.peak = self.level;
            self.peak_hold_sec = 1.15;
        } else if self.peak_hold_sec > 0.0 {
            self.peak_hold_sec = (self.peak_hold_sec - dt).max(0.0);
        } else {
            self.peak = (self.peak - 0.58 * dt).max(self.level).max(0.0);
        }

        // Pre-fader ghost level (for "talking while muted" indicator)
        if target_ghost > self.ghost {
            let attack = 1.0 - (-dt / 0.025).exp();
            self.ghost += (target_ghost - self.ghost) * attack;
        } else {
            self.ghost = (self.ghost - 0.55 * dt).max(target_ghost).max(0.0);
        }
    }

    pub fn is_moving(&self) -> bool {
        self.level > 0.002 || self.peak > 0.002 || self.ghost > 0.002
    }
}

/// Complete smooth animation state for a Source Audio slot.
#[derive(Debug, Clone, Copy, Default)]
pub struct AudioAnimState {
    pub left: ChannelBallistics,
    pub right: ChannelBallistics,
    pub is_stereo: bool,
    /// `0.0` = unmuted, `1.0` = muted (smoothly cross-faded over ~180ms!)
    pub mute_blend: f32,
    /// `0.0..=1.0` red clip glow decaying over ~0.6s when audio peaks >= -0.5 dB
    pub clip_glow: f32,
    /// Smoothed volume fader bar position `[0.0, 1.0]` for silky dial rotation feedback
    pub fader_blend: f32,
    pub initialized: bool,
}

impl AudioAnimState {
    pub fn step(
        &mut self,
        sample: Option<RawMeterSample>,
        now_ms: u64,
        muted: bool,
        target_fader: f32,
        dt: f32,
    ) -> bool {
        let dt = dt.clamp(0.001, 0.12);
        let prev = *self;

        if !self.initialized {
            self.mute_blend = if muted { 1.0 } else { 0.0 };
            self.fader_blend = target_fader;
            self.initialized = true;
        }

        // Treat stale meter packets (>250ms old) as silence so meters smoothly fall to floor
        let fresh = sample.filter(|s| now_ms.saturating_sub(s.updated_ms) <= 250);
        let (tl, tr, gl, gr) = if let Some(s) = fresh {
            self.is_stereo = s.is_stereo;
            // Blend peak & magnitude slightly (80% peak, 20% magnitude) for punchy yet smooth readability
            let eff_l = if muted {
                0.0
            } else {
                mul_to_vu_frac(s.post_l * 0.85 + s.mag_l * 0.15)
            };
            let eff_r = if muted {
                0.0
            } else {
                mul_to_vu_frac(s.post_r * 0.85 + s.mag_r * 0.15)
            };
            let ghost_l = if muted { mul_to_vu_frac(s.pre_l) } else { 0.0 };
            let ghost_r = if muted { mul_to_vu_frac(s.pre_r) } else { 0.0 };
            (eff_l, eff_r, ghost_l, ghost_r)
        } else {
            (0.0, 0.0, 0.0, 0.0)
        };

        self.left.step(tl, gl, dt);
        self.right.step(tr, gr, dt);

        // Clip beacon triggers at >= -0.8 dB (~0.986 frac) when unmuted
        if !muted && (tl >= 0.985 || tr >= 0.985) {
            self.clip_glow = 1.0;
        } else {
            self.clip_glow = (self.clip_glow - dt * 1.8).max(0.0);
        }

        // Smooth mute transition (~180ms)
        let mute_target = if muted { 1.0 } else { 0.0 };
        let mute_step = dt / 0.16;
        if (mute_target - self.mute_blend).abs() <= mute_step {
            self.mute_blend = mute_target;
        } else if mute_target > self.mute_blend {
            self.mute_blend += mute_step;
        } else {
            self.mute_blend -= mute_step;
        }

        // Snappy smooth fader interpolation (~60ms)
        let fader_alpha = 1.0 - (-dt / 0.035).exp();
        self.fader_blend += (target_fader - self.fader_blend) * fader_alpha;
        if (target_fader - self.fader_blend).abs() < 0.002 {
            self.fader_blend = target_fader;
        }

        // Return true if visual state meaningfully changed (lets idle channels render at 0 FPS!)
        (self.left.level - prev.left.level).abs() > 0.0025
            || (self.right.level - prev.right.level).abs() > 0.0025
            || (self.left.peak - prev.left.peak).abs() > 0.0025
            || (self.right.peak - prev.right.peak).abs() > 0.0025
            || (self.left.ghost - prev.left.ghost).abs() > 0.004
            || (self.right.ghost - prev.right.ghost).abs() > 0.004
            || (self.mute_blend - prev.mute_blend).abs() > 0.005
            || (self.clip_glow - prev.clip_glow).abs() > 0.01
            || (self.fader_blend - prev.fader_blend).abs() > 0.003
    }

    pub fn is_animating(&self) -> bool {
        self.left.is_moving()
            || self.right.is_moving()
            || self.clip_glow > 0.005
            || (self.mute_blend > 0.005 && self.mute_blend < 0.995)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dbfs_roundtrip_matches_obs_curve() {
        for pct in [0.05, 0.25, 0.5, 0.75, 0.95] {
            let db = percent_to_db(pct);
            let back = db_to_percent(db);
            assert!((pct - back).abs() < 1e-6, "pct={pct} db={db} back={back}");
        }
        assert_eq!(db_to_percent(0.0), 1.0);
        assert_eq!(db_to_percent(-96.0), 0.0);
        assert_eq!(format_db(f64::NEG_INFINITY), "-∞ dB");
        assert_eq!(format_db(-12.34), "-12.3 dB");
    }

    #[test]
    fn vu_meter_thresholds_match_obs() {
        let neg20 = mul_to_vu_frac(db_to_mul(-20.0) as f32);
        let neg9 = mul_to_vu_frac(db_to_mul(-9.0) as f32);
        assert!((neg20 - 0.6667).abs() < 0.01);
        assert!((neg9 - 0.85).abs() < 0.01);
        assert_eq!(mul_to_vu_frac(0.0), 0.0);
        assert_eq!(mul_to_vu_frac(1.0), 1.0);
    }
}
