mod dbfs;
mod draw;
mod icons;
mod obs_client;
mod protocol;
mod render_actions;
mod render_audio;
mod theme;

use dbfs::{db_to_percent, percent_to_db, AudioAnimState};
use draw::{format_duration_hms, parse_hex_rgba, write_png_atomic};
use theme::{AvailableThemePack, ObsIconTheme, ThemeStyle};
use obs_client::{
    load_config, save_config, save_screenshot_path, ObsClient, ObsConfig, ObsNotification,
    ObsState, RenameKind,
};
use protocol::{
    BridgeActionMeta, BridgeActionStateMeta, BridgeCommand, BridgeConfigRow, BridgeEvent,
    HostEmitter,
};
use render_actions::{
    generate_store_assets, render_chapter_marker_key, render_collection_profile_key,
    render_filter_dial, render_filter_key, render_media_dial, render_media_key,
    render_record_key, render_record_pause_key, render_replay_key, render_scene_dial,
    render_scene_key, render_screenshot_key, render_source_visibility_key, render_stats_dial,
    render_stats_key, render_stream_key, render_studio_transition_dial,
    render_studio_transition_key, render_virtualcam_key,
};
use render_audio::{render_audio_dial, render_audio_key, AudioRenderParams, VuStyle};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tiny_skia::Pixmap;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::sync::{mpsc, Mutex};

const PLUGIN_ID: &str = "com_oparada_BallistaOBS";
const PLUGIN_NAME: &str = "OBS Studio";
const HOLD_THRESHOLD_SECS: f32 = 0.55;

fn action_stem(action_id: &str) -> &str {
    action_id.rsplit("::").next().unwrap_or(action_id)
}

fn is_dial_slot(slot: &str) -> bool {
    slot.contains("::dial_") || slot.contains("::touch_") || slot.starts_with("dial_")
}

#[derive(Clone)]
struct SlotInstance {
    action_id: String,
    settings: HashMap<String, Value>,
    audio_anim: AudioAnimState,
    /// Active key press timestamp (used for long-press safety & secondary hold actions)
    key_down_at: Option<Instant>,
    hold_triggered: bool,
    /// Brief effect timers (0.0..=1.0 decaying to 0.0)
    effect_flash: f32,
    /// Scene dial index or Stats metric index
    dial_cursor: usize,
    /// Chapter marker sequential counter (resets when recording stops)
    chapter_count: u32,
    /// Track whether resting SetMedia has been pushed at least once
    resting_sent: bool,
    /// Last static hash to skip redundant frames when idle
    last_static_sig: String,
    /// Last emitted 2-state index (0 or 1) for stateful LCD keys
    last_emitted_state: Option<usize>,
    /// Last emitted (theme_slot_key, frame_index) for zero-waste animated icon themes
    last_theme_frame: Option<(String, usize)>,
}

impl SlotInstance {
    fn new(action_id: String, settings: HashMap<String, Value>) -> Self {
        let initial_cursor = match action_stem(&action_id) {
            "StatsMonitorAction" => match settings
                .get("metric")
                .and_then(|v| v.as_str())
                .unwrap_or("fps")
            {
                "bitrate" => 1,
                "dropped" => 2,
                "cpu" => 3,
                _ => 0,
            },
            _ => 0,
        };
        Self {
            action_id,
            settings,
            audio_anim: AudioAnimState::default(),
            key_down_at: None,
            hold_triggered: false,
            effect_flash: 0.0,
            dial_cursor: initial_cursor,
            chapter_count: 0,
            resting_sent: false,
            last_static_sig: String::new(),
            last_emitted_state: None,
            last_theme_frame: None,
        }
    }

    fn get_str(&self, key: &str, default: &str) -> String {
        self.settings
            .get(key)
            .and_then(|v| v.as_str())
            .unwrap_or(default)
            .to_string()
    }

    fn get_bool(&self, key: &str, default: bool) -> bool {
        self.settings
            .get(key)
            .and_then(|v| v.as_bool().or_else(|| v.as_str().map(|s| s == "true")))
            .unwrap_or(default)
    }

    fn get_f64(&self, key: &str, default: f64) -> f64 {
        self.settings
            .get(key)
            .and_then(|v| v.as_f64().or_else(|| v.as_str().and_then(|s| s.parse().ok())))
            .unwrap_or(default)
    }

    fn stats_style(&self) -> usize {
        if let Some(n) = self.settings.get("style").and_then(|v| v.as_u64()) {
            (n as usize) % 3
        } else {
            match self.get_str("style", "graph").as_str() {
                "percentage" | "0" => 0,
                "radial" | "2" => 2,
                _ => 1,
            }
        }
    }

    fn hold_progress(&self) -> f32 {
        match self.key_down_at {
            Some(t) if !self.hold_triggered => {
                (t.elapsed().as_secs_f32() / HOLD_THRESHOLD_SECS).clamp(0.0, 1.0)
            }
            _ => 0.0,
        }
    }
}

struct PluginState {
    plugin_dir: Option<PathBuf>,
    data_dir: PathBuf,
    cache_dir: PathBuf,
    config: ObsConfig,
    obs: ObsClient,
    slots: HashMap<String, SlotInstance>,
    pulse_phase: f32,
    was_recording: bool,
    ballista_accent_hex: String,
    ballista_accent: [u8; 4],
    /// Currently applied OBS-exclusive Icon Theme (None = Default Ballista OBS Vector Theme)
    active_theme: Option<ObsIconTheme>,
    active_theme_id: Option<String>,
    available_themes: Vec<AvailableThemePack>,
    theme_started: Instant,
}

impl PluginState {
    fn build_action_metas(plugin_dir: Option<&Path>) -> Vec<BridgeActionMeta> {
        let stream_svg = plugin_dir
            .map(|d| d.join("assets").join("obs-stream-symbolic.svg"))
            .filter(|p| p.is_file())
            .or_else(|| {
                std::env::current_exe()
                    .ok()
                    .and_then(|e| e.parent()?.parent()?.parent().map(|r| r.join("assets/obs-stream-symbolic.svg")))
                    .filter(|p| p.is_file())
            })
            .map(|p| p.to_string_lossy().to_string());

        // Strictly monochrome symbolic icons in Ballista's Actions sidebar
        // (adapts automatically to Midnight Dark, System Dark, and System Light themes).
        // Stateful key actions declare 2 states so Ballista's Appearance tab exposes State 1 / State 2 custom icons.
        let specs: &[(&str, &str, &str, bool, bool, &[&str])] = &[
            ("SourceAudioAction", "Source Audio", "audio-volume-high-symbolic", true, true, &["Unmuted", "Muted"]),
            ("SceneAction", "Scene", "video-display-symbolic", true, true, &["Inactive", "Active"]),
            ("SourceVisibilityAction", "Source Visibility", "view-reveal-symbolic", true, false, &["Hidden", "Visible"]),
            ("StreamAction", "Stream", "network-transmit-receive-symbolic", true, false, &["Offline", "Live"]),
            ("RecordAction", "Record", "media-record-symbolic", true, false, &["Standby", "Recording"]),
            ("RecordPauseAction", "Record Pause", "media-playback-pause-symbolic", true, false, &["Active", "Paused"]),
            ("ChapterMarkerAction", "Chapter Marker", "bookmark-new-symbolic", true, false, &[]),
            ("ReplayBufferAction", "Replay Buffer", "media-playlist-repeat-symbolic", true, false, &["Off", "Active"]),
            ("VirtualCamAction", "Virtual Camera", "camera-web-symbolic", true, false, &["Off", "Active"]),
            ("StudioTransitionAction", "Studio & Transition", "view-dual-symbolic", true, true, &["Off", "Active"]),
            ("MediaControlAction", "Media Source", "media-playback-start-symbolic", true, true, &["Stopped", "Playing"]),
            ("SourceFilterAction", "Source Filter", "emblem-system-symbolic", true, true, &["Disabled", "Enabled"]),
            ("ScreenshotAction", "Screenshot", "camera-photo-symbolic", true, false, &[]),
            ("CollectionProfileAction", "Collection & Profile", "folder-saved-search-symbolic", true, false, &["Inactive", "Active"]),
            ("StatsMonitorAction", "OBS Live Stats", "utilities-system-monitor-symbolic", true, true, &[]),
        ];

        specs
            .iter()
            .map(|(stem, name, sym, key, dial, state_labels)| {
                let icon_path = if *stem == "StreamAction" {
                    stream_svg.clone().unwrap_or_default()
                } else {
                    String::new()
                };
                BridgeActionMeta {
                    action_id: format!("{PLUGIN_ID}::{stem}"),
                    action_name: (*name).to_string(),
                    icon_path,
                    icon_name: (*sym).to_string(),
                    supports_key: *key,
                    supports_dial: *dial,
                    supports_touchscreen: *dial,
                    states: state_labels
                        .iter()
                        .map(|lbl| BridgeActionStateMeta {
                            label: (*lbl).to_string(),
                            default_icon: String::new(),
                        })
                        .collect(),
                }
            })
            .collect()
    }

    fn sync_obs_subscriptions(&self) {
        // High-frequency InputVolumeMeters events are only needed for Stream Deck + Dial VU strips
        let has_audio_dial = self
            .slots
            .iter()
            .any(|(slot, s)| is_dial_slot(slot) && action_stem(&s.action_id) == "SourceAudioAction");
        self.obs.set_meters_wanted(has_audio_dial);

        let mut media_inputs = HashSet::new();
        for inst in self.slots.values() {
            if action_stem(&inst.action_id) == "MediaControlAction" {
                let src = inst.get_str("source", "");
                if !src.is_empty() {
                    media_inputs.insert(src);
                }
            }
        }
        self.obs.set_watched_media_inputs(media_inputs);
    }

    fn build_plugin_settings_rows(&self) -> Vec<BridgeConfigRow> {
        let obs_st = self.obs.state.read().unwrap().clone();
        let mut rows = Vec::new();

        // 0: Host
        let mut host_row = BridgeConfigRow::new(0, "EntryRow", "OBS WebSocket Host");
        host_row.subtitle = "Use 127.0.0.1 for local OBS or a LAN IP for dual-PC streaming".into();
        host_row.text = self.config.host.clone();
        rows.push(host_row);

        // 1: Port
        let mut port_row = BridgeConfigRow::new(1, "SpinRow", "WebSocket Port");
        port_row.subtitle = "Default OBS Studio 28+ WebSocket port is 4455".into();
        port_row.min = 1.0;
        port_row.max = 65535.0;
        port_row.step = 1.0;
        port_row.digits = 0;
        port_row.value = self.config.port as f64;
        rows.push(port_row);

        // 2: Password
        let mut pw_row = BridgeConfigRow::new(2, "PasswordRow", "WebSocket Password");
        pw_row.subtitle = "From OBS Tools → WebSocket Server Settings (blank if auth disabled)".into();
        pw_row.text = self.config.password.clone();
        rows.push(pw_row);

        // 3: Animation FPS
        let mut fps_row = BridgeConfigRow::new(3, "ComboRow", "Live VU Animation Rate");
        fps_row.subtitle = "Smooth 30 FPS showcases Ballista's zero-disk live frame engine".into();
        fps_row.options = vec![
            "30 FPS (Ultra Smooth)".into(),
            "24 FPS (Balanced)".into(),
            "15 FPS (Eco)".into(),
        ];
        fps_row.selected = match self.config.vu_fps {
            0..=18 => 2,
            19..=26 => 1,
            _ => 0,
        };
        rows.push(fps_row);

        // 4: Screenshot directory
        let mut dir_row = BridgeConfigRow::new(4, "EntryRow", "Screenshot Folder");
        dir_row.subtitle = "Where OBS Screenshot keys save PNG captures".into();
        dir_row.text = self.config.screenshot_dir.clone();
        rows.push(dir_row);

        // 5: OBS Icon Theme selector (synced two-way with Ballista's Icon Picker & Store)
        let mut theme_row = BridgeConfigRow::new(5, "ComboRow", "Icon Theme");
        theme_row.subtitle = if self.available_themes.is_empty() {
            "Install OBS Icon Themes in Ballista Store → Icons & Wallpapers".into()
        } else {
            "Applies across all OBS LCD keys (unless overridden per key)".into()
        };
        let mut theme_opts = vec!["Default (Ballista OBS Vector)".to_string()];
        let mut theme_sel = 0usize;
        for (i, pack) in self.available_themes.iter().enumerate() {
            let suffix = if pack.animated { " · Animated" } else { "" };
            theme_opts.push(format!("{}{suffix}", pack.name));
            if self.active_theme_id.as_deref() == Some(pack.id.as_str()) {
                theme_sel = i + 1;
            }
        }
        theme_row.options = theme_opts;
        theme_row.selected = theme_sel;
        rows.push(theme_row);

        // 6: Reconnect button
        let mut btn = BridgeConfigRow::new(6, "ButtonRow", "Apply & Reconnect");
        btn.subtitle = "Save connection settings and reconnect to OBS WebSocket immediately".into();
        btn.button_label = "Reconnect".into();
        btn.suggested = true;
        rows.push(btn);

        // 7: Connection status
        let mut status = BridgeConfigRow::new(7, "ActionRow", "Connection Status");
        status.subtitle = if obs_st.connected {
            format!(
                "Connected · OBS {} (ws {}) · {} scenes · {} audio sources",
                obs_st.obs_version,
                obs_st.ws_version,
                obs_st.scenes.len(),
                obs_st.audio_input_names().len()
            )
        } else if !obs_st.last_error.is_empty() {
            format!("Offline · {}", obs_st.last_error)
        } else {
            "Connecting to OBS WebSocket… (Enable Tools → WebSocket Server Settings in OBS)".into()
        };
        rows.push(status);

        rows
    }

    fn build_action_config_rows(&self, slot: &str, inst: &SlotInstance) -> Vec<BridgeConfigRow> {
        let obs_st = self.obs.state.read().unwrap().clone();
        let stem = action_stem(&inst.action_id);
        let is_dial = is_dial_slot(slot);
        let mut rows = Vec::new();

        match stem {
            "SourceAudioAction" => {
                // 0: Audio Source
                let saved = inst.get_str("source", "");
                let mut opts = vec!["— Select Audio Source —".to_string()];
                let mut sources = obs_st.audio_input_names();
                if !saved.is_empty() && !sources.contains(&saved) {
                    sources.insert(0, saved.clone());
                }
                opts.extend(sources);
                let sel = if saved.is_empty() {
                    0
                } else {
                    opts.iter().position(|x| x == &saved).unwrap_or(0)
                };
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Audio Source");
                r0.subtitle = "OBS audio input or mixer channel to meter and control".into();
                r0.options = opts;
                r0.selected = sel;
                rows.push(r0);

                // 1: VU Meter Style (Dials only — Smooth Stereo Bars default, Segmented LED Console option)
                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "VU Meter Style");
                r1.subtitle = "Choose the live animated VU meter style for this dial strip".into();
                r1.options = vec![
                    "Smooth Stereo Bars".into(),
                    "Segmented LED Console".into(),
                ];
                r1.selected = match VuStyle::from_str(&inst.get_str("vu_style", "bars")) {
                    VuStyle::SmoothBars => 0,
                    VuStyle::LedConsole => 1,
                };
                r1.visible = is_dial;
                rows.push(r1);

                // 2: Key Mode
                let mut r2 = BridgeConfigRow::new(2, "ComboRow", "Key Press Mode");
                r2.subtitle = "Tap / hold behavior when placed on an LCD key".into();
                r2.options = vec![
                    "Toggle Mute".into(),
                    "Push-to-Mute (Hold)".into(),
                    "Push-to-Talk (Hold)".into(),
                    "Set Volume (dB)".into(),
                    "Adjust Volume (+dB)".into(),
                    "Adjust Volume (-dB)".into(),
                    "Cycle Audio Monitor".into(),
                ];
                r2.selected = match inst.get_str("mode", "toggle").as_str() {
                    "ptm" => 1,
                    "ptt" => 2,
                    "set" => 3,
                    "adjust_up" => 4,
                    "adjust_down" => 5,
                    "monitor" => 6,
                    _ => 0,
                };
                r2.visible = !is_dial;
                rows.push(r2);

                // 3: Step / Target dB
                let mode = inst.get_str("mode", "toggle");
                let mut r3 = BridgeConfigRow::new(
                    3,
                    "SpinRow",
                    if !is_dial && mode == "set" {
                        "Target Volume (dB)"
                    } else {
                        "Volume Step (dB)"
                    },
                );
                if !is_dial && mode == "set" {
                    r3.subtitle = "Exact volume in dBFS to apply on key press (-96 to 0 dB)".into();
                    r3.min = -96.0;
                    r3.max = 0.0;
                    r3.step = 1.0;
                    r3.digits = 1;
                    r3.value = inst.get_f64("target_db", -10.0);
                } else {
                    r3.subtitle = "dB increment per dial detent or key step".into();
                    r3.min = 0.5;
                    r3.max = 12.0;
                    r3.step = 0.5;
                    r3.digits = 1;
                    r3.value = inst.get_f64("step_db", 2.0);
                }
                r3.visible = is_dial || matches!(mode.as_str(), "set" | "adjust_up" | "adjust_down");
                rows.push(r3);

                // 4: Long-Press Secondary Action
                let mut r4 = BridgeConfigRow::new(4, "ComboRow", "Long-Press Action");
                r4.subtitle = "Optional secondary action when holding the key/dial for 0.55s".into();
                r4.options = vec![
                    "None".into(),
                    "Cycle Audio Monitor (Off / Mon / Both)".into(),
                    "Reset Volume to 0.0 dB".into(),
                    "Toggle Mute".into(),
                ];
                r4.selected = match inst.get_str("long_press_action", "monitor").as_str() {
                    "none" => 0,
                    "reset_0db" => 2,
                    "toggle_mute" => 3,
                    _ => 1,
                };
                rows.push(r4);

                // 5: Muted Mic Ghost Activity Warning (Dials only)
                let mut r5 = BridgeConfigRow::new(5, "SwitchRow", "Muted Mic Activity Alert");
                r5.subtitle = "Pulse amber ghost VU bars when audio is detected while muted".into();
                r5.active = inst.get_bool("show_muted_ghost", true);
                r5.visible = is_dial;
                rows.push(r5);
            }

            "SceneAction" => {
                let saved = inst.get_str("scene", "");
                let mut opts = vec!["— Select Scene —".to_string()];
                let mut list = obs_st.scenes.clone();
                if !saved.is_empty() && !list.contains(&saved) {
                    list.insert(0, saved.clone());
                }
                opts.extend(list);
                let sel = if saved.is_empty() { 0 } else { opts.iter().position(|x| x == &saved).unwrap_or(0) };

                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Scene");
                r0.subtitle = if is_dial { "Rotate dial to scrub all scenes; press to switch" } else { "OBS scene to activate on press" }.into();
                r0.options = opts;
                r0.selected = sel;
                r0.visible = !is_dial;
                rows.push(r0);

                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Studio Mode Target");
                r1.subtitle = "Applies when OBS Studio Mode is enabled".into();
                r1.options = vec!["Program (Live)".into(), "Preview".into()];
                r1.selected = if inst.get_str("target", "program") == "preview" { 1 } else { 0 };
                rows.push(r1);

                let use_custom = inst.get_bool("use_custom_color", false);
                let mut r2 = BridgeConfigRow::new(2, "SwitchRow", "Custom Active Color");
                r2.subtitle = "Off automatically matches your live Ballista / desktop accent color".into();
                r2.active = use_custom;
                rows.push(r2);

                let mut r3 = BridgeConfigRow::new(3, "ColorRow", "Active Color");
                r3.color = inst.get_str("active_color", &self.ballista_accent_hex);
                r3.visible = use_custom;
                rows.push(r3);
            }

            "SourceVisibilityAction" => {
                let saved_scene = inst.get_str("scene", "");
                let mut sc_opts = vec!["— Select Scene —".to_string()];
                let mut scenes = obs_st.scenes.clone();
                if !saved_scene.is_empty() && !scenes.contains(&saved_scene) {
                    scenes.insert(0, saved_scene.clone());
                }
                sc_opts.extend(scenes);
                let sc_sel = if saved_scene.is_empty() { 0 } else { sc_opts.iter().position(|x| x == &saved_scene).unwrap_or(0) };

                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Scene");
                r0.options = sc_opts;
                r0.selected = sc_sel;
                rows.push(r0);

                let saved_item = inst.get_str("item", "");
                let mut it_opts = vec!["— Select Source —".to_string()];
                let mut items: Vec<String> = obs_st
                    .scene_items
                    .get(&saved_scene)
                    .map(|list| list.iter().map(|i| i.display_name.clone()).collect())
                    .unwrap_or_default();
                if !saved_item.is_empty() && !items.contains(&saved_item) {
                    items.insert(0, saved_item.clone());
                }
                it_opts.extend(items);
                let it_sel = if saved_item.is_empty() { 0 } else { it_opts.iter().position(|x| x == &saved_item).unwrap_or(0) };

                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Source / Group Item");
                r1.subtitle = "Supports top-level sources and nested OBS group items".into();
                r1.options = it_opts;
                r1.selected = it_sel;
                rows.push(r1);

                let mut r2 = BridgeConfigRow::new(2, "ComboRow", "Visibility Action");
                r2.options = vec!["Toggle".into(), "Show".into(), "Hide".into()];
                r2.selected = match inst.get_str("mode", "toggle").as_str() {
                    "show" => 1,
                    "hide" => 2,
                    _ => 0,
                };
                rows.push(r2);
            }

            "StreamAction" | "RecordAction" | "VirtualCamAction" => {
                let mut r0 = BridgeConfigRow::new(0, "SwitchRow", "Require Long Press (Safety Lock)");
                r0.subtitle = "Hold for 0.55s with animated ring to prevent accidental bumps".into();
                r0.active = inst.get_bool("long_press", false);
                rows.push(r0);
            }

            "RecordPauseAction" => {
                let mut r0 = BridgeConfigRow::new(0, "ActionRow", "Record Pause / Resume");
                r0.subtitle = "Pauses or resumes an active OBS recording".into();
                rows.push(r0);
            }

            "ChapterMarkerAction" => {
                let mut r0 = BridgeConfigRow::new(0, "EntryRow", "Chapter Marker Name");
                r0.subtitle = "Requires OBS 30.2+ with Hybrid MP4 recording format".into();
                r0.text = inst.get_str("chapter_name", "Chapter");
                rows.push(r0);

                let mut r1 = BridgeConfigRow::new(1, "SwitchRow", "Auto-Number Markers");
                r1.subtitle = "Appends sequential numbering (e.g. Chapter 1, Chapter 2)".into();
                r1.active = inst.get_bool("auto_number", true);
                rows.push(r1);
            }

            "ReplayBufferAction" => {
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Replay Buffer Mode");
                r0.subtitle = "Smart mode starts buffer if off, saves on tap, stops on hold".into();
                r0.options = vec![
                    "Smart (Tap = Save, Hold = Stop)".into(),
                    "Save Replay Only".into(),
                    "Toggle Replay Buffer".into(),
                ];
                r0.selected = match inst.get_str("mode", "smart").as_str() {
                    "save" => 1,
                    "toggle" => 2,
                    _ => 0,
                };
                rows.push(r0);
            }

            "StudioTransitionAction" => {
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Mode");
                r0.options = vec![
                    "Trigger Transition (Preview → Program)".into(),
                    "Toggle Studio Mode".into(),
                    "Select Scene Transition".into(),
                ];
                r0.selected = match inst.get_str("mode", "trigger").as_str() {
                    "studio_toggle" => 1,
                    "set_transition" => 2,
                    _ => 0,
                };
                r0.visible = !is_dial;
                rows.push(r0);

                let saved_tr = inst.get_str("transition", "");
                let mut tr_opts = vec!["— Current Transition —".to_string()];
                let mut trs = obs_st.transitions.clone();
                if !saved_tr.is_empty() && !trs.contains(&saved_tr) {
                    trs.insert(0, saved_tr.clone());
                }
                tr_opts.extend(trs);
                let tr_sel = if saved_tr.is_empty() { 0 } else { tr_opts.iter().position(|x| x == &saved_tr).unwrap_or(0) };
                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Transition");
                r1.options = tr_opts;
                r1.selected = tr_sel;
                r1.visible = !is_dial && inst.get_str("mode", "trigger") == "set_transition";
                rows.push(r1);

                let mut r2 = BridgeConfigRow::new(2, "SpinRow", "Transition Duration (ms)");
                r2.subtitle = if is_dial { "Step size per dial turn (ms)" } else { "Duration applied when selecting transition" }.into();
                r2.min = 0.0;
                r2.max = 5000.0;
                r2.step = 50.0;
                r2.digits = 0;
                r2.value = inst.get_f64("duration_ms", if is_dial { 50.0 } else { 300.0 });
                rows.push(r2);
            }

            "MediaControlAction" => {
                let saved = inst.get_str("source", "");
                let mut opts = vec!["— Select Media Source —".to_string()];
                let mut list = obs_st.media_input_names();
                if !saved.is_empty() && !list.contains(&saved) {
                    list.insert(0, saved.clone());
                }
                opts.extend(list);
                let sel = if saved.is_empty() { 0 } else { opts.iter().position(|x| x == &saved).unwrap_or(0) };

                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Media Source");
                r0.options = opts;
                r0.selected = sel;
                rows.push(r0);

                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Key Action");
                r1.options = vec![
                    "Play / Pause".into(),
                    "Play / Stop".into(),
                    "Play / Restart".into(),
                    "Stop".into(),
                ];
                r1.selected = match inst.get_str("action", "play_pause").as_str() {
                    "play_stop" => 1,
                    "play_restart" => 2,
                    "stop" => 3,
                    _ => 0,
                };
                r1.visible = !is_dial;
                rows.push(r1);

                let mut r2 = BridgeConfigRow::new(2, "ComboRow", "Time Display");
                r2.options = vec![
                    "Count Up (MM:SS)".into(),
                    "Count Down (-MM:SS)".into(),
                    "Status Only".into(),
                ];
                r2.selected = match inst.get_str("time_display", "down").as_str() {
                    "up" => 0,
                    "none" => 2,
                    _ => 1,
                };
                r2.visible = !is_dial;
                rows.push(r2);
            }

            "SourceFilterAction" => {
                let saved_src = inst.get_str("source", "");
                let mut src_opts = vec!["— Select Source or Scene —".to_string()];
                let mut srcs = obs_st.all_filter_targets();
                if !saved_src.is_empty() && !srcs.contains(&saved_src) {
                    srcs.insert(0, saved_src.clone());
                }
                src_opts.extend(srcs);
                let src_sel = if saved_src.is_empty() { 0 } else { src_opts.iter().position(|x| x == &saved_src).unwrap_or(0) };
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Source / Scene");
                r0.options = src_opts;
                r0.selected = src_sel;
                rows.push(r0);

                let saved_flt = inst.get_str("filter", "");
                let mut flt_opts = vec!["— Select Filter —".to_string()];
                let mut flts: Vec<String> = obs_st
                    .filters
                    .get(&saved_src)
                    .map(|l| l.iter().map(|f| f.name.clone()).collect())
                    .unwrap_or_default();
                if !saved_flt.is_empty() && !flts.contains(&saved_flt) {
                    flts.insert(0, saved_flt.clone());
                }
                flt_opts.extend(flts);
                let flt_sel = if saved_flt.is_empty() { 0 } else { flt_opts.iter().position(|x| x == &saved_flt).unwrap_or(0) };
                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Filter");
                r1.options = flt_opts;
                r1.selected = flt_sel;
                rows.push(r1);

                let saved_param = inst.get_str("param", "");
                let mut param_opts = vec!["— None (Toggle Only) —".to_string()];
                let mut params: Vec<String> = obs_st
                    .filters
                    .get(&saved_src)
                    .and_then(|l| l.iter().find(|f| f.name == saved_flt))
                    .map(|f| f.numeric_params.keys().cloned().collect())
                    .unwrap_or_default();
                if !saved_param.is_empty() && !params.contains(&saved_param) {
                    params.insert(0, saved_param.clone());
                }
                param_opts.extend(params);
                let p_sel = if saved_param.is_empty() { 0 } else { param_opts.iter().position(|x| x == &saved_param).unwrap_or(0) };
                let mut r2 = BridgeConfigRow::new(2, "ComboRow", "Dial Parameter");
                r2.subtitle = "Numeric filter property adjusted when turning the dial".into();
                r2.options = param_opts;
                r2.selected = p_sel;
                r2.visible = is_dial;
                rows.push(r2);

                let mut r3 = BridgeConfigRow::new(3, "SpinRow", "Dial Step Size");
                r3.min = 0.01;
                r3.max = 50.0;
                r3.step = 0.1;
                r3.digits = 2;
                r3.value = inst.get_f64("param_step", 0.5);
                r3.visible = is_dial;
                rows.push(r3);
            }

            "ScreenshotAction" => {
                let saved = inst.get_str("target", "");
                let mut opts = vec!["Active Program Scene".to_string()];
                let mut all = obs_st.all_filter_targets();
                if !saved.is_empty() && !all.contains(&saved) {
                    all.insert(0, saved.clone());
                }
                opts.extend(all);
                let sel = if saved.is_empty() { 0 } else { opts.iter().position(|x| x == &saved).unwrap_or(0) };
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Capture Target");
                r0.subtitle = "Saves a full-resolution PNG to your Screenshot Folder".into();
                r0.options = opts;
                r0.selected = sel;
                rows.push(r0);
            }

            "CollectionProfileAction" => {
                let kind = inst.get_str("kind", "collection");
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Switch Type");
                r0.options = vec!["Scene Collection".into(), "OBS Profile".into()];
                r0.selected = if kind == "profile" { 1 } else { 0 };
                rows.push(r0);

                let saved = inst.get_str("target", "");
                let mut opts = vec![if kind == "profile" {
                    "— Select Profile —".to_string()
                } else {
                    "— Select Scene Collection —".to_string()
                }];
                let mut list = if kind == "profile" {
                    obs_st.profiles.clone()
                } else {
                    obs_st.scene_collections.clone()
                };
                if !saved.is_empty() && !list.contains(&saved) {
                    list.insert(0, saved.clone());
                }
                opts.extend(list);
                let sel = if saved.is_empty() { 0 } else { opts.iter().position(|x| x == &saved).unwrap_or(0) };
                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Target");
                r1.options = opts;
                r1.selected = sel;
                rows.push(r1);
            }

            "StatsMonitorAction" => {
                let mut r0 = BridgeConfigRow::new(0, "ComboRow", "Displayed Metric");
                r0.subtitle = "Rotate dial to switch metrics on hardware".into();
                r0.options = vec![
                    "OBS FPS".into(),
                    "Stream Bitrate".into(),
                    "Dropped Frames %".into(),
                    "OBS CPU Usage".into(),
                ];
                r0.selected = inst.dial_cursor % 4;
                rows.push(r0);

                let mut r1 = BridgeConfigRow::new(1, "ComboRow", "Display Style");
                r1.subtitle = "Matches Ballista System Metrics — press key/dial to cycle styles".into();
                r1.options = vec![
                    "Percentage".into(),
                    "Live Graph".into(),
                    "Radial Gauge".into(),
                ];
                r1.selected = inst.stats_style();
                rows.push(r1);

                let auto_heat = inst.get_bool("auto_heat", true);
                let mut r2 = BridgeConfigRow::new(2, "SwitchRow", "Auto Heat Colors");
                r2.subtitle = "Green/amber/red health colors (off uses your Accent Color)".into();
                r2.active = auto_heat;
                rows.push(r2);

                let mut r3 = BridgeConfigRow::new(3, "ColorRow", "Accent Color");
                r3.color = inst.get_str("accent_color", &self.ballista_accent_hex);
                r3.visible = !auto_heat;
                rows.push(r3);
            }

            _ => {}
        }

        rows
    }

    /// Resolves `(theme_slot_key, bottom_label, label_color, hold_progress, hold_color)` for
    fn slot_theme_color(inst: &SlotInstance) -> Option<String> {
        let s = inst.get_str("_ballista_theme_color", "");
        let t = s.trim();
        if t.is_empty() { None } else { Some(t.to_string()) }
    }

    fn slot_theme_style(&self, inst: &SlotInstance) -> Option<ThemeStyle> {
        let theme = self.active_theme.as_ref()?;
        let tc = Self::slot_theme_color(inst);
        Some(theme.effective_style(tc.as_deref()))
    }

    /// Resolves `(theme_slot_key, bottom_label, label_color, hold_progress, hold_color)` for
    /// an LCD key when an OBS-exclusive Icon Theme is active. `StatsMonitorAction` is excluded
    /// so Live Stats always keeps its 3 data-driven styles (`Percentage`, `Live Graph`, `Radial Gauge`)
    /// framed inside the active theme's visual style.
    fn resolve_theme_slot_for_key(
        &self,
        inst: &SlotInstance,
        obs_st: &ObsState,
        preview_state: Option<usize>,
    ) -> Option<(&'static str, String, [u8; 4], f32, [u8; 4])> {
        let stem = action_stem(&inst.action_id);
        let hold = if preview_state.is_some() { 0.0 } else { inst.hold_progress() };
        let live_connected = preview_state.is_some() || obs_st.connected;
        match stem {
            "SourceAudioAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                let muted = preview_state
                    .map(|s| s == 1)
                    .unwrap_or_else(|| live_connected && inp.map(|i| i.muted).unwrap_or(false));
                let kind_low = inp.map(|i| i.kind.to_lowercase()).unwrap_or_default();
                let name_low = src.to_lowercase();
                let is_mic = kind_low.contains("input_capture")
                    || kind_low.contains("alsa_input")
                    || kind_low.contains("pulse_input")
                    || kind_low.contains("wasapi_input")
                    || kind_low.contains("coreaudio_input")
                    || name_low.contains("mic")
                    || name_low.contains("xlr")
                    || name_low.contains("voice");
                let key = match (is_mic, muted) {
                    (true, true) => "mic.muted",
                    (true, false) => "mic.unmuted",
                    (false, true) => "audio.muted",
                    (false, false) => "audio.unmuted",
                };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if src.is_empty() {
                    if muted { "MUTED".into() } else { "AUDIO".into() }
                } else {
                    src
                };
                let col = if muted { [255, 120, 140, 255] } else { [242, 245, 255, 255] };
                Some((key, lbl, col, hold, [255, 70, 95, 255]))
            }
            "SceneAction" => {
                let sc = inst.get_str("scene", "");
                let (is_prog, is_prev) = if let Some(s) = preview_state {
                    (s == 1, false)
                } else if !obs_st.connected {
                    (false, false)
                } else {
                    (
                        !sc.is_empty() && obs_st.program_scene == sc,
                        obs_st.studio_mode && !sc.is_empty() && obs_st.preview_scene == sc,
                    )
                };
                let key = if is_prog {
                    "scene.program"
                } else if is_prev {
                    "scene.preview"
                } else {
                    "scene.idle"
                };
                let lbl = if sc.is_empty() { "SCENE".into() } else { sc };
                let col = if is_prog {
                    [255, 255, 255, 255]
                } else if is_prev {
                    [255, 214, 102, 255]
                } else {
                    [220, 226, 242, 255]
                };
                Some((key, lbl, col, hold, self.ballista_accent))
            }
            "SourceVisibilityAction" => {
                let sc = inst.get_str("scene", "");
                let item_lbl = inst.get_str("item", "");
                let vis = preview_state.map(|s| s == 1).unwrap_or_else(|| {
                    live_connected
                        && obs_st
                            .scene_items
                            .get(&sc)
                            .and_then(|l| l.iter().find(|i| i.display_name == item_lbl))
                            .map(|i| i.enabled)
                            .unwrap_or(false)
                });
                let key = if vis { "source.visible" } else { "source.hidden" };
                let lbl = if item_lbl.is_empty() { "SOURCE".into() } else { item_lbl };
                let col = if vis { [255, 255, 255, 255] } else { [185, 195, 215, 255] };
                Some((key, lbl, col, hold, [66, 214, 164, 255]))
            }
            "StreamAction" => {
                let live = preview_state
                    .map(|s| s == 1)
                    .unwrap_or(live_connected && (obs_st.stream.active || obs_st.stream.reconnecting));
                let key = if live { "stream.live" } else { "stream.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if preview_state.is_none() && obs_st.stream.reconnecting {
                    "RECONN…".into()
                } else if live && preview_state.is_none() && obs_st.stream.duration_ms > 0 {
                    format_duration_hms(obs_st.stream.duration_ms)
                } else if live {
                    "LIVE".into()
                } else {
                    "STREAM".into()
                };
                let col = if live { [255, 240, 245, 255] } else { [215, 222, 238, 255] };
                Some((key, lbl, col, hold, [255, 56, 100, 255]))
            }
            "RecordAction" => {
                let active = preview_state.map(|s| s == 1).unwrap_or(live_connected && obs_st.record.active);
                let key = if active { "record.active" } else { "record.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if active && preview_state.is_none() && obs_st.record.paused {
                    "PAUSED".into()
                } else if active && preview_state.is_none() && obs_st.record.duration_ms > 0 {
                    format_duration_hms(obs_st.record.duration_ms)
                } else if active {
                    "REC".into()
                } else {
                    "RECORD".into()
                };
                let col = if active { [255, 238, 238, 255] } else { [215, 222, 238, 255] };
                Some((key, lbl, col, hold, [255, 59, 48, 255]))
            }
            "RecordPauseAction" => {
                let paused = preview_state.map(|s| s == 1).unwrap_or(live_connected && obs_st.record.paused);
                let key = if paused { "pause.active" } else { "pause.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if paused {
                    "PAUSED".into()
                } else {
                    "PAUSE".into()
                };
                let col = if paused { [255, 220, 120, 255] } else { [215, 222, 238, 255] };
                Some((key, lbl, col, hold, [255, 196, 61, 255]))
            }
            "ChapterMarkerAction" => {
                let flash = live_connected && preview_state.is_none() && inst.effect_flash > 0.05;
                let key = if flash { "chapter.active" } else { "chapter.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if flash {
                    "MARKED!".into()
                } else if inst.chapter_count > 0 {
                    format!("CH #{}", inst.chapter_count)
                } else {
                    inst.get_str("chapter_name", "Chapter")
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [145, 70, 255, 255]))
            }
            "ReplayBufferAction" => {
                let active = preview_state.map(|s| s == 1).unwrap_or(live_connected && obs_st.replay_active);
                let key = if active { "replay.active" } else { "replay.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if preview_state.is_none() && inst.effect_flash > 0.05 {
                    "SAVED!".into()
                } else if active {
                    "CLIP ON".into()
                } else {
                    "REPLAY".into()
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [0, 229, 255, 255]))
            }
            "VirtualCamAction" => {
                let active = preview_state.map(|s| s == 1).unwrap_or(live_connected && obs_st.virtualcam_active);
                let key = if active { "vcam.active" } else { "vcam.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if active {
                    "CAM LIVE".into()
                } else {
                    "VCAM".into()
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [66, 214, 164, 255]))
            }
            "StudioTransitionAction" => {
                let mode = inst.get_str("mode", "trigger");
                let tr = inst.get_str("transition", "");
                let active = preview_state.map(|s| s == 1).unwrap_or_else(|| {
                    if !obs_st.connected {
                        false
                    } else if mode == "set_transition" {
                        !tr.is_empty() && tr == obs_st.current_transition
                    } else {
                        obs_st.studio_mode || inst.effect_flash > 0.05
                    }
                });
                let key = if active { "studio.active" } else { "studio.idle" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if mode == "set_transition" && !tr.is_empty() {
                    tr
                } else if mode == "studio_toggle" {
                    if active { "STUDIO ON".into() } else { "STUDIO".into() }
                } else if !obs_st.current_transition.is_empty() {
                    obs_st.current_transition.clone()
                } else {
                    "TRANSITION".into()
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [145, 70, 255, 255]))
            }
            "MediaControlAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                let playing = preview_state.map(|s| s == 1).unwrap_or_else(|| {
                    live_connected
                        && inp
                            .map(|i| i.media_state.contains("PLAYING") || i.media_state.contains("BUFFERING"))
                            .unwrap_or(false)
                });
                let key = if playing { "media.playing" } else { "media.stopped" };
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if playing && preview_state.is_none() {
                    let cur = inp.map(|i| i.media_cursor_ms).unwrap_or(0);
                    let dur = inp.map(|i| i.media_duration_ms).unwrap_or(0);
                    match inst.get_str("time_display", "down").as_str() {
                        "up" if dur > 0 => format_duration_hms(cur.max(0) as u64),
                        "down" if dur > 0 => format!("-{}", format_duration_hms(dur.saturating_sub(cur).max(0) as u64)),
                        _ => if src.is_empty() { "PLAYING".into() } else { src },
                    }
                } else if src.is_empty() {
                    "MEDIA".into()
                } else {
                    src
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [0, 229, 255, 255]))
            }
            "SourceFilterAction" => {
                let src = inst.get_str("source", "");
                let flt = inst.get_str("filter", "");
                let enabled = preview_state.map(|s| s == 1).unwrap_or_else(|| {
                    live_connected
                        && obs_st
                            .filters
                            .get(&src)
                            .and_then(|l| l.iter().find(|f| f.name == flt))
                            .map(|f| f.enabled)
                            .unwrap_or(false)
                });
                let key = if enabled { "filter.enabled" } else { "filter.disabled" };
                let lbl = if flt.is_empty() { "FILTER".into() } else { flt };
                Some((key, lbl, [242, 245, 255, 255], hold, [145, 70, 255, 255]))
            }
            "ScreenshotAction" => {
                let flash = live_connected && preview_state.is_none() && inst.effect_flash > 0.05;
                let key = if flash { "screenshot.active" } else { "screenshot.idle" };
                let tgt = inst.get_str("target", "");
                let lbl = if !live_connected {
                    "OFFLINE".into()
                } else if flash {
                    "SAVED!".into()
                } else if tgt.is_empty() {
                    "SCREENSHOT".into()
                } else {
                    tgt
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [255, 255, 255, 255]))
            }
            "CollectionProfileAction" => {
                let kind = inst.get_str("kind", "collection");
                let tgt = inst.get_str("target", "");
                let active = preview_state.map(|s| s == 1).unwrap_or_else(|| {
                    if !obs_st.connected {
                        false
                    } else if kind == "profile" {
                        !tgt.is_empty() && obs_st.current_profile == tgt
                    } else {
                        !tgt.is_empty() && obs_st.current_collection == tgt
                    }
                });
                let key = if active { "collection.active" } else { "collection.idle" };
                let lbl = if tgt.is_empty() {
                    if kind == "profile" { "PROFILE".into() } else { "COLLECTION".into() }
                } else {
                    tgt
                };
                Some((key, lbl, [242, 245, 255, 255], hold, [145, 70, 255, 255]))
            }
            _ => None,
        }
    }

    fn render_slot_pixmap(&self, slot: &str, inst: &SlotInstance, obs_st: &ObsState) -> Pixmap {
        let stem = action_stem(&inst.action_id);
        let is_dial = is_dial_slot(slot);
        let theme_color = Self::slot_theme_color(inst);
        let theme_style = self.slot_theme_style(inst);
        if !is_dial {
            if let Some(ref theme) = self.active_theme {
                if let Some((tkey, lbl, lcol, hold, hcol)) =
                    self.resolve_theme_slot_for_key(inst, obs_st, None)
                {
                    let elapsed_ms = self.theme_started.elapsed().as_millis() as u64;
                    if let Some(pm) = theme.render_themed_key(
                        tkey,
                        elapsed_ms,
                        &lbl,
                        lcol,
                        hold,
                        hcol,
                        theme_color.as_deref(),
                    ) {
                        return pm;
                    }
                }
            }
        }
        match stem {
            "SourceAudioAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                let params = AudioRenderParams {
                    connected: obs_st.connected,
                    source_name: &src,
                    input_kind: inp.map(|i| i.kind.as_str()).unwrap_or(""),
                    volume_db: inp.map(|i| i.volume_db).unwrap_or(0.0),
                    muted: inp.map(|i| i.muted).unwrap_or(false),
                    monitor_type: inp.map(|i| i.monitor_type.as_str()).unwrap_or(""),
                    key_mode: &inst.get_str("mode", "toggle"),
                    style: VuStyle::from_str(&inst.get_str("vu_style", "bars")),
                    show_muted_ghost: inst.get_bool("show_muted_ghost", true),
                    anim: inst.audio_anim,
                    pulse_phase: self.pulse_phase,
                    theme_style: theme_style.clone(),
                };
                if is_dial {
                    render_audio_dial(&params)
                } else {
                    render_audio_key(&params)
                }
            }
            "SceneAction" => {
                let active_accent = if inst.get_bool("use_custom_color", false) {
                    parse_hex_rgba(&inst.get_str("active_color", &self.ballista_accent_hex))
                        .unwrap_or(self.ballista_accent)
                } else {
                    self.ballista_accent
                };
                if is_dial {
                    render_scene_dial(obs_st, inst.dial_cursor, active_accent, theme_style.as_ref())
                } else {
                    let sc = inst.get_str("scene", "");
                    render_scene_key(
                        obs_st.connected,
                        &sc,
                        obs_st.studio_mode,
                        !sc.is_empty() && obs_st.program_scene == sc,
                        !sc.is_empty() && obs_st.preview_scene == sc,
                        active_accent,
                        inst.effect_flash,
                    )
                }
            }
            "SourceVisibilityAction" => {
                let sc = inst.get_str("scene", "");
                let item_lbl = inst.get_str("item", "");
                let visible = obs_st
                    .scene_items
                    .get(&sc)
                    .and_then(|l| l.iter().find(|i| i.display_name == item_lbl))
                    .map(|i| i.enabled)
                    .unwrap_or(false);
                render_source_visibility_key(obs_st.connected, &item_lbl, &sc, visible)
            }
            "StreamAction" => render_stream_key(
                obs_st.connected,
                obs_st.stream.active,
                obs_st.stream.reconnecting,
                obs_st.stream.duration_ms,
                obs_st.stream.bitrate_kbps,
                self.pulse_phase,
                inst.hold_progress(),
            ),
            "RecordAction" => render_record_key(
                obs_st.connected,
                obs_st.record.active,
                obs_st.record.paused,
                obs_st.record.duration_ms,
                self.pulse_phase,
                inst.hold_progress(),
            ),
            "RecordPauseAction" => render_record_pause_key(
                obs_st.connected,
                obs_st.record.active,
                obs_st.record.paused,
                self.pulse_phase,
            ),
            "ChapterMarkerAction" => render_chapter_marker_key(
                obs_st.connected,
                obs_st.record.active,
                &inst.get_str("chapter_name", "Chapter"),
                inst.chapter_count,
                inst.effect_flash,
            ),
            "ReplayBufferAction" => render_replay_key(
                obs_st.connected,
                obs_st.replay_active,
                &inst.get_str("mode", "smart"),
                inst.effect_flash,
                inst.hold_progress(),
            ),
            "VirtualCamAction" => render_virtualcam_key(
                obs_st.connected,
                obs_st.virtualcam_active,
                self.pulse_phase,
                inst.hold_progress(),
            ),
            "StudioTransitionAction" => {
                if is_dial {
                    render_studio_transition_dial(obs_st, theme_style.as_ref())
                } else {
                    render_studio_transition_key(
                        obs_st.connected,
                        &inst.get_str("mode", "trigger"),
                        obs_st.studio_mode,
                        &inst.get_str("transition", ""),
                        &obs_st.current_transition,
                        obs_st.transition_duration_ms,
                        inst.effect_flash,
                    )
                }
            }
            "MediaControlAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                let ms = inp.map(|i| i.media_state.as_str()).unwrap_or("");
                let cur = inp.map(|i| i.media_cursor_ms).unwrap_or(0);
                let dur = inp.map(|i| i.media_duration_ms).unwrap_or(0);
                if is_dial {
                    render_media_dial(obs_st.connected, &src, ms, cur, dur, theme_style.as_ref())
                } else {
                    render_media_key(
                        obs_st.connected,
                        &src,
                        ms,
                        cur,
                        dur,
                        &inst.get_str("time_display", "down"),
                    )
                }
            }
            "SourceFilterAction" => {
                let src = inst.get_str("source", "");
                let flt = inst.get_str("filter", "");
                let fobj = obs_st
                    .filters
                    .get(&src)
                    .and_then(|l| l.iter().find(|f| f.name == flt));
                let enabled = fobj.map(|f| f.enabled).unwrap_or(false);
                if is_dial {
                    let pname = inst.get_str("param", "");
                    let pval = fobj
                        .and_then(|f| f.numeric_params.get(&pname))
                        .copied()
                        .unwrap_or(0.0);
                    render_filter_dial(obs_st.connected, &flt, &pname, pval, enabled, theme_style.as_ref())
                } else {
                    render_filter_key(obs_st.connected, &src, &flt, enabled)
                }
            }
            "ScreenshotAction" => render_screenshot_key(
                obs_st.connected,
                &inst.get_str("target", ""),
                inst.effect_flash,
            ),
            "CollectionProfileAction" => {
                let kind = inst.get_str("kind", "collection");
                let tgt = inst.get_str("target", "");
                let active = if kind == "profile" {
                    !tgt.is_empty() && obs_st.current_profile == tgt
                } else {
                    !tgt.is_empty() && obs_st.current_collection == tgt
                };
                render_collection_profile_key(obs_st.connected, &kind, &tgt, active)
            }
            "StatsMonitorAction" => {
                let style_idx = inst.stats_style();
                let auto_heat = inst.get_bool("auto_heat", true);
                let custom_accent = parse_hex_rgba(&inst.get_str("accent_color", &self.ballista_accent_hex))
                    .unwrap_or(self.ballista_accent);
                if is_dial {
                    render_stats_dial(obs_st, inst.dial_cursor, style_idx, auto_heat, custom_accent, theme_style.as_ref())
                } else {
                    render_stats_key(obs_st, inst.dial_cursor, style_idx, auto_heat, custom_accent, theme_style.as_ref())
                }
            }
            _ => Pixmap::new(144, 144).unwrap(),
        }
    }

    /// Returns the active 2-state index (`0` = Inactive/Normal, `1` = Active/Muted/Live)
    /// for stateful LCD key actions, or `None` for single-state / dial slots.
    fn compute_key_state(&self, slot: &str, inst: &SlotInstance, obs_st: &ObsState) -> Option<usize> {
        if is_dial_slot(slot) {
            return None;
        }
        let stem = action_stem(&inst.action_id);
        let is_stateful = matches!(
            stem,
            "SourceAudioAction"
                | "SceneAction"
                | "SourceVisibilityAction"
                | "StreamAction"
                | "RecordAction"
                | "RecordPauseAction"
                | "ReplayBufferAction"
                | "VirtualCamAction"
                | "StudioTransitionAction"
                | "MediaControlAction"
                | "SourceFilterAction"
                | "CollectionProfileAction"
        );
        if !is_stateful {
            return None;
        }
        if !obs_st.connected {
            return Some(0);
        }
        let active = match stem {
            "SourceAudioAction" => {
                let src = inst.get_str("source", "");
                obs_st.inputs.get(&src).map(|i| i.muted).unwrap_or(false)
            }
            "SceneAction" => {
                let sc = inst.get_str("scene", "");
                !sc.is_empty() && obs_st.program_scene == sc
            }
            "SourceVisibilityAction" => {
                let sc = inst.get_str("scene", "");
                let item = inst.get_str("item", "");
                obs_st
                    .scene_items
                    .get(&sc)
                    .and_then(|l| l.iter().find(|i| i.display_name == item))
                    .map(|i| i.enabled)
                    .unwrap_or(false)
            }
            "StreamAction" => obs_st.stream.active || obs_st.stream.reconnecting,
            "RecordAction" => obs_st.record.active,
            "RecordPauseAction" => obs_st.record.paused,
            "ReplayBufferAction" => obs_st.replay_active,
            "VirtualCamAction" => obs_st.virtualcam_active,
            "StudioTransitionAction" => match inst.get_str("mode", "trigger").as_str() {
                "set_transition" => {
                    let tr = inst.get_str("transition", "");
                    !tr.is_empty() && tr == obs_st.current_transition
                }
                _ => obs_st.studio_mode,
            },
            "MediaControlAction" => {
                let src = inst.get_str("source", "");
                obs_st
                    .inputs
                    .get(&src)
                    .map(|i| i.media_state.contains("PLAYING") || i.media_state.contains("BUFFERING"))
                    .unwrap_or(false)
            }
            "SourceFilterAction" => {
                let src = inst.get_str("source", "");
                let flt = inst.get_str("filter", "");
                obs_st
                    .filters
                    .get(&src)
                    .and_then(|l| l.iter().find(|f| f.name == flt))
                    .map(|f| f.enabled)
                    .unwrap_or(false)
            }
            "CollectionProfileAction" => {
                let kind = inst.get_str("kind", "collection");
                let tgt = inst.get_str("target", "");
                if kind == "profile" {
                    !tgt.is_empty() && obs_st.current_profile == tgt
                } else {
                    !tgt.is_empty() && obs_st.current_collection == tgt
                }
            }
            _ => return None,
        };
        Some(if active { 1 } else { 0 })
    }

    /// Renders a clean static resting preview of State 0 (`state_idx == 0`) or State 1 (`state_idx == 1`)
    /// so clicking the two State dots in Ballista's Appearance panel previews both default visuals accurately.
    fn render_state_preview_pixmap(
        &self,
        inst: &SlotInstance,
        obs_st: &ObsState,
        state_idx: usize,
    ) -> Pixmap {
        let theme_color = Self::slot_theme_color(inst);
        if let Some(ref theme) = self.active_theme {
            if let Some((tkey, lbl, lcol, hold, hcol)) =
                self.resolve_theme_slot_for_key(inst, obs_st, Some(state_idx))
            {
                if let Some(pm) =
                    theme.render_themed_key(tkey, 0, &lbl, lcol, hold, hcol, theme_color.as_deref())
                {
                    return pm;
                }
            }
        }
        let on = state_idx == 1;
        match action_stem(&inst.action_id) {
            "SourceAudioAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                let params = AudioRenderParams {
                    connected: obs_st.connected,
                    source_name: &src,
                    input_kind: inp.map(|i| i.kind.as_str()).unwrap_or(""),
                    volume_db: inp.map(|i| i.volume_db).unwrap_or(0.0),
                    muted: on,
                    monitor_type: inp.map(|i| i.monitor_type.as_str()).unwrap_or(""),
                    key_mode: &inst.get_str("mode", "toggle"),
                    style: VuStyle::SmoothBars,
                    show_muted_ghost: false,
                    anim: AudioAnimState::default(),
                    pulse_phase: 0.0,
                    theme_style: None,
                };
                render_audio_key(&params)
            }
            "SceneAction" => {
                let active_accent = if inst.get_bool("use_custom_color", false) {
                    parse_hex_rgba(&inst.get_str("active_color", &self.ballista_accent_hex))
                        .unwrap_or(self.ballista_accent)
                } else {
                    self.ballista_accent
                };
                let sc = inst.get_str("scene", "");
                render_scene_key(obs_st.connected, &sc, false, on, false, active_accent, 0.0)
            }
            "SourceVisibilityAction" => {
                let sc = inst.get_str("scene", "");
                let item_lbl = inst.get_str("item", "");
                render_source_visibility_key(obs_st.connected, &item_lbl, &sc, on)
            }
            "StreamAction" => render_stream_key(obs_st.connected, on, false, 0, 0.0, 0.8, 0.0),
            "RecordAction" => render_record_key(obs_st.connected, on, false, 0, 0.8, 0.0),
            "RecordPauseAction" => render_record_pause_key(obs_st.connected, true, on, 0.8),
            "ReplayBufferAction" => {
                render_replay_key(obs_st.connected, on, &inst.get_str("mode", "smart"), 0.0, 0.0)
            }
            "VirtualCamAction" => render_virtualcam_key(obs_st.connected, on, 0.8, 0.0),
            "StudioTransitionAction" => {
                let mode = inst.get_str("mode", "trigger");
                let tr = inst.get_str("transition", "");
                let cur_tr = if on && !tr.is_empty() {
                    tr.as_str()
                } else {
                    obs_st.current_transition.as_str()
                };
                render_studio_transition_key(
                    obs_st.connected,
                    &mode,
                    on,
                    &tr,
                    cur_tr,
                    obs_st.transition_duration_ms,
                    0.0,
                )
            }
            "MediaControlAction" => {
                let src = inst.get_str("source", "");
                let ms = if on { "OBS_MEDIA_STATE_PLAYING" } else { "OBS_MEDIA_STATE_STOPPED" };
                render_media_key(
                    obs_st.connected,
                    &src,
                    ms,
                    0,
                    0,
                    &inst.get_str("time_display", "down"),
                )
            }
            "SourceFilterAction" => {
                let src = inst.get_str("source", "");
                let flt = inst.get_str("filter", "");
                render_filter_key(obs_st.connected, &src, &flt, on)
            }
            "CollectionProfileAction" => {
                let kind = inst.get_str("kind", "collection");
                let tgt = inst.get_str("target", "");
                render_collection_profile_key(obs_st.connected, &kind, &tgt, on)
            }
            _ => Pixmap::new(144, 144).unwrap(),
        }
    }

    /// Emits `SetState` for 2-state keys (so custom per-state icons switch cleanly with OBS state)
    /// plus either resting per-state `SetMedia` PNGs or zero-disk live `SetFrame` JPEGs.
    fn render_and_emit_slot(&mut self, slot: &str, emitter: &HostEmitter, persist_resting: bool) {
        let obs_st = self.obs.state.read().unwrap().clone();
        let Some(inst) = self.slots.get(slot).cloned() else {
            return;
        };

        let desired_state = self.compute_key_state(slot, &inst, &obs_st);
        let state_changed = desired_state.is_some() && desired_state != inst.last_emitted_state;

        if persist_resting || !inst.resting_sent {
            if let Some(live_st) = desired_state {
                // Populate BOTH State 0 and State 1 default resting previews in Ballista
                // (Ballista skips any state where the user chose a custom icon!)
                for st_idx in 0..=1 {
                    let preview_pm = self.render_state_preview_pixmap(&inst, &obs_st, st_idx);
                    if let Some(path) =
                        write_png_atomic(&self.cache_dir, &format!("obs_{slot}_s{st_idx}"), &preview_pm)
                    {
                        emitter.set_media_for_state(slot, st_idx, &path.to_string_lossy(), Some(1.0));
                    }
                }
                emitter.set_state(slot, live_st);
                emitter.set_label(slot, "bottom", "", None);
                // Also push live frame immediately (e.g. for live timers, Studio Preview amber, animations)
                // — Ballista skips it automatically if the active state has a user custom icon!
                let live_pm = self.render_slot_pixmap(slot, &inst, &obs_st);
                emitter.set_frame_pixmap(slot, &live_pm);
                if let Some(m) = self.slots.get_mut(slot) {
                    m.resting_sent = true;
                    m.last_emitted_state = Some(live_st);
                }
            } else {
                let pm = self.render_slot_pixmap(slot, &inst, &obs_st);
                if let Some(path) = write_png_atomic(&self.cache_dir, &format!("obs_{slot}"), &pm) {
                    emitter.set_media(slot, &path.to_string_lossy(), Some(1.0));
                    emitter.set_label(slot, "bottom", "", None);
                    if let Some(m) = self.slots.get_mut(slot) {
                        m.resting_sent = true;
                    }
                }
            }
        } else {
            if let Some(live_st) = desired_state {
                if state_changed {
                    emitter.set_state(slot, live_st);
                    if let Some(m) = self.slots.get_mut(slot) {
                        m.last_emitted_state = Some(live_st);
                    }
                }
            }
            let pm = self.render_slot_pixmap(slot, &inst, &obs_st);
            emitter.set_frame_pixmap(slot, &pm);
        }
    }

    fn slot_state_signature(&self, slot: &str, inst: &SlotInstance, obs_st: &ObsState) -> String {
        let stem = action_stem(&inst.action_id);
        let theme_id = self.active_theme_id.as_deref().unwrap_or("");
        let theme_col = inst.get_str("_ballista_theme_color", "");
        let base = format!("{}|{}|{}|{}|{:.2}|{:.2}", theme_id, theme_col, obs_st.connected, is_dial_slot(slot), inst.effect_flash, inst.hold_progress());
        match stem {
            "SourceAudioAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                format!(
                    "{base}|{src}|{}|{}|{:.2}|{}|{}|{}",
                    inst.get_str("vu_style", "bars"),
                    inst.get_str("mode", "toggle"),
                    inp.map(|i| i.volume_db).unwrap_or(0.0),
                    inp.map(|i| i.muted).unwrap_or(false),
                    inp.map(|i| i.monitor_type.as_str()).unwrap_or(""),
                    inst.get_bool("show_muted_ghost", true),
                )
            }
            "SceneAction" => {
                let sc = inst.get_str("scene", "");
                format!(
                    "{base}|{sc}|{}|{}|{}|{}|{}|{}|{}|{}|{}",
                    inst.get_str("target", "program"),
                    obs_st.studio_mode,
                    obs_st.program_scene,
                    obs_st.preview_scene,
                    inst.dial_cursor,
                    obs_st.scenes.len(),
                    self.ballista_accent_hex,
                    inst.get_bool("use_custom_color", false),
                    inst.get_str("active_color", ""),
                )
            }
            "SourceVisibilityAction" => {
                let sc = inst.get_str("scene", "");
                let item = inst.get_str("item", "");
                let vis = obs_st
                    .scene_items
                    .get(&sc)
                    .and_then(|l| l.iter().find(|i| i.display_name == item))
                    .map(|i| i.enabled)
                    .unwrap_or(false);
                format!("{base}|{sc}|{item}|{vis}")
            }
            "StreamAction" => format!(
                "{base}|{}|{}|{}|{:.0}",
                obs_st.stream.active,
                obs_st.stream.reconnecting,
                obs_st.stream.duration_ms / 1000,
                obs_st.stream.bitrate_kbps
            ),
            "RecordAction" => format!(
                "{base}|{}|{}|{}",
                obs_st.record.active,
                obs_st.record.paused,
                obs_st.record.duration_ms / 1000
            ),
            "RecordPauseAction" => format!("{base}|{}|{}", obs_st.record.active, obs_st.record.paused),
            "ChapterMarkerAction" => format!(
                "{base}|{}|{}|{}",
                obs_st.record.active,
                inst.get_str("chapter_name", "Chapter"),
                inst.chapter_count
            ),
            "ReplayBufferAction" => format!("{base}|{}|{}", obs_st.replay_active, inst.get_str("mode", "smart")),
            "VirtualCamAction" => format!("{base}|{}", obs_st.virtualcam_active),
            "StudioTransitionAction" => format!(
                "{base}|{}|{}|{}|{}|{}",
                inst.get_str("mode", "trigger"),
                obs_st.studio_mode,
                inst.get_str("transition", ""),
                obs_st.current_transition,
                obs_st.transition_duration_ms
            ),
            "MediaControlAction" => {
                let src = inst.get_str("source", "");
                let inp = obs_st.inputs.get(&src);
                format!(
                    "{base}|{src}|{}|{}|{}|{}",
                    inp.map(|i| i.media_state.as_str()).unwrap_or(""),
                    inp.map(|i| i.media_cursor_ms / 500).unwrap_or(0),
                    inp.map(|i| i.media_duration_ms / 500).unwrap_or(0),
                    inst.get_str("time_display", "down")
                )
            }
            "SourceFilterAction" => {
                let src = inst.get_str("source", "");
                let flt = inst.get_str("filter", "");
                let pname = inst.get_str("param", "");
                let fobj = obs_st.filters.get(&src).and_then(|l| l.iter().find(|f| f.name == flt));
                format!(
                    "{base}|{src}|{flt}|{pname}|{}|{:.3}",
                    fobj.map(|f| f.enabled).unwrap_or(false),
                    fobj.and_then(|f| f.numeric_params.get(&pname)).copied().unwrap_or(0.0)
                )
            }
            "ScreenshotAction" => format!("{base}|{}", inst.get_str("target", "")),
            "CollectionProfileAction" => format!(
                "{base}|{}|{}|{}|{}",
                inst.get_str("kind", "collection"),
                inst.get_str("target", ""),
                obs_st.current_collection,
                obs_st.current_profile
            ),
            "StatsMonitorAction" => format!(
                "{base}|{}|{}|{}|{}|{}|{:.1}|{:.0}|{:.1}|{:.1}|{}",
                inst.dial_cursor,
                inst.stats_style(),
                inst.get_bool("auto_heat", true),
                inst.get_str("accent_color", ""),
                self.ballista_accent_hex,
                obs_st.stats.active_fps,
                obs_st.stats.bitrate_kbps,
                obs_st.dropped_percent(),
                obs_st.stats.cpu_usage,
                obs_st.stats.fps_history.len()
            ),
            _ => base,
        }
    }

    fn render_all_slots(&mut self, emitter: &HostEmitter, persist_resting: bool) {
        let obs_st = self.obs.state.read().unwrap().clone();
        let keys: Vec<String> = self.slots.keys().cloned().collect();
        for slot in keys {
            let Some(inst) = self.slots.get(&slot).cloned() else {
                continue;
            };
            let sig = self.slot_state_signature(&slot, &inst, &obs_st);
            if !persist_resting && inst.resting_sent && inst.last_static_sig == sig {
                continue;
            }
            if let Some(m) = self.slots.get_mut(&slot) {
                m.last_static_sig = sig;
            }
            self.render_and_emit_slot(&slot, emitter, persist_resting);
        }
    }

    fn emit_all_config_rows(&self, emitter: &HostEmitter) {
        for (slot, inst) in &self.slots {
            let rows = self.build_action_config_rows(slot, inst);
            emitter.emit(&BridgeEvent::ActionConfigRows {
                slot: slot.clone(),
                rows,
            });
        }
        emitter.emit(&BridgeEvent::PluginSettingsRows {
            plugin_id: PLUGIN_ID.to_string(),
            rows: self.build_plugin_settings_rows(),
        });
    }

    /// Executes a secondary or safety-protected long-press action once 0.55s hold elapses.
    fn execute_hold_action(&mut self, slot: &str, emitter: &HostEmitter) {
        let Some(inst) = self.slots.get_mut(slot) else {
            return;
        };
        inst.hold_triggered = true;
        let stem = action_stem(&inst.action_id).to_string();
        match stem.as_str() {
            "SourceAudioAction" => {
                let src = inst.get_str("source", "");
                if src.is_empty() {
                    return;
                }
                match inst.get_str("long_press_action", "monitor").as_str() {
                    "monitor" => self.obs.cycle_monitor_type(&src),
                    "reset_0db" => self.obs.set_input_volume_db(&src, 0.0),
                    "toggle_mute" => {
                        let muted = self
                            .obs
                            .state
                            .read()
                            .unwrap()
                            .inputs
                            .get(&src)
                            .map(|i| i.muted)
                            .unwrap_or(false);
                        self.obs.set_input_mute(&src, !muted);
                    }
                    _ => {}
                }
            }
            "StreamAction" => {
                self.obs.fire_and_forget("ToggleStream", None);
            }
            "RecordAction" => {
                self.obs.fire_and_forget("ToggleRecord", None);
            }
            "VirtualCamAction" => {
                self.obs.fire_and_forget("ToggleVirtualCam", None);
            }
            "ReplayBufferAction" => {
                // In Smart mode, hold stops the active Replay Buffer
                if inst.get_str("mode", "smart") == "smart" {
                    let active = self.obs.state.read().unwrap().replay_active;
                    if active {
                        self.obs.fire_and_forget("StopReplayBuffer", None);
                    }
                }
            }
            _ => {}
        }
        self.render_and_emit_slot(slot, emitter, false);
    }

    fn handle_key_event(&mut self, slot: &str, is_down: bool, emitter: &HostEmitter) {
        let Some(inst_ro) = self.slots.get(slot).cloned() else {
            return;
        };
        let obs_st = self.obs.state.read().unwrap().clone();
        if !obs_st.connected {
            if is_down {
                emitter.show_error(slot, 1);
            }
            return;
        }

        let stem = action_stem(&inst_ro.action_id);
        match stem {
            "SourceAudioAction" => {
                let src = inst_ro.get_str("source", "");
                if src.is_empty() {
                    return;
                }
                let mode = inst_ro.get_str("mode", "toggle");
                let has_lp = inst_ro.get_str("long_press_action", "monitor") != "none"
                    && mode != "ptm"
                    && mode != "ptt";

                if is_down {
                    match mode.as_str() {
                        "ptm" => self.obs.set_input_mute(&src, true),
                        "ptt" => self.obs.set_input_mute(&src, false),
                        _ if has_lp => {
                            if let Some(m) = self.slots.get_mut(slot) {
                                m.key_down_at = Some(Instant::now());
                                m.hold_triggered = false;
                            }
                        }
                        _ => self.execute_audio_tap(&src, &mode, &inst_ro, &obs_st),
                    }
                } else {
                    match mode.as_str() {
                        "ptm" => self.obs.set_input_mute(&src, false),
                        "ptt" => self.obs.set_input_mute(&src, true),
                        _ => {
                            let was_held = self
                                .slots
                                .get_mut(slot)
                                .map(|m| {
                                    m.key_down_at = None;
                                    let h = m.hold_triggered;
                                    m.hold_triggered = false;
                                    h
                                })
                                .unwrap_or(false);
                            if has_lp && !was_held {
                                self.execute_audio_tap(&src, &mode, &inst_ro, &obs_st);
                            }
                        }
                    }
                }
            }

            "SceneAction" => {
                if !is_down {
                    return;
                }
                let sc = inst_ro.get_str("scene", "");
                if sc.is_empty() {
                    return;
                }
                let target = inst_ro.get_str("target", "program");
                if obs_st.studio_mode && target == "preview" {
                    self.obs
                        .fire_and_forget("SetCurrentPreviewScene", Some(json!({ "sceneName": sc })));
                } else {
                    self.obs
                        .fire_and_forget("SetCurrentProgramScene", Some(json!({ "sceneName": sc })));
                }
                if let Some(m) = self.slots.get_mut(slot) {
                    m.effect_flash = 1.0;
                }
            }

            "SourceVisibilityAction" => {
                if !is_down {
                    return;
                }
                let sc = inst_ro.get_str("scene", "");
                let item_lbl = inst_ro.get_str("item", "");
                let mode = inst_ro.get_str("mode", "toggle");
                if let Some(item) = obs_st
                    .scene_items
                    .get(&sc)
                    .and_then(|l| l.iter().find(|i| i.display_name == item_lbl))
                {
                    let next_enabled = match mode.as_str() {
                        "show" => true,
                        "hide" => false,
                        _ => !item.enabled,
                    };
                    self.obs.fire_and_forget(
                        "SetSceneItemEnabled",
                        Some(json!({
                            "sceneName": item.container_name,
                            "sceneItemId": item.scene_item_id,
                            "sceneItemEnabled": next_enabled,
                        })),
                    );
                }
            }

            "StreamAction" | "RecordAction" | "VirtualCamAction" => {
                let require_hold = inst_ro.get_bool("long_press", false);
                if require_hold {
                    if is_down {
                        if let Some(m) = self.slots.get_mut(slot) {
                            m.key_down_at = Some(Instant::now());
                            m.hold_triggered = false;
                        }
                    } else if let Some(m) = self.slots.get_mut(slot) {
                        m.key_down_at = None;
                        m.hold_triggered = false;
                    }
                } else if is_down {
                    let req = match stem {
                        "StreamAction" => "ToggleStream",
                        "RecordAction" => "ToggleRecord",
                        _ => "ToggleVirtualCam",
                    };
                    self.obs.fire_and_forget(req, None);
                }
            }

            "RecordPauseAction" => {
                if is_down && obs_st.record.active {
                    self.obs.fire_and_forget("ToggleRecordPause", None);
                } else if is_down {
                    emitter.show_error(slot, 1);
                }
            }

            "ChapterMarkerAction" => {
                if !is_down {
                    return;
                }
                if !obs_st.record.active {
                    emitter.show_error(slot, 1);
                    return;
                }
                let base = inst_ro.get_str("chapter_name", "Chapter");
                let auto_num = inst_ro.get_bool("auto_number", true);
                let next_count = if let Some(m) = self.slots.get_mut(slot) {
                    m.chapter_count += 1;
                    m.effect_flash = 1.0;
                    m.chapter_count
                } else {
                    1
                };
                let final_name = if auto_num {
                    format!("{} {}", if base.trim().is_empty() { "Chapter" } else { base.trim() }, next_count)
                } else {
                    base
                };
                self.obs.fire_and_forget(
                    "CreateRecordChapter",
                    Some(json!({ "chapterName": final_name })),
                );
            }

            "ReplayBufferAction" => {
                let mode = inst_ro.get_str("mode", "smart");
                match mode.as_str() {
                    "save" => {
                        if is_down {
                            if obs_st.replay_active {
                                self.obs.fire_and_forget("SaveReplayBuffer", None);
                                if let Some(m) = self.slots.get_mut(slot) {
                                    m.effect_flash = 1.0;
                                }
                            } else {
                                emitter.show_error(slot, 1);
                            }
                        }
                    }
                    "toggle" => {
                        if is_down {
                            self.obs.fire_and_forget("ToggleReplayBuffer", None);
                        }
                    }
                    _ => {
                        // Smart mode: if off -> start on down; if on -> tap saves, hold stops!
                        if is_down {
                            if !obs_st.replay_active {
                                self.obs.fire_and_forget("StartReplayBuffer", None);
                            } else if let Some(m) = self.slots.get_mut(slot) {
                                m.key_down_at = Some(Instant::now());
                                m.hold_triggered = false;
                            }
                        } else if let Some(m) = self.slots.get_mut(slot) {
                            let had_down = m.key_down_at.take().is_some();
                            let held = m.hold_triggered;
                            m.hold_triggered = false;
                            if had_down && !held && obs_st.replay_active {
                                self.obs.fire_and_forget("SaveReplayBuffer", None);
                                m.effect_flash = 1.0;
                            }
                        }
                    }
                }
            }

            "StudioTransitionAction" => {
                if !is_down {
                    return;
                }
                match inst_ro.get_str("mode", "trigger").as_str() {
                    "studio_toggle" => {
                        self.obs.fire_and_forget(
                            "SetStudioModeEnabled",
                            Some(json!({ "studioModeEnabled": !obs_st.studio_mode })),
                        );
                    }
                    "set_transition" => {
                        let tr = inst_ro.get_str("transition", "");
                        let dur = inst_ro.get_f64("duration_ms", 300.0) as i64;
                        if !tr.is_empty() {
                            self.obs.fire_and_forget(
                                "SetCurrentSceneTransition",
                                Some(json!({ "transitionName": tr })),
                            );
                        }
                        self.obs.fire_and_forget(
                            "SetCurrentSceneTransitionDuration",
                            Some(json!({ "transitionDuration": dur })),
                        );
                    }
                    _ => {
                        if obs_st.studio_mode {
                            self.obs.fire_and_forget("TriggerStudioModeTransition", None);
                            if let Some(m) = self.slots.get_mut(slot) {
                                m.effect_flash = 1.0;
                            }
                        } else {
                            emitter.show_error(slot, 1);
                        }
                    }
                }
            }

            "MediaControlAction" => {
                if !is_down {
                    return;
                }
                let src = inst_ro.get_str("source", "");
                if src.is_empty() {
                    return;
                }
                let cur_state = obs_st
                    .inputs
                    .get(&src)
                    .map(|i| i.media_state.as_str())
                    .unwrap_or("");
                let playing = cur_state.contains("PLAYING") || cur_state.contains("BUFFERING");
                let media_act = match inst_ro.get_str("action", "play_pause").as_str() {
                    "play_stop" => {
                        if playing {
                            "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_STOP"
                        } else {
                            "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_RESTART"
                        }
                    }
                    "play_restart" => "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_RESTART",
                    "stop" => "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_STOP",
                    _ => {
                        if playing {
                            "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PAUSE"
                        } else if cur_state.contains("PAUSED") {
                            "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_PLAY"
                        } else {
                            "OBS_WEBSOCKET_MEDIA_INPUT_ACTION_RESTART"
                        }
                    }
                };
                self.obs.fire_and_forget(
                    "TriggerMediaInputAction",
                    Some(json!({ "inputName": src, "mediaAction": media_act })),
                );
            }

            "SourceFilterAction" => {
                if !is_down {
                    return;
                }
                let src = inst_ro.get_str("source", "");
                let flt = inst_ro.get_str("filter", "");
                if src.is_empty() || flt.is_empty() {
                    return;
                }
                let cur = obs_st
                    .filters
                    .get(&src)
                    .and_then(|l| l.iter().find(|f| f.name == flt))
                    .map(|f| f.enabled)
                    .unwrap_or(false);
                self.obs.fire_and_forget(
                    "SetSourceFilterEnabled",
                    Some(json!({
                        "sourceName": src,
                        "filterName": flt,
                        "filterEnabled": !cur,
                    })),
                );
            }

            "ScreenshotAction" => {
                if !is_down {
                    return;
                }
                let tgt = inst_ro.get_str("target", "");
                let source_name = if tgt.is_empty() {
                    obs_st.program_scene.clone()
                } else {
                    tgt
                };
                if source_name.is_empty() {
                    return;
                }
                let out_path = save_screenshot_path(&self.config.screenshot_dir, &source_name);
                self.obs.fire_and_forget(
                    "SaveSourceScreenshot",
                    Some(json!({
                        "sourceName": source_name,
                        "imageFormat": "png",
                        "imageFilePath": out_path.to_string_lossy(),
                    })),
                );
                if let Some(m) = self.slots.get_mut(slot) {
                    m.effect_flash = 1.0;
                }
            }

            "CollectionProfileAction" => {
                if !is_down {
                    return;
                }
                let kind = inst_ro.get_str("kind", "collection");
                let tgt = inst_ro.get_str("target", "");
                if tgt.is_empty() {
                    return;
                }
                if kind == "profile" {
                    self.obs.fire_and_forget(
                        "SetCurrentProfile",
                        Some(json!({ "profileName": tgt })),
                    );
                } else {
                    self.obs.fire_and_forget(
                        "SetCurrentSceneCollection",
                        Some(json!({ "sceneCollectionName": tgt })),
                    );
                }
            }

            "StatsMonitorAction" => {
                if !is_down {
                    return;
                }
                // Match Ballista System Metrics: pressing key/dial cycles Display Style (Percentage -> Live Graph -> Radial Gauge)!
                if let Some(m) = self.slots.get_mut(slot) {
                    let next_style = (m.stats_style() + 1) % 3;
                    m.settings.insert("style".into(), json!(next_style));
                    emitter.set_settings(slot, m.settings.clone());
                }
                if let Some(inst) = self.slots.get(slot) {
                    let rows = self.build_action_config_rows(slot, inst);
                    emitter.emit(&BridgeEvent::ActionConfigRows {
                        slot: slot.to_string(),
                        rows,
                    });
                }
                self.render_and_emit_slot(slot, emitter, false);
            }

            _ => {}
        }
    }

    fn execute_audio_tap(&self, src: &str, mode: &str, inst: &SlotInstance, obs_st: &ObsState) {
        let inp = obs_st.inputs.get(src);
        let cur_db = inp.map(|i| i.volume_db).unwrap_or(0.0);
        let cur_muted = inp.map(|i| i.muted).unwrap_or(false);
        match mode {
            "set" => {
                let target = inst.get_f64("target_db", -10.0);
                self.obs.set_input_volume_db(src, target);
            }
            "adjust_up" => {
                let step = inst.get_f64("step_db", 2.0).abs();
                let base = if cur_db.is_finite() { cur_db } else { -60.0 };
                self.obs.set_input_volume_db(src, (base + step).min(0.0));
            }
            "adjust_down" => {
                let step = inst.get_f64("step_db", 2.0).abs();
                let base = if cur_db.is_finite() { cur_db } else { -96.0 };
                self.obs.set_input_volume_db(src, (base - step).max(-96.0));
            }
            "monitor" => {
                self.obs.cycle_monitor_type(src);
            }
            _ => {
                self.obs.set_input_mute(src, !cur_muted);
            }
        }
    }

    fn handle_dial_event(
        &mut self,
        slot: &str,
        ev_type: &str,
        delta: i32,
        norm_x: Option<f64>,
        norm_y: Option<f64>,
        emitter: &HostEmitter,
    ) {
        let Some(inst_ro) = self.slots.get(slot).cloned() else {
            return;
        };
        let obs_st = self.obs.state.read().unwrap().clone();
        if !obs_st.connected {
            return;
        }
        let stem = action_stem(&inst_ro.action_id);
        match stem {
            "SourceAudioAction" => {
                let src = inst_ro.get_str("source", "");
                if src.is_empty() {
                    return;
                }
                let inp = obs_st.inputs.get(&src);
                let cur_db = inp.map(|i| i.volume_db).unwrap_or(0.0);
                let cur_muted = inp.map(|i| i.muted).unwrap_or(false);
                match ev_type {
                    "turn" | "rotate" => {
                        let step = inst_ro.get_f64("step_db", 2.0).abs();
                        // Adjust along OBS logarithmic percentage scale when near bottom for butter-smooth feel,
                        // or exact dB step matching Elgato's Audio Mixer Volume dial!
                        let base_db = if cur_db.is_finite() && cur_db > -95.0 {
                            cur_db
                        } else if delta > 0 {
                            -60.0
                        } else {
                            -96.0
                        };
                        let next_db = (base_db + (delta as f64) * step).clamp(-96.0, 0.0);
                        self.obs.set_input_volume_db(&src, next_db);
                    }
                    "press" => {
                        let has_lp = inst_ro.get_str("long_press_action", "monitor") != "none";
                        if has_lp {
                            if let Some(m) = self.slots.get_mut(slot) {
                                m.key_down_at = Some(Instant::now());
                                m.hold_triggered = false;
                            }
                        } else {
                            self.obs.set_input_mute(&src, !cur_muted);
                        }
                    }
                    "release" => {
                        if let Some(m) = self.slots.get_mut(slot) {
                            let had = m.key_down_at.take().is_some();
                            let held = m.hold_triggered;
                            m.hold_triggered = false;
                            if had && !held {
                                self.obs.set_input_mute(&src, !cur_muted);
                            }
                        }
                    }
                    "tap" => {
                        let nx = norm_x.unwrap_or(0.5);
                        let ny = norm_y.unwrap_or(0.5);
                        if ny >= 0.65 {
                            // Bottom strip tap: jump directly along logarithmic fader bar!
                            let frac = ((nx - 0.06) / 0.88).clamp(0.0, 1.0);
                            let target_db = percent_to_db(frac);
                            self.obs.set_input_volume_db(
                                &src,
                                if target_db.is_finite() { target_db } else { -96.0 },
                            );
                        } else if nx <= 0.28 {
                            // Top-left icon tap: toggle mute
                            self.obs.set_input_mute(&src, !cur_muted);
                        } else if nx >= 0.56 {
                            // Top-right badge tap: cycle audio monitor mode
                            self.obs.cycle_monitor_type(&src);
                        } else {
                            self.obs.set_input_mute(&src, !cur_muted);
                        }
                    }
                    _ => {}
                }
            }

            "SceneAction" => {
                if obs_st.scenes.is_empty() {
                    return;
                }
                let n = obs_st.scenes.len();
                match ev_type {
                    "turn" | "rotate" => {
                        if let Some(m) = self.slots.get_mut(slot) {
                            let cur = m.dial_cursor as isize;
                            let next = (cur + delta as isize).rem_euclid(n as isize) as usize;
                            m.dial_cursor = next;
                        }
                        self.render_and_emit_slot(slot, emitter, false);
                    }
                    "press" | "tap" => {
                        let idx = inst_ro.dial_cursor % n;
                        let target_scene = obs_st.scenes[idx].clone();
                        let target_mode = inst_ro.get_str("target", "program");
                        if obs_st.studio_mode && target_mode == "preview" {
                            self.obs.fire_and_forget(
                                "SetCurrentPreviewScene",
                                Some(json!({ "sceneName": target_scene })),
                            );
                        } else {
                            self.obs.fire_and_forget(
                                "SetCurrentProgramScene",
                                Some(json!({ "sceneName": target_scene })),
                            );
                        }
                    }
                    _ => {}
                }
            }

            "StudioTransitionAction" => match ev_type {
                "turn" | "rotate" => {
                    let step = (inst_ro.get_f64("duration_ms", 50.0) as i64).max(10);
                    let next = (obs_st.transition_duration_ms + (delta as i64) * step).clamp(0, 5000);
                    self.obs.fire_and_forget(
                        "SetCurrentSceneTransitionDuration",
                        Some(json!({ "transitionDuration": next })),
                    );
                }
                "press" | "tap" => {
                    if obs_st.studio_mode {
                        self.obs.fire_and_forget("TriggerStudioModeTransition", None);
                    } else if !obs_st.transitions.is_empty() {
                        let cur_idx = obs_st
                            .transitions
                            .iter()
                            .position(|t| t == &obs_st.current_transition)
                            .unwrap_or(0);
                        let next = &obs_st.transitions[(cur_idx + 1) % obs_st.transitions.len()];
                        self.obs.fire_and_forget(
                            "SetCurrentSceneTransition",
                            Some(json!({ "transitionName": next })),
                        );
                    }
                }
                _ => {}
            },

            "MediaControlAction" => {
                let src = inst_ro.get_str("source", "");
                if src.is_empty() {
                    return;
                }
                let Some(inp) = obs_st.inputs.get(&src) else {
                    return;
                };
                match ev_type {
                    "turn" | "rotate" => {
                        if inp.media_duration_ms > 0 {
                            let step_ms = (inp.media_duration_ms / 40).clamp(1000, 10_000);
                            let next = (inp.media_cursor_ms + (delta as i64) * step_ms)
                                .clamp(0, inp.media_duration_ms);
                            self.obs.fire_and_forget(
                                "SetMediaInputCursor",
                                Some(json!({ "inputName": src, "mediaCursor": next })),
                            );
                        }
                    }
                    "tap" => {
                        let nx = norm_x.unwrap_or(0.5);
                        let ny = norm_y.unwrap_or(0.5);
                        if ny >= 0.4 && inp.media_duration_ms > 0 {
                            let frac = ((nx - 0.07) / 0.86).clamp(0.0, 1.0);
                            let next = (frac * inp.media_duration_ms as f64) as i64;
                            self.obs.fire_and_forget(
                                "SetMediaInputCursor",
                                Some(json!({ "inputName": src, "mediaCursor": next })),
                            );
                        } else {
                            self.handle_key_event(slot, true, emitter);
                        }
                    }
                    "press" => {
                        self.handle_key_event(slot, true, emitter);
                    }
                    _ => {}
                }
            }

            "SourceFilterAction" => {
                let src = inst_ro.get_str("source", "");
                let flt = inst_ro.get_str("filter", "");
                let param = inst_ro.get_str("param", "");
                if src.is_empty() || flt.is_empty() {
                    return;
                }
                match ev_type {
                    "turn" | "rotate" if !param.is_empty() => {
                        let step = inst_ro.get_f64("param_step", 0.5);
                        let cur_val = obs_st
                            .filters
                            .get(&src)
                            .and_then(|l| l.iter().find(|f| f.name == flt))
                            .and_then(|f| f.numeric_params.get(&param))
                            .copied()
                            .unwrap_or(0.0);
                        let next_val = cur_val + (delta as f64) * step;
                        {
                            let mut st_w = self.obs.state.write().unwrap();
                            if let Some(list) = st_w.filters.get_mut(&src) {
                                if let Some(f) = list.iter_mut().find(|f| f.name == flt) {
                                    f.numeric_params.insert(param.clone(), next_val);
                                }
                            }
                        }
                        self.obs.fire_and_forget(
                            "SetSourceFilterSettings",
                            Some(json!({
                                "sourceName": src,
                                "filterName": flt,
                                "filterSettings": { param: next_val },
                                "overlay": true,
                            })),
                        );
                        self.render_and_emit_slot(slot, emitter, false);
                    }
                    "press" | "tap" => {
                        self.handle_key_event(slot, true, emitter);
                    }
                    _ => {}
                }
            }

            "StatsMonitorAction" => match ev_type {
                "turn" | "rotate" => {
                    if let Some(m) = self.slots.get_mut(slot) {
                        m.dial_cursor = (m.dial_cursor as isize + delta as isize).rem_euclid(4) as usize;
                        let key_s = match m.dial_cursor {
                            1 => "bitrate",
                            2 => "dropped",
                            3 => "cpu",
                            _ => "fps",
                        };
                        m.settings.insert("metric".into(), json!(key_s));
                        emitter.set_settings(slot, m.settings.clone());
                    }
                    if let Some(inst) = self.slots.get(slot) {
                        let rows = self.build_action_config_rows(slot, inst);
                        emitter.emit(&BridgeEvent::ActionConfigRows {
                            slot: slot.to_string(),
                            rows,
                        });
                    }
                    self.render_and_emit_slot(slot, emitter, false);
                }
                "press" | "tap" => {
                    self.handle_key_event(slot, true, emitter);
                }
                _ => {}
            },

            _ => {}
        }
    }

    fn apply_config_change(&mut self, cmd: &BridgeCommand, emitter: &HostEmitter) {
        let Some(slot) = cmd.slot.as_deref() else {
            return;
        };
        let Some(idx) = cmd.index else {
            return;
        };
        let obs_st = self.obs.state.read().unwrap().clone();
        let Some(inst) = self.slots.get_mut(slot) else {
            return;
        };
        let stem = action_stem(&inst.action_id).to_string();

        match stem.as_str() {
            "SourceAudioAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("source", "");
                        let mut srcs = obs_st.audio_input_names();
                        if !saved.is_empty() && !srcs.contains(&saved) {
                            srcs.insert(0, saved);
                        }
                        opts.extend(srcs);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("source".into(), json!(chosen));
                            inst.audio_anim = AudioAnimState::default();
                        }
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        let style = match sel {
                            1 => "led",
                            _ => "bars",
                        };
                        inst.settings.insert("vu_style".into(), json!(style));
                    }
                }
                2 => {
                    if let Some(sel) = cmd.selected {
                        let mode = match sel {
                            1 => "ptm",
                            2 => "ptt",
                            3 => "set",
                            4 => "adjust_up",
                            5 => "adjust_down",
                            6 => "monitor",
                            _ => "toggle",
                        };
                        inst.settings.insert("mode".into(), json!(mode));
                    }
                }
                3 => {
                    if let Some(v) = cmd.value {
                        let is_set = !is_dial_slot(slot) && inst.get_str("mode", "toggle") == "set";
                        if is_set {
                            inst.settings.insert("target_db".into(), json!(v));
                        } else {
                            inst.settings.insert("step_db".into(), json!(v));
                        }
                    }
                }
                4 => {
                    if let Some(sel) = cmd.selected {
                        let lp = match sel {
                            0 => "none",
                            2 => "reset_0db",
                            3 => "toggle_mute",
                            _ => "monitor",
                        };
                        inst.settings.insert("long_press_action".into(), json!(lp));
                    }
                }
                5 => {
                    if let Some(act) = cmd.active {
                        inst.settings.insert("show_muted_ghost".into(), json!(act));
                    }
                }
                _ => {}
            },

            "SceneAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("scene", "");
                        let mut list = obs_st.scenes.clone();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("scene".into(), json!(chosen));
                        }
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        inst.settings.insert("target".into(), json!(if sel == 1 { "preview" } else { "program" }));
                    }
                }
                2 => {
                    if let Some(act) = cmd.active {
                        inst.settings.insert("use_custom_color".into(), json!(act));
                    }
                }
                3 => {
                    if let Some(ref c) = cmd.color {
                        inst.settings.insert("active_color".into(), json!(c));
                    }
                }
                _ => {}
            },

            "SourceVisibilityAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("scene", "");
                        let mut list = obs_st.scenes.clone();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("scene".into(), json!(chosen));
                            inst.settings.insert("item".into(), json!(""));
                        }
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        let sc = inst.get_str("scene", "");
                        let saved = inst.get_str("item", "");
                        let mut opts = vec![String::new()];
                        let mut list: Vec<String> = obs_st
                            .scene_items
                            .get(&sc)
                            .map(|l| l.iter().map(|i| i.display_name.clone()).collect())
                            .unwrap_or_default();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("item".into(), json!(chosen));
                        }
                    }
                }
                2 => {
                    if let Some(sel) = cmd.selected {
                        let m = match sel {
                            1 => "show",
                            2 => "hide",
                            _ => "toggle",
                        };
                        inst.settings.insert("mode".into(), json!(m));
                    }
                }
                _ => {}
            },

            "StreamAction" | "RecordAction" | "VirtualCamAction" => {
                if idx == 0 {
                    if let Some(act) = cmd.active {
                        inst.settings.insert("long_press".into(), json!(act));
                    }
                }
            }

            "ChapterMarkerAction" => match idx {
                0 => {
                    if let Some(ref t) = cmd.text {
                        inst.settings.insert("chapter_name".into(), json!(t));
                    }
                }
                1 => {
                    if let Some(act) = cmd.active {
                        inst.settings.insert("auto_number".into(), json!(act));
                    }
                }
                _ => {}
            },

            "ReplayBufferAction" => {
                if idx == 0 {
                    if let Some(sel) = cmd.selected {
                        let m = match sel {
                            1 => "save",
                            2 => "toggle",
                            _ => "smart",
                        };
                        inst.settings.insert("mode".into(), json!(m));
                    }
                }
            }

            "StudioTransitionAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let m = match sel {
                            1 => "studio_toggle",
                            2 => "set_transition",
                            _ => "trigger",
                        };
                        inst.settings.insert("mode".into(), json!(m));
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("transition", "");
                        let mut list = obs_st.transitions.clone();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("transition".into(), json!(chosen));
                        }
                    }
                }
                2 => {
                    if let Some(v) = cmd.value {
                        inst.settings.insert("duration_ms".into(), json!(v));
                    }
                }
                _ => {}
            },

            "MediaControlAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("source", "");
                        let mut list = obs_st.media_input_names();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("source".into(), json!(chosen));
                        }
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        let a = match sel {
                            1 => "play_stop",
                            2 => "play_restart",
                            3 => "stop",
                            _ => "play_pause",
                        };
                        inst.settings.insert("action".into(), json!(a));
                    }
                }
                2 => {
                    if let Some(sel) = cmd.selected {
                        let td = match sel {
                            0 => "up",
                            2 => "none",
                            _ => "down",
                        };
                        inst.settings.insert("time_display".into(), json!(td));
                    }
                }
                _ => {}
            },

            "SourceFilterAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("source", "");
                        let mut list = obs_st.all_filter_targets();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("source".into(), json!(chosen));
                            inst.settings.insert("filter".into(), json!(""));
                            inst.settings.insert("param".into(), json!(""));
                        }
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        let src = inst.get_str("source", "");
                        let saved = inst.get_str("filter", "");
                        let mut opts = vec![String::new()];
                        let mut list: Vec<String> = obs_st
                            .filters
                            .get(&src)
                            .map(|l| l.iter().map(|f| f.name.clone()).collect())
                            .unwrap_or_default();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("filter".into(), json!(chosen));
                            inst.settings.insert("param".into(), json!(""));
                        }
                    }
                }
                2 => {
                    if let Some(sel) = cmd.selected {
                        let src = inst.get_str("source", "");
                        let flt = inst.get_str("filter", "");
                        let saved = inst.get_str("param", "");
                        let mut opts = vec![String::new()];
                        let mut list: Vec<String> = obs_st
                            .filters
                            .get(&src)
                            .and_then(|l| l.iter().find(|f| f.name == flt))
                            .map(|f| f.numeric_params.keys().cloned().collect())
                            .unwrap_or_default();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("param".into(), json!(chosen));
                        }
                    }
                }
                3 => {
                    if let Some(v) = cmd.value {
                        inst.settings.insert("param_step".into(), json!(v));
                    }
                }
                _ => {}
            },

            "ScreenshotAction" => {
                if idx == 0 {
                    if let Some(sel) = cmd.selected {
                        let mut opts = vec![String::new()];
                        let saved = inst.get_str("target", "");
                        let mut list = obs_st.all_filter_targets();
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("target".into(), json!(chosen));
                        }
                    }
                }
            }

            "CollectionProfileAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        let k = if sel == 1 { "profile" } else { "collection" };
                        inst.settings.insert("kind".into(), json!(k));
                        inst.settings.insert("target".into(), json!(""));
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        let kind = inst.get_str("kind", "collection");
                        let saved = inst.get_str("target", "");
                        let mut opts = vec![String::new()];
                        let mut list = if kind == "profile" {
                            obs_st.profiles.clone()
                        } else {
                            obs_st.scene_collections.clone()
                        };
                        if !saved.is_empty() && !list.contains(&saved) {
                            list.insert(0, saved);
                        }
                        opts.extend(list);
                        if let Some(chosen) = opts.get(sel) {
                            inst.settings.insert("target".into(), json!(chosen));
                        }
                    }
                }
                _ => {}
            },

            "StatsMonitorAction" => match idx {
                0 => {
                    if let Some(sel) = cmd.selected {
                        inst.dial_cursor = sel % 4;
                        let key_s = match sel % 4 {
                            1 => "bitrate",
                            2 => "dropped",
                            3 => "cpu",
                            _ => "fps",
                        };
                        inst.settings.insert("metric".into(), json!(key_s));
                    }
                }
                1 => {
                    if let Some(sel) = cmd.selected {
                        inst.settings.insert("style".into(), json!(sel % 3));
                    }
                }
                2 => {
                    if let Some(act) = cmd.active {
                        inst.settings.insert("auto_heat".into(), json!(act));
                    }
                }
                3 => {
                    if let Some(ref c) = cmd.color {
                        inst.settings.insert("accent_color".into(), json!(c));
                    }
                }
                _ => {}
            },

            _ => {}
        }

        let updated_settings = inst.settings.clone();
        emitter.set_settings(slot, updated_settings);
        let rows = self.build_action_config_rows(slot, &self.slots[slot]);
        emitter.emit(&BridgeEvent::ActionConfigRows {
            slot: slot.to_string(),
            rows,
        });
        self.sync_obs_subscriptions();
        self.render_and_emit_slot(slot, emitter, true);
    }

    /// 30 FPS showcase animation tick:
    /// - Advances ballistic VU meters on all SourceAudio slots (0 FPS when silent/settled!)
    /// - Advances hold-progress rings, burst flashes, and active LIVE/REC/PAUSED/VCAM pulses!
    fn animation_tick(&mut self, dt: f32, emitter: &HostEmitter) {
        self.pulse_phase = (self.pulse_phase + dt * 3.8) % std::f32::consts::TAU;

        let obs_st = self.obs.state.read().unwrap().clone();
        // Reset chapter counters whenever recording transitions active -> stopped
        if self.was_recording && !obs_st.record.active {
            for inst in self.slots.values_mut() {
                if action_stem(&inst.action_id) == "ChapterMarkerAction" {
                    inst.chapter_count = 0;
                }
            }
        }
        self.was_recording = obs_st.record.active;

        let now_ms = self.obs.now_ms();
        let meters_snapshot = self.obs.meters.lock().unwrap().clone();
        let theme_elapsed_ms = self.theme_started.elapsed().as_millis() as u64;

        let slot_keys: Vec<String> = self.slots.keys().cloned().collect();
        let mut hold_fires: Vec<String> = Vec::new();
        let mut live_renders: Vec<String> = Vec::new();

        for slot in slot_keys {
            // Check animated OBS Icon Theme frame transitions BEFORE mutable borrow of self.slots
            let theme_key_status: Option<(bool, Option<(String, usize)>)> = if !is_dial_slot(&slot) {
                if let Some(ref theme) = self.active_theme {
                    if let Some(inst_ro) = self.slots.get(&slot) {
                        if let Some((tkey, _, _, _, _)) =
                            self.resolve_theme_slot_for_key(inst_ro, &obs_st, None)
                        {
                            if let Some(vis) = theme.slot_visual(tkey) {
                                if vis.is_animated() {
                                    let fidx = vis.frame_index_at(theme_elapsed_ms);
                                    Some((true, Some((tkey.to_string(), fidx))))
                                } else {
                                    Some((true, None))
                                }
                            } else {
                                None
                            }
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                }
            } else {
                None
            };

            let Some(inst) = self.slots.get_mut(&slot) else {
                continue;
            };
            let stem = action_stem(&inst.action_id);

            // 0. Animated OBS Icon Theme variable-delay frame check (0 emissions during calm holds!)
            let themed_key = theme_key_status.is_some();
            if let Some((_, Some(next_tf))) = theme_key_status {
                if inst.last_theme_frame.as_ref() != Some(&next_tf) {
                    inst.last_theme_frame = Some(next_tf);
                    live_renders.push(slot.clone());
                }
            } else if themed_key {
                inst.last_theme_frame = None;
            }

            // 1. Long-Press hold ring & trigger check
            if let Some(down_at) = inst.key_down_at {
                if !inst.hold_triggered {
                    if down_at.elapsed().as_secs_f32() >= HOLD_THRESHOLD_SECS {
                        hold_fires.push(slot.clone());
                    } else {
                        live_renders.push(slot.clone());
                    }
                }
            }

            // 2. Transient effect decay (SAVED! burst, shutter flash, chapter ripple, scene flash)
            if inst.effect_flash > 0.0 {
                inst.effect_flash = (inst.effect_flash - dt * 1.65).max(0.0);
                live_renders.push(slot.clone());
            }

            // 3. Action-specific smooth live animation
            match stem {
                "SourceAudioAction" if is_dial_slot(&slot) => {
                    let src = inst.get_str("source", "");
                    if obs_st.connected && !src.is_empty() {
                        let inp = obs_st.inputs.get(&src);
                        let muted = inp.map(|i| i.muted).unwrap_or(false);
                        let vol_db = inp.map(|i| i.volume_db).unwrap_or(0.0);
                        let target_fader = db_to_percent(vol_db) as f32;
                        let sample = meters_snapshot.get(&src).copied();
                        let moved = inst.audio_anim.step(sample, now_ms, muted, target_fader, dt);
                        let ghost_pulsing = inst.get_bool("show_muted_ghost", true)
                            && inst.audio_anim.mute_blend > 0.5
                            && (inst.audio_anim.left.ghost > 0.12 || inst.audio_anim.right.ghost > 0.12);
                        if moved || ghost_pulsing || inst.audio_anim.is_animating() {
                            live_renders.push(slot.clone());
                        }
                    }
                }
                "StreamAction" if !themed_key && obs_st.connected && (obs_st.stream.active || obs_st.stream.reconnecting) => {
                    live_renders.push(slot.clone());
                }
                "RecordAction" if !themed_key && obs_st.connected && obs_st.record.active && !obs_st.record.paused => {
                    live_renders.push(slot.clone());
                }
                "RecordPauseAction" if !themed_key && obs_st.connected && obs_st.record.paused => {
                    live_renders.push(slot.clone());
                }
                "VirtualCamAction" if !themed_key && obs_st.connected && obs_st.virtualcam_active => {
                    live_renders.push(slot.clone());
                }
                _ => {}
            }
        }

        for slot in hold_fires {
            self.execute_hold_action(&slot, emitter);
        }

        // Deduplicate and emit smooth live frames over Ballista's volatile SetFrame fast-path!
        let mut seen = HashSet::new();
        for slot in live_renders {
            if seen.insert(slot.clone()) {
                self.render_and_emit_slot(&slot, emitter, false);
            }
        }
    }

    fn apply_rename(&mut self, kind: RenameKind, old_name: &str, new_name: &str, emitter: &HostEmitter) {
        let mut touched = Vec::new();
        for (slot, inst) in self.slots.iter_mut() {
            let stem = action_stem(&inst.action_id);
            let mut changed = false;
            match (&kind, stem) {
                (RenameKind::Scene, "SceneAction" | "SourceVisibilityAction") => {
                    if inst.get_str("scene", "") == old_name {
                        inst.settings.insert("scene".into(), json!(new_name));
                        changed = true;
                    }
                }
                (RenameKind::Scene, "ScreenshotAction") => {
                    if inst.get_str("target", "") == old_name {
                        inst.settings.insert("target".into(), json!(new_name));
                        changed = true;
                    }
                }
                (RenameKind::Input, "SourceAudioAction" | "MediaControlAction" | "SourceFilterAction") => {
                    if inst.get_str("source", "") == old_name {
                        inst.settings.insert("source".into(), json!(new_name));
                        changed = true;
                    }
                }
                (RenameKind::Input, "ScreenshotAction") => {
                    if inst.get_str("target", "") == old_name {
                        inst.settings.insert("target".into(), json!(new_name));
                        changed = true;
                    }
                }
                (RenameKind::Filter { source_name }, "SourceFilterAction") => {
                    if inst.get_str("source", "") == *source_name && inst.get_str("filter", "") == old_name {
                        inst.settings.insert("filter".into(), json!(new_name));
                        changed = true;
                    }
                }
                _ => {}
            }
            if changed {
                emitter.set_settings(slot, inst.settings.clone());
                touched.push(slot.clone());
            }
        }
        for slot in touched {
            self.render_and_emit_slot(&slot, emitter, true);
        }
    }
}

#[tokio::main]
async fn main() {
    let args: Vec<String> = std::env::args().collect();
    if args.len() >= 3 && args[1] == "--generate-assets" {
        if let Err(e) = generate_store_assets(std::path::Path::new(&args[2])) {
            eprintln!("Failed to generate OBS store assets: {e}");
            std::process::exit(1);
        }
        return;
    }

    let data_dir = std::env::var("BALLISTA_DATA_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/ballista-obs-data"));
    let cache_dir = std::env::var("BALLISTA_CACHE_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|_| PathBuf::from("/tmp/ballista-obs-cache"));

    let config = load_config(&data_dir);
    let (obs_tx, mut obs_rx) = mpsc::unbounded_channel::<ObsNotification>();
    let obs = ObsClient::start(config.clone(), obs_tx);

    let accent_hex = std::env::var("BALLISTA_ACCENT_COLOR")
        .ok()
        .filter(|s| parse_hex_rgba(s).is_some())
        .unwrap_or_else(|| "#9146ff".to_string());
    let accent_rgba = parse_hex_rgba(&accent_hex).unwrap_or([145, 70, 255, 255]);

    let emitter = HostEmitter::new();
    let state = Arc::new(Mutex::new(PluginState {
        plugin_dir: None,
        data_dir,
        cache_dir,
        config,
        obs,
        slots: HashMap::new(),
        pulse_phase: 0.0,
        was_recording: false,
        ballista_accent_hex: accent_hex,
        ballista_accent: accent_rgba,
        active_theme: None,
        active_theme_id: None,
        available_themes: Vec::new(),
        theme_started: Instant::now(),
    }));

    // Background OBS notification dispatcher
    {
        let st_n = state.clone();
        let em_n = emitter.clone();
        tokio::spawn(async move {
            while let Some(note) = obs_rx.recv().await {
                let mut st = st_n.lock().await;
                match note {
                    ObsNotification::ConnectionChanged(_) => {
                        // Refresh persisted resting PNGs & reset cached theme frames on OBS connect/disconnect
                        // so both GUI and hardware snap immediately to live or OFFLINE state.
                        for inst in st.slots.values_mut() {
                            inst.last_theme_frame = None;
                            inst.resting_sent = false;
                            inst.last_static_sig.clear();
                        }
                        st.render_all_slots(&em_n, true);
                        st.emit_all_config_rows(&em_n);
                    }
                    ObsNotification::ListsChanged => {
                        st.emit_all_config_rows(&em_n);
                        st.render_all_slots(&em_n, false);
                    }
                    ObsNotification::StateChanged => {
                        st.render_all_slots(&em_n, false);
                    }
                    ObsNotification::Renamed { kind, old_name, new_name } => {
                        st.apply_rename(kind, &old_name, &new_name, &em_n);
                        st.emit_all_config_rows(&em_n);
                    }
                    ObsNotification::ReplaySaved => {
                        for inst in st.slots.values_mut() {
                            if action_stem(&inst.action_id) == "ReplayBufferAction" {
                                inst.effect_flash = 1.0;
                            }
                        }
                    }
                    ObsNotification::TransitionTriggered => {
                        for inst in st.slots.values_mut() {
                            if action_stem(&inst.action_id) == "StudioTransitionAction" {
                                inst.effect_flash = 1.0;
                            }
                        }
                    }
                }
            }
        });
    }

    // Dedicated adaptive 30 FPS showcase animation loop
    {
        let st_a = state.clone();
        let em_a = emitter.clone();
        tokio::spawn(async move {
            let mut last = Instant::now();
            loop {
                let target_fps = {
                    let st = st_a.lock().await;
                    let active_vu_count = st
                        .slots
                        .iter()
                        .filter(|(slot, s)| is_dial_slot(slot) && action_stem(&s.action_id) == "SourceAudioAction")
                        .count();
                    let cfg_fps = st.config.vu_fps.clamp(12, 30);
                    // Gracefully scale FPS when 6+ simultaneous live VU keys share one page
                    if active_vu_count >= 8 {
                        cfg_fps.min(20)
                    } else if active_vu_count >= 5 {
                        cfg_fps.min(24)
                    } else {
                        cfg_fps
                    }
                };
                let frame_dur = Duration::from_millis((1000 / target_fps.max(1)) as u64);
                tokio::time::sleep(frame_dur).await;
                let now = Instant::now();
                let dt = now.duration_since(last).as_secs_f32();
                last = now;
                let mut st = st_a.lock().await;
                st.animation_tick(dt, &em_a);
            }
        });
    }

    // Main JSONL stdin command loop
    let stdin = tokio::io::stdin();
    let mut lines = BufReader::new(stdin).lines();
    while let Ok(Some(line)) = lines.next_line().await {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        let Ok(cmd) = serde_json::from_str::<BridgeCommand>(trimmed) else {
            continue;
        };

        let mut st = state.lock().await;
        match cmd.cmd.as_str() {
            "init_plugin" => {
                if let Some(ref p) = cmd.plugin_path {
                    if !p.is_empty() {
                        st.plugin_dir = Some(PathBuf::from(p));
                    }
                }
                let actions = PluginState::build_action_metas(st.plugin_dir.as_deref());
                emitter.emit(&BridgeEvent::PluginInitialized {
                    plugin_id: PLUGIN_ID.to_string(),
                    plugin_name: PLUGIN_NAME.to_string(),
                    has_settings: true,
                    selector_icon_path: String::new(),
                    selector_icon_name: "video-display-symbolic".to_string(),
                    actions,
                });
                emitter.emit(&BridgeEvent::PluginSettingsRows {
                    plugin_id: PLUGIN_ID.to_string(),
                    rows: st.build_plugin_settings_rows(),
                });
            }

            "create_action" => {
                if let (Some(slot), Some(action_id)) = (cmd.slot.clone(), cmd.action_id.clone()) {
                    let settings = cmd.settings.unwrap_or_default();
                    let inst = SlotInstance::new(action_id, settings);
                    st.slots.insert(slot.clone(), inst);
                    st.sync_obs_subscriptions();
                    let rows = st.build_action_config_rows(&slot, &st.slots[&slot]);
                    emitter.emit(&BridgeEvent::ActionConfigRows {
                        slot: slot.clone(),
                        rows,
                    });
                    st.render_and_emit_slot(&slot, &emitter, true);
                }
            }

            "destroy_action" => {
                if let Some(slot) = cmd.slot.as_deref() {
                    st.slots.remove(slot);
                    st.sync_obs_subscriptions();
                }
            }

            "clear_all_actions" => {
                st.slots.clear();
                st.sync_obs_subscriptions();
            }

            "clear_device_actions" => {
                if let Some(dkey) = cmd.slot.as_deref() {
                    let prefix = format!("{dkey}::");
                    st.slots.retain(|k, _| !k.starts_with(&prefix));
                    st.sync_obs_subscriptions();
                }
            }

            "update_action_settings" => {
                if let (Some(slot), Some(settings)) = (cmd.slot.as_deref(), cmd.settings) {
                    if let Some(inst) = st.slots.get_mut(slot) {
                        inst.settings = settings;
                    }
                    st.sync_obs_subscriptions();
                    st.render_and_emit_slot(slot, &emitter, true);
                }
            }

            "get_action_config_rows" => {
                if let Some(slot) = cmd.slot.as_deref() {
                    if let Some(inst) = st.slots.get(slot) {
                        let rows = st.build_action_config_rows(slot, inst);
                        emitter.emit(&BridgeEvent::ActionConfigRows {
                            slot: slot.to_string(),
                            rows,
                        });
                    }
                }
            }

            "set_action_config_row" => {
                st.apply_config_change(&cmd, &emitter);
            }

            "get_plugin_settings_rows" => {
                emitter.emit(&BridgeEvent::PluginSettingsRows {
                    plugin_id: PLUGIN_ID.to_string(),
                    rows: st.build_plugin_settings_rows(),
                });
            }

            "set_plugin_settings_row" => {
                if let Some(idx) = cmd.index {
                    match idx {
                        0 => {
                            if let Some(t) = cmd.text {
                                st.config.host = t.trim().to_string();
                            }
                        }
                        1 => {
                            if let Some(v) = cmd.value {
                                st.config.port = (v.round() as u32).clamp(1, 65535) as u16;
                            }
                        }
                        2 => {
                            if let Some(t) = cmd.text {
                                st.config.password = t;
                            }
                        }
                        3 => {
                            if let Some(sel) = cmd.selected {
                                st.config.vu_fps = match sel {
                                    1 => 24,
                                    2 => 15,
                                    _ => 30,
                                };
                            }
                        }
                        4 => {
                            if let Some(t) = cmd.text {
                                st.config.screenshot_dir = t.trim().to_string();
                            }
                        }
                        5 => {
                            if let Some(sel) = cmd.selected {
                                if sel == 0 {
                                    st.active_theme = None;
                                    st.active_theme_id = None;
                                    emitter.emit(&BridgeEvent::SelectIconTheme {
                                        plugin_id: PLUGIN_ID.to_string(),
                                        pack_id: String::new(),
                                    });
                                } else if let Some(pack) = st.available_themes.get(sel - 1).cloned() {
                                    let loaded = ObsIconTheme::load(Path::new(&pack.dir));
                                    st.active_theme = loaded;
                                    st.active_theme_id = Some(pack.id.clone());
                                    st.theme_started = Instant::now();
                                    emitter.emit(&BridgeEvent::SelectIconTheme {
                                        plugin_id: PLUGIN_ID.to_string(),
                                        pack_id: pack.id,
                                    });
                                }
                                for inst in st.slots.values_mut() {
                                    inst.resting_sent = false;
                                    inst.last_static_sig.clear();
                                    inst.last_theme_frame = None;
                                }
                                st.render_all_slots(&emitter, true);
                            }
                        }
                        _ => {}
                    }
                    if idx != 5 {
                        save_config(&st.data_dir, &st.config);
                        st.obs.update_config(st.config.clone(), idx <= 2);
                    }
                    emitter.emit(&BridgeEvent::PluginSettingsRows {
                        plugin_id: PLUGIN_ID.to_string(),
                        rows: st.build_plugin_settings_rows(),
                    });
                }
            }

            "trigger_plugin_settings_button" => {
                if cmd.index == Some(6) {
                    save_config(&st.data_dir, &st.config);
                    st.obs.update_config(st.config.clone(), true);
                    st.obs.reconnect_now();
                    emitter.emit(&BridgeEvent::PluginSettingsRows {
                        plugin_id: PLUGIN_ID.to_string(),
                        rows: st.build_plugin_settings_rows(),
                    });
                }
            }

            "set_icon_theme" => {
                if let Some(avail) = cmd.available_packs {
                    st.available_themes = avail
                        .into_iter()
                        .filter_map(|v| serde_json::from_value::<AvailableThemePack>(v).ok())
                        .collect();
                }
                let next_id = cmd.pack_id.filter(|s| !s.trim().is_empty());
                let next_dir = cmd.pack_dir.filter(|s| !s.trim().is_empty());
                if let (Some(pid), Some(pdir)) = (next_id, next_dir) {
                    st.active_theme = ObsIconTheme::load(Path::new(&pdir));
                    st.active_theme_id = if st.active_theme.is_some() { Some(pid) } else { None };
                    st.theme_started = Instant::now();
                } else {
                    st.active_theme = None;
                    st.active_theme_id = None;
                }
                for inst in st.slots.values_mut() {
                    inst.resting_sent = false;
                    inst.last_static_sig.clear();
                    inst.last_theme_frame = None;
                }
                st.render_all_slots(&emitter, true);
                emitter.emit(&BridgeEvent::PluginSettingsRows {
                    plugin_id: PLUGIN_ID.to_string(),
                    rows: st.build_plugin_settings_rows(),
                });
            }

            "key_event" => {
                if let Some(slot) = cmd.slot.as_deref() {
                    let is_down = cmd.event.as_deref() == Some("down");
                    st.handle_key_event(slot, is_down, &emitter);
                }
            }

            "dial_event" => {
                if let Some(slot) = cmd.slot.as_deref() {
                    let ev = cmd.event.as_deref().unwrap_or("");
                    let delta = cmd.delta.unwrap_or(0);
                    st.handle_dial_event(slot, ev, delta, cmd.norm_x, cmd.norm_y, &emitter);
                }
            }

            "theme_changed" => {
                if let Some(ref hex) = cmd.color {
                    if let Some(rgba) = parse_hex_rgba(hex) {
                        st.ballista_accent_hex = hex.clone();
                        st.ballista_accent = rgba;
                        st.render_all_slots(&emitter, true);
                    }
                }
            }

            "refresh_slot" => {
                if let Some(slot) = cmd.slot.as_deref() {
                    if let Some(m) = st.slots.get_mut(slot) {
                        m.resting_sent = false;
                        m.last_static_sig.clear();
                        m.last_emitted_state = None;
                    }
                    st.render_and_emit_slot(slot, &emitter, true);
                }
            }

            "shutdown" => {
                break;
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::dbfs::RawMeterSample;
    use crate::protocol::pixmap_to_png;

    #[test]
    fn all_15_actions_use_symbolic_sidebar_icons_and_state_metadata() {
        let metas = PluginState::build_action_metas(Some(Path::new(env!("CARGO_MANIFEST_DIR"))));
        assert_eq!(metas.len(), 15);
        let mut two_state_count = 0usize;
        for m in &metas {
            if !m.icon_path.is_empty() {
                assert!(
                    m.icon_path.ends_with("-symbolic.svg"),
                    "Action {} icon_path must be a monochrome -symbolic.svg (got '{}')",
                    m.action_id,
                    m.icon_path
                );
                assert!(Path::new(&m.icon_path).is_file(), "Missing symbolic SVG: {}", m.icon_path);
            }
            assert!(
                m.icon_name.ends_with("-symbolic"),
                "Action {} must have a Freedesktop -symbolic icon_name (got '{}')",
                m.action_id,
                m.icon_name
            );
            if m.states.len() == 2 {
                two_state_count += 1;
            }
        }
        assert_eq!(two_state_count, 12, "Expected exactly 12 two-state OBS actions");
    }

    #[test]
    fn audio_mute_key_and_both_dial_vu_styles_render_transparent_compact_pngs() {
        let mut anim = AudioAnimState::default();
        let sample = RawMeterSample {
            post_l: 0.72,
            post_r: 0.65,
            mag_l: 0.55,
            mag_r: 0.50,
            pre_l: 0.80,
            pre_r: 0.75,
            is_stereo: true,
            updated_ms: 100,
        };
        for step in 0..8 {
            anim.step(Some(sample), 100 + step * 33, false, 0.82, 0.033);
        }
        assert!(anim.left.level > 0.5);
        assert!(anim.left.peak >= anim.left.level);

        for muted in [false, true] {
            let key_params = AudioRenderParams {
                connected: true,
                source_name: "Wave XLR",
                input_kind: "pulse_input_capture",
                volume_db: -4.2,
                muted,
                monitor_type: "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT",
                key_mode: "toggle",
                style: VuStyle::SmoothBars,
                show_muted_ghost: false,
                anim,
                pulse_phase: 0.0,
                theme_style: None,
            };
            let pm = render_audio_key(&key_params);
            // Bottom edge is always 100% transparent so custom key bg_color shows seamlessly
            let bot_idx = (143 * 144) * 4;
            assert_eq!(&pm.data()[bot_idx..bot_idx + 4], &[0, 0, 0, 0]);
            if !muted {
                assert_eq!(&pm.data()[0..4], &[0, 0, 0, 0]);
            } else {
                // Muted key has a translucent red top accent wash (not opaque!)
                assert!(pm.data()[0] > 20, "Muted key should have subtle red top wash");
                assert!(pm.data()[3] > 20 && pm.data()[3] < 120, "Wash must stay translucent");
            }
            let png = pixmap_to_png(&pm).expect("key png encode");
            assert!(png.len() > 400 && png.len() < 20_000, "key png={}B", png.len());
            let decoded = image::load_from_memory(&png).expect("decode png").to_rgba8();
            assert_eq!(decoded.get_pixel(0, 143).0[3], 0, "Decoded PNG must preserve alpha=0");
        }

        for style in [VuStyle::SmoothBars, VuStyle::LedConsole] {
            let dial_params = AudioRenderParams {
                connected: true,
                source_name: "Wave XLR",
                input_kind: "pulse_input_capture",
                volume_db: -4.2,
                muted: false,
                monitor_type: "OBS_MONITORING_TYPE_MONITOR_ONLY",
                key_mode: "toggle",
                style,
                show_muted_ghost: true,
                anim,
                pulse_phase: 0.9,
                theme_style: None,
            };
            let dial_pm = render_audio_dial(&dial_params);
            // Corner pixel is fully transparent so Touch Strip wallpapers show behind the mixer
            assert_eq!(&dial_pm.data()[0..4], &[0, 0, 0, 0]);
            let dial_png = pixmap_to_png(&dial_pm).expect("dial png");
            assert!(dial_png.len() > 500 && dial_png.len() < 20_000, "dial png={}B", dial_png.len());
            let decoded = image::load_from_memory(&dial_png).expect("decode dial png").to_rgba8();
            assert_eq!(decoded.get_pixel(0, 0).0[3], 0, "Dial PNG corner must stay transparent");
        }

        // Verify silent decay settles cleanly to 0 FPS idle
        for step in 0..160 {
            anim.step(None, 2000 + step * 33, false, 0.82, 0.033);
        }
        assert!(!anim.is_animating(), "Idle silent VU meter must settle to 0 FPS");
    }

    #[test]
    fn all_broadcast_action_renderers_produce_valid_transparent_frames() {
        let mut st = ObsState::default();
        st.connected = true;
        st.scenes = vec!["Main".into(), "Gaming".into()];
        st.program_scene = "Main".into();
        st.preview_scene = "Gaming".into();
        st.studio_mode = true;
        st.stream.active = true;
        st.stream.duration_ms = 3_723_000;
        st.stream.bitrate_kbps = 6200.0;
        st.record.active = true;
        st.stats.active_fps = 60.0;
        st.stats.cpu_usage = 14.2;
        st.stats.fps_history.extend([59.8, 60.0, 59.9, 60.0]);

        let accent = [145, 70, 255, 255];
        let frames = vec![
            render_scene_key(true, "Main", true, true, false, accent, 0.3),
            render_scene_dial(&st, 0, accent, None),
            render_source_visibility_key(true, "Facecam", "Main", true),
            render_stream_key(true, true, false, 120_000, 6000.0, 1.0, 0.4),
            render_record_key(true, true, false, 95_000, 0.8, 0.0),
            render_record_pause_key(true, true, true, 1.1),
            render_chapter_marker_key(true, true, "Highlight", 3, 0.6),
            render_replay_key(true, true, "smart", 0.8, 0.0),
            render_virtualcam_key(true, true, 0.5, 0.0),
            render_studio_transition_key(true, "trigger", true, "Fade", "Fade", 300, 0.2),
            render_studio_transition_dial(&st, None),
            render_media_key(true, "Intro.mp4", "OBS_MEDIA_STATE_PLAYING", 12_000, 30_000, "down"),
            render_media_dial(true, "Intro.mp4", "OBS_MEDIA_STATE_PLAYING", 12_000, 30_000, None),
            render_filter_key(true, "Wave XLR", "Noise Suppression", true),
            render_filter_dial(true, "Gain", "db", 3.5, true, None),
            render_screenshot_key(true, "Main", 0.0),
            render_collection_profile_key(true, "collection", "Streaming", true),
            render_stats_key(&st, 0, 0, true, accent, None),
            render_stats_key(&st, 0, 1, true, accent, None),
            render_stats_key(&st, 0, 2, true, accent, None),
            render_stats_dial(&st, 1, 0, true, accent, None),
            render_stats_dial(&st, 1, 1, true, accent, None),
            render_stats_dial(&st, 1, 2, false, accent, None),
        ];
        for (i, pm) in frames.iter().enumerate() {
            let bot_left = ((pm.height() - 1) * pm.width()) as usize * 4;
            assert_eq!(
                pm.data()[bot_left + 3],
                0,
                "Frame {i} bottom-left corner must be transparent (alpha=0)"
            );
            let png = pixmap_to_png(pm).expect("frame png");
            assert!(png.len() > 300 && png.len() < 25_000, "Frame {i} unexpected PNG size: {}B", png.len());
        }
    }
}
