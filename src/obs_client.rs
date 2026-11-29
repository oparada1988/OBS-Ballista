use crate::dbfs::{db_to_mul, mul_to_db, RawMeterSample};
use crate::protocol::encode_base64;
use futures_util::{SinkExt, StreamExt};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::collections::{BTreeMap, HashMap, HashSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};
use std::time::{Duration, Instant};
use tokio::sync::{mpsc, oneshot, Notify};
use tokio_tungstenite::tungstenite::Message;

/// Event subscription bitmask constants per obs-websocket v5 protocol.
const SUB_ALL_NON_HIGH_VOLUME: u64 =
    (1 << 0) | (1 << 1) | (1 << 2) | (1 << 3) | (1 << 4) | (1 << 5) | (1 << 6) | (1 << 7) | (1 << 8) | (1 << 10);
const SUB_INPUT_VOLUME_METERS: u64 = 1 << 16;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ObsConfig {
    #[serde(default = "default_host")]
    pub host: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default)]
    pub password: String,
    #[serde(default = "default_fps")]
    pub vu_fps: u32,
    #[serde(default = "default_screenshot_dir")]
    pub screenshot_dir: String,
}

fn default_host() -> String {
    "127.0.0.1".to_string()
}
fn default_port() -> u16 {
    4455
}
fn default_fps() -> u32 {
    30
}
fn default_screenshot_dir() -> String {
    std::env::var("HOME")
        .map(|h| format!("{h}/Pictures"))
        .unwrap_or_else(|_| "/tmp".to_string())
}

impl Default for ObsConfig {
    fn default() -> Self {
        Self {
            host: default_host(),
            port: default_port(),
            password: String::new(),
            vu_fps: default_fps(),
            screenshot_dir: default_screenshot_dir(),
        }
    }
}

pub fn load_config(data_dir: &Path) -> ObsConfig {
    let p = data_dir.join("config.json");
    fs::read_to_string(&p)
        .ok()
        .and_then(|s| serde_json::from_str::<ObsConfig>(&s).ok())
        .unwrap_or_default()
}

pub fn save_config(data_dir: &Path, cfg: &ObsConfig) {
    let _ = fs::create_dir_all(data_dir);
    let p = data_dir.join("config.json");
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        let _ = fs::write(p, json);
    }
}

#[derive(Debug, Clone, Default)]
pub struct ObsInput {
    pub name: String,
    pub kind: String,
    pub has_audio: bool,
    pub volume_db: f64,
    pub volume_mul: f64,
    pub muted: bool,
    /// OBS_MONITORING_TYPE_NONE | OBS_MONITORING_TYPE_MONITOR_ONLY | OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT
    pub monitor_type: String,
    pub balance: f64,
    pub sync_offset_ms: i64,
    pub is_media: bool,
    pub media_state: String,
    pub media_cursor_ms: i64,
    pub media_duration_ms: i64,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ObsSceneItem {
    /// Scene or Group name that directly owns `scene_item_id`.
    pub container_name: String,
    pub scene_item_id: i64,
    pub source_name: String,
    /// Friendly display label (e.g. `"Source"` or `"Group / Source"`).
    pub display_name: String,
    pub enabled: bool,
    pub is_group: bool,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct ObsFilter {
    pub name: String,
    pub kind: String,
    pub enabled: bool,
    /// Cached numeric parameters discovered in filter settings (for Dial control!).
    pub numeric_params: BTreeMap<String, f64>,
}

#[derive(Debug, Clone, Default)]
pub struct StreamState {
    pub active: bool,
    pub reconnecting: bool,
    pub duration_ms: u64,
    pub bytes: u64,
    pub skipped_frames: u64,
    pub total_frames: u64,
    pub bitrate_kbps: f64,
}

#[derive(Debug, Clone, Default)]
pub struct RecordState {
    pub active: bool,
    pub paused: bool,
    pub duration_ms: u64,
}

#[derive(Debug, Clone)]
pub struct ObsStats {
    pub active_fps: f64,
    pub cpu_usage: f64,
    pub memory_mb: f64,
    pub avg_frame_time_ms: f64,
    pub render_skipped: u64,
    pub render_total: u64,
    pub output_skipped: u64,
    pub output_total: u64,
    pub bitrate_kbps: f64,
    pub fps_history: VecDeque<f32>,
    pub cpu_history: VecDeque<f32>,
    pub bitrate_history: VecDeque<f32>,
    pub dropped_history: VecDeque<f32>,
}

impl Default for ObsStats {
    fn default() -> Self {
        Self {
            active_fps: 0.0,
            cpu_usage: 0.0,
            memory_mb: 0.0,
            avg_frame_time_ms: 0.0,
            render_skipped: 0,
            render_total: 0,
            output_skipped: 0,
            output_total: 0,
            bitrate_kbps: 0.0,
            fps_history: VecDeque::with_capacity(64),
            cpu_history: VecDeque::with_capacity(64),
            bitrate_history: VecDeque::with_capacity(64),
            dropped_history: VecDeque::with_capacity(64),
        }
    }
}

fn push_hist(q: &mut VecDeque<f32>, val: f32) {
    if q.len() >= 64 {
        q.pop_front();
    }
    q.push_back(val);
}

#[derive(Debug, Clone)]
pub struct SceneThumb {
    pub width: u32,
    pub height: u32,
    pub rgb: Arc<Vec<u8>>,
}

#[derive(Debug, Clone, Default)]
pub struct ObsState {
    pub connected: bool,
    pub obs_version: String,
    pub ws_version: String,
    pub last_error: String,
    pub scenes: Vec<String>,
    pub program_scene: String,
    pub preview_scene: String,
    pub studio_mode: bool,
    pub scene_collections: Vec<String>,
    pub current_collection: String,
    pub profiles: Vec<String>,
    pub current_profile: String,
    pub transitions: Vec<String>,
    pub current_transition: String,
    pub transition_duration_ms: i64,
    pub inputs: BTreeMap<String, ObsInput>,
    /// Scene items keyed by top-level scene name (flattened to include nested group items).
    pub scene_items: HashMap<String, Vec<ObsSceneItem>>,
    /// Filters keyed by source or scene name.
    pub filters: HashMap<String, Vec<ObsFilter>>,
    pub stream: StreamState,
    pub record: RecordState,
    pub replay_active: bool,
    pub virtualcam_active: bool,
    pub stats: ObsStats,
    pub scene_thumbnails: HashMap<String, SceneThumb>,
}

impl ObsState {
    pub fn audio_input_names(&self) -> Vec<String> {
        self.inputs
            .values()
            .filter(|i| i.has_audio)
            .map(|i| i.name.clone())
            .collect()
    }

    pub fn media_input_names(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .inputs
            .values()
            .filter(|i| i.is_media)
            .map(|i| i.name.clone())
            .collect();
        if names.is_empty() {
            names = self.inputs.keys().cloned().collect();
        }
        names
    }

    pub fn all_filter_targets(&self) -> Vec<String> {
        let mut set: Vec<String> = self.inputs.keys().cloned().collect();
        for s in &self.scenes {
            if !set.contains(s) {
                set.push(s.clone());
            }
        }
        set.sort_by(|a, b| a.to_lowercase().cmp(&b.to_lowercase()));
        set
    }

    pub fn dropped_percent(&self) -> f64 {
        let total = self.stream.total_frames.max(self.stats.output_total);
        let skipped = self.stream.skipped_frames.max(self.stats.output_skipped);
        if total == 0 {
            0.0
        } else {
            (skipped as f64 / total as f64) * 100.0
        }
    }
}

#[derive(Debug, Clone)]
pub enum RenameKind {
    Scene,
    Input,
    Filter { source_name: String },
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub enum ObsNotification {
    ConnectionChanged(bool),
    StateChanged,
    ListsChanged,
    Renamed {
        kind: RenameKind,
        old_name: String,
        new_name: String,
    },
    ReplaySaved,
    TransitionTriggered,
}

struct PendingRpc {
    request_type: String,
    request_data: Option<Value>,
    reply: oneshot::Sender<Result<Value, String>>,
}

enum ClientCmd {
    Rpc(PendingRpc),
    Reidentify(bool),
    Reconnect,
}

#[derive(Clone)]
pub struct ObsClient {
    pub state: Arc<RwLock<ObsState>>,
    pub meters: Arc<Mutex<HashMap<String, RawMeterSample>>>,
    pub config: Arc<RwLock<ObsConfig>>,
    cmd_tx: mpsc::UnboundedSender<ClientCmd>,
    meters_wanted: Arc<AtomicBool>,
    watched_thumb_scenes: Arc<Mutex<HashSet<String>>>,
    watched_media_inputs: Arc<Mutex<HashSet<String>>>,
    started_at: Instant,
    reconnect_notify: Arc<Notify>,
}

impl ObsClient {
    pub fn start(
        initial_config: ObsConfig,
        notify_tx: mpsc::UnboundedSender<ObsNotification>,
    ) -> Self {
        let state = Arc::new(RwLock::new(ObsState::default()));
        let meters = Arc::new(Mutex::new(HashMap::new()));
        let config = Arc::new(RwLock::new(initial_config));
        let (cmd_tx, cmd_rx) = mpsc::unbounded_channel();
        let meters_wanted = Arc::new(AtomicBool::new(false));
        let watched_thumb_scenes = Arc::new(Mutex::new(HashSet::new()));
        let watched_media_inputs = Arc::new(Mutex::new(HashSet::new()));
        let started_at = Instant::now();
        let reconnect_notify = Arc::new(Notify::new());

        let client = Self {
            state: state.clone(),
            meters: meters.clone(),
            config: config.clone(),
            cmd_tx,
            meters_wanted: meters_wanted.clone(),
            watched_thumb_scenes: watched_thumb_scenes.clone(),
            watched_media_inputs: watched_media_inputs.clone(),
            started_at,
            reconnect_notify: reconnect_notify.clone(),
        };

        let runner = client.clone();
        tokio::spawn(async move {
            runner.connection_loop(cmd_rx, notify_tx).await;
        });

        client
    }

    pub fn now_ms(&self) -> u64 {
        self.started_at.elapsed().as_millis() as u64
    }

    pub fn update_config(&self, cfg: ObsConfig, trigger_reconnect: bool) {
        *self.config.write().unwrap() = cfg;
        if trigger_reconnect {
            let _ = self.cmd_tx.send(ClientCmd::Reconnect);
            self.reconnect_notify.notify_one();
        }
    }

    pub fn reconnect_now(&self) {
        let _ = self.cmd_tx.send(ClientCmd::Reconnect);
        self.reconnect_notify.notify_one();
    }

    pub fn set_meters_wanted(&self, wanted: bool) {
        let prev = self.meters_wanted.swap(wanted, Ordering::SeqCst);
        if prev != wanted {
            let _ = self.cmd_tx.send(ClientCmd::Reidentify(wanted));
        }
    }

    pub fn set_watched_scenes_and_media(
        &self,
        thumb_scenes: HashSet<String>,
        media_inputs: HashSet<String>,
    ) {
        *self.watched_thumb_scenes.lock().unwrap() = thumb_scenes;
        *self.watched_media_inputs.lock().unwrap() = media_inputs;
    }

    pub async fn request(
        &self,
        request_type: &str,
        request_data: Option<Value>,
    ) -> Result<Value, String> {
        let (tx, rx) = oneshot::channel();
        self.cmd_tx
            .send(ClientCmd::Rpc(PendingRpc {
                request_type: request_type.to_string(),
                request_data,
                reply: tx,
            }))
            .map_err(|_| "OBS client task unavailable".to_string())?;
        match tokio::time::timeout(Duration::from_secs(5), rx).await {
            Ok(Ok(res)) => res,
            Ok(Err(_)) => Err("OBS request cancelled".to_string()),
            Err(_) => Err(format!("OBS request '{request_type}' timed out")),
        }
    }

    pub fn fire_and_forget(&self, request_type: impl Into<String>, request_data: Option<Value>) {
        let client = self.clone();
        let req = request_type.into();
        tokio::spawn(async move {
            let _ = client.request(&req, request_data).await;
        });
    }

    async fn connection_loop(
        self,
        mut cmd_rx: mpsc::UnboundedReceiver<ClientCmd>,
        notify_tx: mpsc::UnboundedSender<ObsNotification>,
    ) {
        let mut backoff_secs = 1u64;
        let req_counter = Arc::new(AtomicU64::new(1));

        loop {
            let cfg = self.config.read().unwrap().clone();
            let host = if cfg.host.trim().is_empty() {
                "127.0.0.1".to_string()
            } else {
                cfg.host.trim().to_string()
            };
            let url = format!("ws://{}:{}", host, cfg.port);

            let connect_res = tokio::time::timeout(
                Duration::from_secs(4),
                tokio_tungstenite::connect_async(&url),
            )
            .await;

            let ws_stream = match connect_res {
                Ok(Ok((stream, _))) => {
                    backoff_secs = 1;
                    stream
                }
                Ok(Err(e)) => {
                    {
                        let mut st = self.state.write().unwrap();
                        st.connected = false;
                        st.last_error = format!("Cannot reach OBS at {url} ({e})");
                    }
                    let _ = notify_tx.send(ObsNotification::ConnectionChanged(false));
                    // Drain any queued RPCs with offline error while waiting for retry
                    let sleep = tokio::time::sleep(Duration::from_secs(backoff_secs));
                    tokio::pin!(sleep);
                    loop {
                        tokio::select! {
                            _ = &mut sleep => break,
                            _ = self.reconnect_notify.notified() => { backoff_secs = 1; break; }
                            Some(cmd) = cmd_rx.recv() => {
                                match cmd {
                                    ClientCmd::Rpc(p) => { let _ = p.reply.send(Err("OBS not connected".into())); }
                                    ClientCmd::Reconnect => { backoff_secs = 1; break; }
                                    ClientCmd::Reidentify(_) => {}
                                }
                            }
                        }
                    }
                    backoff_secs = (backoff_secs + 1).min(4);
                    continue;
                }
                Err(_) => {
                    {
                        let mut st = self.state.write().unwrap();
                        st.connected = false;
                        st.last_error = format!("Timed out connecting to {url}");
                    }
                    let _ = notify_tx.send(ObsNotification::ConnectionChanged(false));
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(backoff_secs)) => {}
                        _ = self.reconnect_notify.notified() => { backoff_secs = 1; }
                    }
                    backoff_secs = (backoff_secs + 1).min(4);
                    continue;
                }
            };

            let (mut ws_tx, mut ws_rx) = ws_stream.split();

            // Step 1: Expect Hello (op 0)
            let hello = match tokio::time::timeout(Duration::from_secs(4), ws_rx.next()).await {
                Ok(Some(Ok(Message::Text(txt)))) => serde_json::from_str::<Value>(&txt).ok(),
                _ => None,
            };
            let Some(hello_val) = hello else {
                let mut st = self.state.write().unwrap();
                st.last_error = "Invalid OBS WebSocket handshake".into();
                continue;
            };
            if hello_val.get("op").and_then(|v| v.as_u64()) != Some(0) {
                let mut st = self.state.write().unwrap();
                st.last_error = "Unexpected OBS WebSocket opcode (expected Hello)".into();
                continue;
            }

            let d = hello_val.get("d").cloned().unwrap_or(Value::Null);
            let ws_ver = d
                .get("obsWebSocketVersion")
                .and_then(|v| v.as_str())
                .unwrap_or("")
                .to_string();
            let rpc_ver = d.get("rpcVersion").and_then(|v| v.as_u64()).unwrap_or(1);

            let subs = if self.meters_wanted.load(Ordering::SeqCst) {
                SUB_ALL_NON_HIGH_VOLUME | SUB_INPUT_VOLUME_METERS
            } else {
                SUB_ALL_NON_HIGH_VOLUME
            };

            let mut identify_d = json!({
                "rpcVersion": rpc_ver,
                "eventSubscriptions": subs,
            });
            if let Some(auth_obj) = d.get("authentication") {
                if let (Some(challenge), Some(salt)) = (
                    auth_obj.get("challenge").and_then(|v| v.as_str()),
                    auth_obj.get("salt").and_then(|v| v.as_str()),
                ) {
                    let auth_str = compute_obs_auth(&cfg.password, salt, challenge);
                    identify_d["authentication"] = Value::String(auth_str);
                }
            }
            let identify_msg = json!({ "op": 1, "d": identify_d }).to_string();
            if ws_tx.send(Message::Text(identify_msg.into())).await.is_err() {
                continue;
            }

            // Step 2: Expect Identified (op 2)
            let identified = match tokio::time::timeout(Duration::from_secs(4), ws_rx.next()).await {
                Ok(Some(Ok(Message::Text(txt)))) => serde_json::from_str::<Value>(&txt).ok(),
                Ok(Some(Ok(Message::Close(frame)))) => {
                    let reason = frame
                        .map(|f| format!("Auth failed or closed ({}: {})", f.code, f.reason))
                        .unwrap_or_else(|| "OBS closed connection (check password)".into());
                    {
                        let mut st = self.state.write().unwrap();
                        st.connected = false;
                        st.last_error = reason;
                    }
                    let _ = notify_tx.send(ObsNotification::ConnectionChanged(false));
                    tokio::select! {
                        _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                        _ = self.reconnect_notify.notified() => {}
                    }
                    continue;
                }
                _ => None,
            };
            if identified
                .as_ref()
                .and_then(|v| v.get("op"))
                .and_then(|v| v.as_u64())
                != Some(2)
            {
                {
                    let mut st = self.state.write().unwrap();
                    st.connected = false;
                    st.last_error = "OBS WebSocket authentication failed — check password".into();
                }
                let _ = notify_tx.send(ObsNotification::ConnectionChanged(false));
                tokio::select! {
                    _ = tokio::time::sleep(Duration::from_secs(3)) => {}
                    _ = self.reconnect_notify.notified() => {}
                }
                continue;
            }

            // Connected!
            {
                let mut st = self.state.write().unwrap();
                st.connected = true;
                st.ws_version = ws_ver;
                st.last_error.clear();
            }
            let _ = notify_tx.send(ObsNotification::ConnectionChanged(true));

            // Spawn initial full hydration + 1 Hz telemetry poller tied to this connection
            let stop_poller = Arc::new(AtomicBool::new(false));
            {
                let client_h = self.clone();
                let notify_h = notify_tx.clone();
                let stop_h = stop_poller.clone();
                tokio::spawn(async move {
                    client_h.hydrate_all(&notify_h).await;
                    let mut tick = tokio::time::interval(Duration::from_millis(1000));
                    tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
                    let mut thumb_counter = 0u64;
                    while !stop_h.load(Ordering::SeqCst) {
                        tick.tick().await;
                        if stop_h.load(Ordering::SeqCst) {
                            break;
                        }
                        client_h.poll_telemetry(&notify_h, thumb_counter).await;
                        thumb_counter = thumb_counter.wrapping_add(1);
                    }
                });
            }

            let mut inflight: HashMap<String, oneshot::Sender<Result<Value, String>>> =
                HashMap::new();

            // Main WebSocket select loop
            loop {
                tokio::select! {
                    maybe_cmd = cmd_rx.recv() => {
                        let Some(cmd) = maybe_cmd else { break; };
                        match cmd {
                            ClientCmd::Reconnect => {
                                let _ = ws_tx.close().await;
                                break;
                            }
                            ClientCmd::Reidentify(want_meters) => {
                                let subs = if want_meters {
                                    SUB_ALL_NON_HIGH_VOLUME | SUB_INPUT_VOLUME_METERS
                                } else {
                                    SUB_ALL_NON_HIGH_VOLUME
                                };
                                let msg = json!({
                                    "op": 3,
                                    "d": { "eventSubscriptions": subs }
                                }).to_string();
                                if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                                    break;
                                }
                            }
                            ClientCmd::Rpc(pending) => {
                                let id = req_counter.fetch_add(1, Ordering::Relaxed).to_string();
                                let mut d = json!({
                                    "requestType": pending.request_type,
                                    "requestId": id,
                                });
                                if let Some(rd) = pending.request_data {
                                    d["requestData"] = rd;
                                }
                                let msg = json!({ "op": 6, "d": d }).to_string();
                                inflight.insert(id.clone(), pending.reply);
                                if ws_tx.send(Message::Text(msg.into())).await.is_err() {
                                    if let Some(tx) = inflight.remove(&id) {
                                        let _ = tx.send(Err("OBS WebSocket send failed".into()));
                                    }
                                    break;
                                }
                            }
                        }
                    }
                    maybe_msg = ws_rx.next() => {
                        match maybe_msg {
                            Some(Ok(Message::Text(txt))) => {
                                if let Ok(val) = serde_json::from_str::<Value>(&txt) {
                                    let op = val.get("op").and_then(|v| v.as_u64()).unwrap_or(99);
                                    match op {
                                        7 => {
                                            // RequestResponse
                                            if let Some(d) = val.get("d") {
                                                if let Some(rid) = d.get("requestId").and_then(|v| v.as_str()) {
                                                    if let Some(reply) = inflight.remove(rid) {
                                                        let ok = d.pointer("/requestStatus/result")
                                                            .and_then(|v| v.as_bool())
                                                            .unwrap_or(false);
                                                        if ok {
                                                            let data = d.get("responseData").cloned().unwrap_or(Value::Null);
                                                            let _ = reply.send(Ok(data));
                                                        } else {
                                                            let code = d.pointer("/requestStatus/code").and_then(|v| v.as_u64()).unwrap_or(0);
                                                            let comment = d.pointer("/requestStatus/comment").and_then(|v| v.as_str()).unwrap_or("OBS error");
                                                            let _ = reply.send(Err(format!("OBS error {code}: {comment}")));
                                                        }
                                                    }
                                                }
                                            }
                                        }
                                        5 => {
                                            // Event
                                            if let Some(d) = val.get("d") {
                                                let ev_type = d.get("eventType").and_then(|v| v.as_str()).unwrap_or("");
                                                let ev_data = d.get("eventData").unwrap_or(&Value::Null);
                                                self.handle_obs_event(ev_type, ev_data, &notify_tx);
                                            }
                                        }
                                        _ => {}
                                    }
                                }
                            }
                            Some(Ok(Message::Ping(p))) => {
                                let _ = ws_tx.send(Message::Pong(p)).await;
                            }
                            Some(Ok(Message::Close(_))) | Some(Err(_)) | None => {
                                break;
                            }
                            _ => {}
                        }
                    }
                }
            }

            // Cleanup on disconnect
            stop_poller.store(true, Ordering::SeqCst);
            for (_, tx) in inflight.drain() {
                let _ = tx.send(Err("OBS disconnected".into()));
            }
            {
                let mut st = self.state.write().unwrap();
                st.connected = false;
                st.last_error = "Disconnected from OBS — reconnecting...".into();
            }
            self.meters.lock().unwrap().clear();
            let _ = notify_tx.send(ObsNotification::ConnectionChanged(false));

            tokio::select! {
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
                _ = self.reconnect_notify.notified() => {}
            }
        }
    }

    async fn hydrate_all(&self, notify_tx: &mpsc::UnboundedSender<ObsNotification>) {
        // 1. Version
        if let Ok(v) = self.request("GetVersion", None).await {
            let mut st = self.state.write().unwrap();
            st.obs_version = v.get("obsVersion").and_then(|x| x.as_str()).unwrap_or("").into();
            if let Some(ws) = v.get("obsWebSocketVersion").and_then(|x| x.as_str()) {
                st.ws_version = ws.into();
            }
        }

        // 2. Scenes & Studio Mode
        if let Ok(sm) = self.request("GetStudioModeEnabled", None).await {
            let enabled = sm.get("studioModeEnabled").and_then(|x| x.as_bool()).unwrap_or(false);
            self.state.write().unwrap().studio_mode = enabled;
        }
        self.refresh_scenes().await;

        // 3. Scene Collections & Profiles
        if let Ok(c) = self.request("GetSceneCollectionList", None).await {
            let cur = c.get("currentSceneCollectionName").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let list: Vec<String> = c
                .get("sceneCollections")
                .and_then(|x| x.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let mut st = self.state.write().unwrap();
            st.current_collection = cur;
            st.scene_collections = list;
        }
        if let Ok(p) = self.request("GetProfileList", None).await {
            let cur = p.get("currentProfileName").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let list: Vec<String> = p
                .get("profiles")
                .and_then(|x| x.as_array())
                .map(|arr| arr.iter().filter_map(|v| v.as_str().map(String::from)).collect())
                .unwrap_or_default();
            let mut st = self.state.write().unwrap();
            st.current_profile = cur;
            st.profiles = list;
        }

        // 4. Transitions
        if let Ok(t) = self.request("GetSceneTransitionList", None).await {
            let cur = t.get("currentSceneTransitionName").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let list: Vec<String> = t
                .get("transitions")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.get("transitionName").and_then(|n| n.as_str()).map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            let mut st = self.state.write().unwrap();
            st.current_transition = cur;
            st.transitions = list;
        }
        if let Ok(ct) = self.request("GetCurrentSceneTransition", None).await {
            let mut st = self.state.write().unwrap();
            if let Some(n) = ct.get("transitionName").and_then(|x| x.as_str()) {
                st.current_transition = n.to_string();
            }
            st.transition_duration_ms = ct
                .get("transitionDuration")
                .and_then(|x| x.as_i64())
                .unwrap_or(300);
        }

        // 5. Inputs (audio volumes, mutes, monitor types, media)
        self.refresh_inputs().await;

        // 6. Scene items for every scene (including nested groups!)
        let scene_names = self.state.read().unwrap().scenes.clone();
        for s in &scene_names {
            self.refresh_scene_items(s).await;
        }

        // 7. Filters for inputs + scenes
        let targets = self.state.read().unwrap().all_filter_targets();
        for tgt in &targets {
            self.refresh_filters_for(tgt).await;
        }

        // 8. Outputs (Stream, Record, Replay Buffer, Virtual Camera)
        if let Ok(ss) = self.request("GetStreamStatus", None).await {
            let mut st = self.state.write().unwrap();
            st.stream.active = ss.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
            st.stream.reconnecting = ss.get("outputReconnecting").and_then(|v| v.as_bool()).unwrap_or(false);
            st.stream.duration_ms = ss.get("outputDuration").and_then(|v| v.as_u64()).unwrap_or(0);
            st.stream.bytes = ss.get("outputBytes").and_then(|v| v.as_u64()).unwrap_or(0);
            st.stream.skipped_frames = ss.get("outputSkippedFrames").and_then(|v| v.as_u64()).unwrap_or(0);
            st.stream.total_frames = ss.get("outputTotalFrames").and_then(|v| v.as_u64()).unwrap_or(0);
        }
        if let Ok(rs) = self.request("GetRecordStatus", None).await {
            let mut st = self.state.write().unwrap();
            st.record.active = rs.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
            st.record.paused = rs.get("outputPaused").and_then(|v| v.as_bool()).unwrap_or(false);
            st.record.duration_ms = rs.get("outputDuration").and_then(|v| v.as_u64()).unwrap_or(0);
        }
        if let Ok(rb) = self.request("GetReplayBufferStatus", None).await {
            let active = rb.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
            self.state.write().unwrap().replay_active = active;
        }
        if let Ok(vc) = self.request("GetVirtualCamStatus", None).await {
            let active = vc.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
            self.state.write().unwrap().virtualcam_active = active;
        }

        let _ = notify_tx.send(ObsNotification::ListsChanged);
        let _ = notify_tx.send(ObsNotification::StateChanged);
    }

    async fn refresh_scenes(&self) {
        if let Ok(sl) = self.request("GetSceneList", None).await {
            let prog = sl.get("currentProgramSceneName").and_then(|x| x.as_str()).unwrap_or("").to_string();
            let prev = sl.get("currentPreviewSceneName").and_then(|x| x.as_str()).unwrap_or("").to_string();
            // OBS returns scenes bottom-to-top in array; reverse to match OBS UI order
            let mut list: Vec<String> = sl
                .get("scenes")
                .and_then(|x| x.as_array())
                .map(|arr| {
                    arr.iter()
                        .filter_map(|v| v.get("sceneName").and_then(|n| n.as_str()).map(String::from))
                        .collect()
                })
                .unwrap_or_default();
            list.reverse();
            let mut st = self.state.write().unwrap();
            st.scenes = list;
            st.program_scene = prog;
            st.preview_scene = prev;
        }
    }

    async fn refresh_inputs(&self) {
        let Ok(il) = self.request("GetInputList", None).await else {
            return;
        };
        let raw_inputs: Vec<(String, String)> = il
            .get("inputs")
            .and_then(|v| v.as_array())
            .map(|arr| {
                arr.iter()
                    .filter_map(|item| {
                        let name = item.get("inputName")?.as_str()?.to_string();
                        let kind = item.get("inputKind").and_then(|k| k.as_str()).unwrap_or("").to_string();
                        Some((name, kind))
                    })
                    .collect()
            })
            .unwrap_or_default();

        let mut next_map: BTreeMap<String, ObsInput> = BTreeMap::new();
        for (name, kind) in raw_inputs {
            let mut inp = ObsInput {
                name: name.clone(),
                kind: kind.clone(),
                is_media: matches!(
                    kind.as_str(),
                    "ffmpeg_source" | "vlc_source" | "media_source"
                ),
                ..Default::default()
            };

            if let Ok(vol) = self
                .request("GetInputVolume", Some(json!({ "inputName": name })))
                .await
            {
                inp.has_audio = true;
                inp.volume_mul = vol.get("inputVolumeMul").and_then(|v| v.as_f64()).unwrap_or(1.0);
                inp.volume_db = vol
                    .get("inputVolumeDb")
                    .and_then(|v| v.as_f64())
                    .unwrap_or_else(|| mul_to_db(inp.volume_mul));

                if let Ok(m) = self
                    .request("GetInputMute", Some(json!({ "inputName": name })))
                    .await
                {
                    inp.muted = m.get("inputMuted").and_then(|v| v.as_bool()).unwrap_or(false);
                }
                if let Ok(mon) = self
                    .request("GetInputAudioMonitorType", Some(json!({ "inputName": name })))
                    .await
                {
                    inp.monitor_type = mon
                        .get("monitorType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("OBS_MONITORING_TYPE_NONE")
                        .to_string();
                }
                if let Ok(bal) = self
                    .request("GetInputAudioBalance", Some(json!({ "inputName": name })))
                    .await
                {
                    inp.balance = bal.get("inputAudioBalance").and_then(|v| v.as_f64()).unwrap_or(0.5);
                }
                if let Ok(sync) = self
                    .request("GetInputAudioSyncOffset", Some(json!({ "inputName": name })))
                    .await
                {
                    inp.sync_offset_ms = sync
                        .get("inputAudioSyncOffset")
                        .and_then(|v| v.as_i64())
                        .unwrap_or(0);
                }
            }

            if inp.is_media {
                if let Ok(ms) = self
                    .request("GetMediaInputStatus", Some(json!({ "inputName": name })))
                    .await
                {
                    inp.media_state = ms
                        .get("mediaState")
                        .and_then(|v| v.as_str())
                        .unwrap_or("OBS_MEDIA_STATE_NONE")
                        .to_string();
                    inp.media_cursor_ms = ms.get("mediaCursor").and_then(|v| v.as_i64()).unwrap_or(0);
                    inp.media_duration_ms = ms.get("mediaDuration").and_then(|v| v.as_i64()).unwrap_or(0);
                }
            }

            next_map.insert(name, inp);
        }

        self.state.write().unwrap().inputs = next_map;
    }

    pub async fn refresh_scene_items(&self, scene_name: &str) {
        let Ok(res) = self
            .request("GetSceneItemList", Some(json!({ "sceneName": scene_name })))
            .await
        else {
            return;
        };
        let mut items = Vec::new();
        let mut groups = Vec::new();
        if let Some(arr) = res.get("sceneItems").and_then(|v| v.as_array()) {
            for item in arr.iter().rev() {
                let Some(id) = item.get("sceneItemId").and_then(|v| v.as_i64()) else {
                    continue;
                };
                let Some(src) = item.get("sourceName").and_then(|v| v.as_str()) else {
                    continue;
                };
                let enabled = item.get("sceneItemEnabled").and_then(|v| v.as_bool()).unwrap_or(true);
                let is_group = item.get("isGroup").and_then(|v| v.as_bool()).unwrap_or(false);
                items.push(ObsSceneItem {
                    container_name: scene_name.to_string(),
                    scene_item_id: id,
                    source_name: src.to_string(),
                    display_name: src.to_string(),
                    enabled,
                    is_group,
                });
                if is_group {
                    groups.push(src.to_string());
                }
            }
        }
        // Also discover nested items inside OBS Groups!
        for grp in groups {
            if let Ok(gres) = self
                .request("GetGroupSceneItemList", Some(json!({ "sceneName": grp })))
                .await
            {
                if let Some(arr) = gres.get("sceneItems").and_then(|v| v.as_array()) {
                    for item in arr.iter().rev() {
                        let Some(id) = item.get("sceneItemId").and_then(|v| v.as_i64()) else {
                            continue;
                        };
                        let Some(src) = item.get("sourceName").and_then(|v| v.as_str()) else {
                            continue;
                        };
                        let enabled = item.get("sceneItemEnabled").and_then(|v| v.as_bool()).unwrap_or(true);
                        items.push(ObsSceneItem {
                            container_name: grp.clone(),
                            scene_item_id: id,
                            source_name: src.to_string(),
                            display_name: format!("{grp} / {src}"),
                            enabled,
                            is_group: false,
                        });
                    }
                }
            }
        }
        self.state
            .write()
            .unwrap()
            .scene_items
            .insert(scene_name.to_string(), items);
    }

    pub async fn refresh_filters_for(&self, source_name: &str) {
        let Ok(res) = self
            .request("GetSourceFilterList", Some(json!({ "sourceName": source_name })))
            .await
        else {
            return;
        };
        let mut list = Vec::new();
        if let Some(arr) = res.get("filters").and_then(|v| v.as_array()) {
            for f in arr {
                let Some(name) = f.get("filterName").and_then(|v| v.as_str()) else {
                    continue;
                };
                let kind = f.get("filterKind").and_then(|v| v.as_str()).unwrap_or("").to_string();
                let enabled = f.get("filterEnabled").and_then(|v| v.as_bool()).unwrap_or(true);
                let mut numeric_params = BTreeMap::new();
                if let Some(obj) = f.get("filterSettings").and_then(|v| v.as_object()) {
                    for (k, val) in obj {
                        if let Some(num) = val.as_f64() {
                            numeric_params.insert(k.clone(), num);
                        }
                    }
                }
                list.push(ObsFilter {
                    name: name.to_string(),
                    kind,
                    enabled,
                    numeric_params,
                });
            }
        }
        self.state
            .write()
            .unwrap()
            .filters
            .insert(source_name.to_string(), list);
    }

    async fn poll_telemetry(
        &self,
        notify_tx: &mpsc::UnboundedSender<ObsNotification>,
        tick_num: u64,
    ) {
        let mut changed = false;

        // 1. Live OBS Stats
        if let Ok(s) = self.request("GetStats", None).await {
            let mut st = self.state.write().unwrap();
            let fps = s.get("activeFps").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let cpu = s.get("cpuUsage").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let mem = s.get("memoryUsage").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let ftime = s.get("averageFrameRenderTime").and_then(|v| v.as_f64()).unwrap_or(0.0);
            let r_skip = s.get("renderSkippedFrames").and_then(|v| v.as_u64()).unwrap_or(0);
            let r_tot = s.get("renderTotalFrames").and_then(|v| v.as_u64()).unwrap_or(0);
            let o_skip = s.get("outputSkippedFrames").and_then(|v| v.as_u64()).unwrap_or(0);
            let o_tot = s.get("outputTotalFrames").and_then(|v| v.as_u64()).unwrap_or(0);
            st.stats.active_fps = fps;
            st.stats.cpu_usage = cpu;
            st.stats.memory_mb = mem;
            st.stats.avg_frame_time_ms = ftime;
            st.stats.render_skipped = r_skip;
            st.stats.render_total = r_tot;
            st.stats.output_skipped = o_skip;
            st.stats.output_total = o_tot;
            push_hist(&mut st.stats.fps_history, fps as f32);
            push_hist(&mut st.stats.cpu_history, cpu as f32);
            let drop_pct = st.dropped_percent() as f32;
            push_hist(&mut st.stats.dropped_history, drop_pct);
            changed = true;
        }

        // 2. Stream / Record durations & live bitrate while active
        let (stream_active, rec_active) = {
            let st = self.state.read().unwrap();
            (st.stream.active, st.record.active)
        };
        if stream_active {
            if let Ok(ss) = self.request("GetStreamStatus", None).await {
                let mut st = self.state.write().unwrap();
                let new_bytes = ss.get("outputBytes").and_then(|v| v.as_u64()).unwrap_or(0);
                let delta_bytes = new_bytes.saturating_sub(st.stream.bytes);
                let kbps = (delta_bytes as f64 * 8.0) / 1000.0;
                st.stream.active = ss.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
                st.stream.reconnecting = ss.get("outputReconnecting").and_then(|v| v.as_bool()).unwrap_or(false);
                st.stream.duration_ms = ss.get("outputDuration").and_then(|v| v.as_u64()).unwrap_or(0);
                st.stream.bytes = new_bytes;
                st.stream.skipped_frames = ss.get("outputSkippedFrames").and_then(|v| v.as_u64()).unwrap_or(0);
                st.stream.total_frames = ss.get("outputTotalFrames").and_then(|v| v.as_u64()).unwrap_or(0);
                if st.stream.bitrate_kbps <= 0.1 {
                    st.stream.bitrate_kbps = kbps;
                } else {
                    st.stream.bitrate_kbps = st.stream.bitrate_kbps * 0.4 + kbps * 0.6;
                }
                let br = st.stream.bitrate_kbps;
                st.stats.bitrate_kbps = br;
                push_hist(&mut st.stats.bitrate_history, br as f32);
                changed = true;
            }
        } else {
            let mut st = self.state.write().unwrap();
            st.stats.bitrate_kbps = 0.0;
            push_hist(&mut st.stats.bitrate_history, 0.0);
        }

        if rec_active {
            if let Ok(rs) = self.request("GetRecordStatus", None).await {
                let mut st = self.state.write().unwrap();
                st.record.active = rs.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
                st.record.paused = rs.get("outputPaused").and_then(|v| v.as_bool()).unwrap_or(false);
                st.record.duration_ms = rs.get("outputDuration").and_then(|v| v.as_u64()).unwrap_or(0);
                changed = true;
            }
        }

        // 3. Active Media Source cursor/duration polling
        let media_watch: Vec<String> = self
            .watched_media_inputs
            .lock()
            .unwrap()
            .iter()
            .cloned()
            .collect();
        for name in media_watch {
            if let Ok(ms) = self
                .request("GetMediaInputStatus", Some(json!({ "inputName": name })))
                .await
            {
                let mut st = self.state.write().unwrap();
                if let Some(inp) = st.inputs.get_mut(&name) {
                    inp.media_state = ms
                        .get("mediaState")
                        .and_then(|v| v.as_str())
                        .unwrap_or("OBS_MEDIA_STATE_NONE")
                        .to_string();
                    inp.media_cursor_ms = ms.get("mediaCursor").and_then(|v| v.as_i64()).unwrap_or(0);
                    inp.media_duration_ms = ms.get("mediaDuration").and_then(|v| v.as_i64()).unwrap_or(0);
                    changed = true;
                }
            }
        }

        // 4. Optional Live Scene Thumbnails (every 2 seconds only for scenes with thumbnails enabled)
        if tick_num % 2 == 0 {
            let thumb_watch: Vec<String> = self
                .watched_thumb_scenes
                .lock()
                .unwrap()
                .iter()
                .cloned()
                .collect();
            for scene in thumb_watch {
                if let Ok(res) = self
                    .request(
                        "GetSourceScreenshot",
                        Some(json!({
                            "sourceName": scene,
                            "imageFormat": "jpeg",
                            "imageWidth": 144,
                            "imageHeight": 81,
                            "imageCompressionQuality": 72
                        })),
                    )
                    .await
                {
                    if let Some(data_url) = res.get("imageData").and_then(|v| v.as_str()) {
                        if let Some(b64) = data_url.split(',').nth(1) {
                            if let Some(bytes) = decode_base64_local(b64) {
                                if let Ok(img) = image::load_from_memory(&bytes) {
                                    let rgb = img.to_rgb8();
                                    let (w, h) = rgb.dimensions();
                                    self.state.write().unwrap().scene_thumbnails.insert(
                                        scene.clone(),
                                        SceneThumb {
                                            width: w,
                                            height: h,
                                            rgb: Arc::new(rgb.into_raw()),
                                        },
                                    );
                                    changed = true;
                                }
                            }
                        }
                    }
                }
            }
        }

        if changed {
            let _ = notify_tx.send(ObsNotification::StateChanged);
        }
    }

    fn handle_obs_event(
        &self,
        event_type: &str,
        d: &Value,
        notify_tx: &mpsc::UnboundedSender<ObsNotification>,
    ) {
        // Hot path: InputVolumeMeters (20 Hz) — NEVER lock ObsState!
        if event_type == "InputVolumeMeters" {
            let now = self.now_ms();
            if let Some(arr) = d.get("inputs").and_then(|v| v.as_array()) {
                let mut map = self.meters.lock().unwrap();
                for inp in arr {
                    let Some(name) = inp.get("inputName").and_then(|v| v.as_str()) else {
                        continue;
                    };
                    let Some(levels) = inp.get("inputLevelsMul").and_then(|v| v.as_array()) else {
                        continue;
                    };
                    if levels.is_empty() {
                        continue;
                    }
                    let extract = |idx: usize| -> (f32, f32, f32) {
                        let ch = levels.get(idx).and_then(|c| c.as_array());
                        let mag = ch.and_then(|a| a.first()).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                        let peak = ch.and_then(|a| a.get(1)).and_then(|v| v.as_f64()).unwrap_or(0.0) as f32;
                        let pre = ch.and_then(|a| a.get(2)).and_then(|v| v.as_f64()).unwrap_or(peak as f64) as f32;
                        (mag, peak, pre)
                    };
                    let (mag_l, post_l, pre_l) = extract(0);
                    let is_stereo = levels.len() >= 2;
                    let (mag_r, post_r, pre_r) = if is_stereo {
                        extract(1)
                    } else {
                        (mag_l, post_l, pre_l)
                    };
                    map.insert(
                        name.to_string(),
                        RawMeterSample {
                            post_l,
                            post_r,
                            mag_l,
                            mag_r,
                            pre_l,
                            pre_r,
                            is_stereo,
                            updated_ms: now,
                        },
                    );
                }
            }
            return;
        }

        match event_type {
            "InputVolumeChanged" => {
                if let Some(name) = d.get("inputName").and_then(|v| v.as_str()) {
                    let mul = d.get("inputVolumeMul").and_then(|v| v.as_f64()).unwrap_or(1.0);
                    let db = d
                        .get("inputVolumeDb")
                        .and_then(|v| v.as_f64())
                        .unwrap_or_else(|| mul_to_db(mul));
                    let mut st = self.state.write().unwrap();
                    let entry = st.inputs.entry(name.to_string()).or_insert_with(|| ObsInput {
                        name: name.to_string(),
                        has_audio: true,
                        ..Default::default()
                    });
                    entry.has_audio = true;
                    entry.volume_mul = mul;
                    entry.volume_db = db;
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "InputMuteStateChanged" => {
                if let Some(name) = d.get("inputName").and_then(|v| v.as_str()) {
                    let muted = d.get("inputMuted").and_then(|v| v.as_bool()).unwrap_or(false);
                    let mut st = self.state.write().unwrap();
                    let entry = st.inputs.entry(name.to_string()).or_insert_with(|| ObsInput {
                        name: name.to_string(),
                        has_audio: true,
                        ..Default::default()
                    });
                    entry.has_audio = true;
                    entry.muted = muted;
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "InputAudioMonitorTypeChanged" => {
                if let Some(name) = d.get("inputName").and_then(|v| v.as_str()) {
                    let mon = d
                        .get("monitorType")
                        .and_then(|v| v.as_str())
                        .unwrap_or("OBS_MONITORING_TYPE_NONE")
                        .to_string();
                    if let Some(inp) = self.state.write().unwrap().inputs.get_mut(name) {
                        inp.monitor_type = mon;
                    }
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "InputAudioBalanceChanged" => {
                if let Some(name) = d.get("inputName").and_then(|v| v.as_str()) {
                    let bal = d.get("inputAudioBalance").and_then(|v| v.as_f64()).unwrap_or(0.5);
                    if let Some(inp) = self.state.write().unwrap().inputs.get_mut(name) {
                        inp.balance = bal;
                    }
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "InputAudioSyncOffsetChanged" => {
                if let Some(name) = d.get("inputName").and_then(|v| v.as_str()) {
                    let off = d.get("inputAudioSyncOffset").and_then(|v| v.as_i64()).unwrap_or(0);
                    if let Some(inp) = self.state.write().unwrap().inputs.get_mut(name) {
                        inp.sync_offset_ms = off;
                    }
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "InputNameChanged" => {
                if let (Some(old), Some(new_n)) = (
                    d.get("oldInputName").and_then(|v| v.as_str()),
                    d.get("inputName").and_then(|v| v.as_str()),
                ) {
                    {
                        let mut st = self.state.write().unwrap();
                        if let Some(mut inp) = st.inputs.remove(old) {
                            inp.name = new_n.to_string();
                            st.inputs.insert(new_n.to_string(), inp);
                        }
                        if let Some(fl) = st.filters.remove(old) {
                            st.filters.insert(new_n.to_string(), fl);
                        }
                    }
                    let _ = notify_tx.send(ObsNotification::Renamed {
                        kind: RenameKind::Input,
                        old_name: old.to_string(),
                        new_name: new_n.to_string(),
                    });
                    let _ = notify_tx.send(ObsNotification::ListsChanged);
                }
            }
            "InputCreated" | "InputRemoved" => {
                let c = self.clone();
                let ntx = notify_tx.clone();
                tokio::spawn(async move {
                    c.refresh_inputs().await;
                    let _ = ntx.send(ObsNotification::ListsChanged);
                    let _ = ntx.send(ObsNotification::StateChanged);
                });
            }
            "CurrentProgramSceneChanged" => {
                if let Some(name) = d.get("sceneName").and_then(|v| v.as_str()) {
                    self.state.write().unwrap().program_scene = name.to_string();
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "CurrentPreviewSceneChanged" => {
                if let Some(name) = d.get("sceneName").and_then(|v| v.as_str()) {
                    self.state.write().unwrap().preview_scene = name.to_string();
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "StudioModeStateChanged" => {
                let enabled = d.get("studioModeEnabled").and_then(|v| v.as_bool()).unwrap_or(false);
                self.state.write().unwrap().studio_mode = enabled;
                let _ = notify_tx.send(ObsNotification::StateChanged);
            }
            "SceneNameChanged" => {
                if let (Some(old), Some(new_n)) = (
                    d.get("oldSceneName").and_then(|v| v.as_str()),
                    d.get("sceneName").and_then(|v| v.as_str()),
                ) {
                    {
                        let mut st = self.state.write().unwrap();
                        for s in &mut st.scenes {
                            if s == old {
                                *s = new_n.to_string();
                            }
                        }
                        if st.program_scene == old {
                            st.program_scene = new_n.to_string();
                        }
                        if st.preview_scene == old {
                            st.preview_scene = new_n.to_string();
                        }
                        if let Some(items) = st.scene_items.remove(old) {
                            st.scene_items.insert(new_n.to_string(), items);
                        }
                    }
                    let _ = notify_tx.send(ObsNotification::Renamed {
                        kind: RenameKind::Scene,
                        old_name: old.to_string(),
                        new_name: new_n.to_string(),
                    });
                    let _ = notify_tx.send(ObsNotification::ListsChanged);
                }
            }
            "SceneListChanged" | "SceneCreated" | "SceneRemoved" => {
                let c = self.clone();
                let ntx = notify_tx.clone();
                tokio::spawn(async move {
                    c.refresh_scenes().await;
                    let scenes = c.state.read().unwrap().scenes.clone();
                    for s in scenes {
                        c.refresh_scene_items(&s).await;
                    }
                    let _ = ntx.send(ObsNotification::ListsChanged);
                    let _ = ntx.send(ObsNotification::StateChanged);
                });
            }
            "SceneItemEnableStateChanged" => {
                if let (Some(scene), Some(item_id), Some(enabled)) = (
                    d.get("sceneName").and_then(|v| v.as_str()),
                    d.get("sceneItemId").and_then(|v| v.as_i64()),
                    d.get("sceneItemEnabled").and_then(|v| v.as_bool()),
                ) {
                    let mut st = self.state.write().unwrap();
                    for items in st.scene_items.values_mut() {
                        for it in items.iter_mut() {
                            if it.container_name == scene && it.scene_item_id == item_id {
                                it.enabled = enabled;
                            }
                        }
                    }
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "SceneItemCreated" | "SceneItemRemoved" => {
                if let Some(scene) = d.get("sceneName").and_then(|v| v.as_str()).map(String::from) {
                    let c = self.clone();
                    let ntx = notify_tx.clone();
                    tokio::spawn(async move {
                        c.refresh_scene_items(&scene).await;
                        let _ = ntx.send(ObsNotification::ListsChanged);
                        let _ = ntx.send(ObsNotification::StateChanged);
                    });
                }
            }
            "SourceFilterEnableStateChanged" => {
                if let (Some(src), Some(fname), Some(enabled)) = (
                    d.get("sourceName").and_then(|v| v.as_str()),
                    d.get("filterName").and_then(|v| v.as_str()),
                    d.get("filterEnabled").and_then(|v| v.as_bool()),
                ) {
                    if let Some(list) = self.state.write().unwrap().filters.get_mut(src) {
                        for f in list.iter_mut() {
                            if f.name == fname {
                                f.enabled = enabled;
                            }
                        }
                    }
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "SourceFilterNameChanged" => {
                if let (Some(src), Some(old), Some(new_n)) = (
                    d.get("sourceName").and_then(|v| v.as_str()),
                    d.get("oldFilterName").and_then(|v| v.as_str()),
                    d.get("filterName").and_then(|v| v.as_str()),
                ) {
                    if let Some(list) = self.state.write().unwrap().filters.get_mut(src) {
                        for f in list.iter_mut() {
                            if f.name == old {
                                f.name = new_n.to_string();
                            }
                        }
                    }
                    let _ = notify_tx.send(ObsNotification::Renamed {
                        kind: RenameKind::Filter {
                            source_name: src.to_string(),
                        },
                        old_name: old.to_string(),
                        new_name: new_n.to_string(),
                    });
                    let _ = notify_tx.send(ObsNotification::ListsChanged);
                }
            }
            "SourceFilterCreated" | "SourceFilterRemoved" | "SourceFilterListReindexed" => {
                if let Some(src) = d.get("sourceName").and_then(|v| v.as_str()).map(String::from) {
                    let c = self.clone();
                    let ntx = notify_tx.clone();
                    tokio::spawn(async move {
                        c.refresh_filters_for(&src).await;
                        let _ = ntx.send(ObsNotification::ListsChanged);
                        let _ = ntx.send(ObsNotification::StateChanged);
                    });
                }
            }
            "StreamStateChanged" => {
                let active = d.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
                let state_str = d.get("outputState").and_then(|v| v.as_str()).unwrap_or("");
                let mut st = self.state.write().unwrap();
                st.stream.active = active;
                st.stream.reconnecting = state_str.contains("RECONNECT");
                if !active {
                    st.stream.duration_ms = 0;
                    st.stream.bytes = 0;
                    st.stream.bitrate_kbps = 0.0;
                }
                let _ = notify_tx.send(ObsNotification::StateChanged);
            }
            "RecordStateChanged" => {
                let active = d.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
                let state_str = d.get("outputState").and_then(|v| v.as_str()).unwrap_or("");
                let mut st = self.state.write().unwrap();
                st.record.active = active;
                if state_str.contains("PAUSED") {
                    st.record.paused = true;
                } else if state_str.contains("RESUMED") || state_str.contains("STARTED") {
                    st.record.paused = false;
                } else if !active {
                    st.record.paused = false;
                    st.record.duration_ms = 0;
                }
                let _ = notify_tx.send(ObsNotification::StateChanged);
            }
            "ReplayBufferStateChanged" => {
                let active = d.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
                self.state.write().unwrap().replay_active = active;
                let _ = notify_tx.send(ObsNotification::StateChanged);
            }
            "ReplayBufferSaved" => {
                let _ = notify_tx.send(ObsNotification::ReplaySaved);
            }
            "VirtualcamStateChanged" => {
                let active = d.get("outputActive").and_then(|v| v.as_bool()).unwrap_or(false);
                self.state.write().unwrap().virtualcam_active = active;
                let _ = notify_tx.send(ObsNotification::StateChanged);
            }
            "CurrentSceneTransitionChanged" => {
                if let Some(name) = d.get("transitionName").and_then(|v| v.as_str()) {
                    self.state.write().unwrap().current_transition = name.to_string();
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "CurrentSceneTransitionDurationChanged" => {
                if let Some(dur) = d.get("transitionDuration").and_then(|v| v.as_i64()) {
                    self.state.write().unwrap().transition_duration_ms = dur;
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "SceneTransitionStarted" => {
                let _ = notify_tx.send(ObsNotification::TransitionTriggered);
            }
            "CurrentSceneCollectionChanged" | "SceneCollectionListChanged" => {
                let c = self.clone();
                let ntx = notify_tx.clone();
                tokio::spawn(async move {
                    tokio::time::sleep(Duration::from_millis(250)).await;
                    c.hydrate_all(&ntx).await;
                });
            }
            "CurrentProfileChanged" => {
                if let Some(name) = d.get("profileName").and_then(|v| v.as_str()) {
                    self.state.write().unwrap().current_profile = name.to_string();
                    let _ = notify_tx.send(ObsNotification::StateChanged);
                }
            }
            "ProfileListChanged" => {
                if let Some(arr) = d.get("profiles").and_then(|v| v.as_array()) {
                    self.state.write().unwrap().profiles = arr
                        .iter()
                        .filter_map(|v| v.as_str().map(String::from))
                        .collect();
                    let _ = notify_tx.send(ObsNotification::ListsChanged);
                }
            }
            "MediaInputPlaybackStarted" | "MediaInputPlaybackEnded" | "MediaInputActionTriggered" => {
                if let Some(name) = d.get("inputName").and_then(|v| v.as_str()).map(String::from) {
                    let c = self.clone();
                    let ntx = notify_tx.clone();
                    tokio::spawn(async move {
                        if let Ok(ms) = c
                            .request("GetMediaInputStatus", Some(json!({ "inputName": name })))
                            .await
                        {
                            let mut st = c.state.write().unwrap();
                            if let Some(inp) = st.inputs.get_mut(&name) {
                                inp.media_state = ms
                                    .get("mediaState")
                                    .and_then(|v| v.as_str())
                                    .unwrap_or("OBS_MEDIA_STATE_NONE")
                                    .to_string();
                                inp.media_cursor_ms = ms.get("mediaCursor").and_then(|v| v.as_i64()).unwrap_or(0);
                                inp.media_duration_ms = ms.get("mediaDuration").and_then(|v| v.as_i64()).unwrap_or(0);
                            }
                            let _ = ntx.send(ObsNotification::StateChanged);
                        }
                    });
                }
            }
            _ => {}
        }
    }

    // --- Convenience control helpers with optimistic local state updates ---

    pub fn set_input_volume_db(&self, input_name: &str, new_db: f64) {
        let clamped_db = new_db.clamp(-96.0, 0.0);
        let mul = db_to_mul(clamped_db);
        {
            let mut st = self.state.write().unwrap();
            if let Some(inp) = st.inputs.get_mut(input_name) {
                inp.volume_db = if clamped_db <= -95.95 {
                    f64::NEG_INFINITY
                } else {
                    clamped_db
                };
                inp.volume_mul = mul;
            }
        }
        self.fire_and_forget(
            "SetInputVolume",
            Some(json!({
                "inputName": input_name,
                "inputVolumeMul": mul,
            })),
        );
    }

    pub fn set_input_mute(&self, input_name: &str, muted: bool) {
        {
            let mut st = self.state.write().unwrap();
            if let Some(inp) = st.inputs.get_mut(input_name) {
                inp.muted = muted;
            }
        }
        self.fire_and_forget(
            "SetInputMute",
            Some(json!({
                "inputName": input_name,
                "inputMuted": muted,
            })),
        );
    }

    pub fn cycle_monitor_type(&self, input_name: &str) {
        let next = {
            let mut st = self.state.write().unwrap();
            let cur = st
                .inputs
                .get(input_name)
                .map(|i| i.monitor_type.as_str())
                .unwrap_or("OBS_MONITORING_TYPE_NONE");
            let nxt = match cur {
                "OBS_MONITORING_TYPE_NONE" => "OBS_MONITORING_TYPE_MONITOR_ONLY",
                "OBS_MONITORING_TYPE_MONITOR_ONLY" => "OBS_MONITORING_TYPE_MONITOR_AND_OUTPUT",
                _ => "OBS_MONITORING_TYPE_NONE",
            };
            if let Some(inp) = st.inputs.get_mut(input_name) {
                inp.monitor_type = nxt.to_string();
            }
            nxt.to_string()
        };
        self.fire_and_forget(
            "SetInputAudioMonitorType",
            Some(json!({
                "inputName": input_name,
                "monitorType": next,
            })),
        );
    }
}

fn compute_obs_auth(password: &str, salt: &str, challenge: &str) -> String {
    let mut h1 = Sha256::new();
    h1.update(password.as_bytes());
    h1.update(salt.as_bytes());
    let secret = encode_base64(&h1.finalize());

    let mut h2 = Sha256::new();
    h2.update(secret.as_bytes());
    h2.update(challenge.as_bytes());
    encode_base64(&h2.finalize())
}

fn decode_base64_local(input: &str) -> Option<Vec<u8>> {
    const TABLE: [i8; 256] = {
        let mut t = [-1i8; 256];
        let mut i = 0u8;
        while i < 26 {
            t[(b'A' + i) as usize] = i as i8;
            t[(b'a' + i) as usize] = (i + 26) as i8;
            i += 1;
        }
        let mut d = 0u8;
        while d < 10 {
            t[(b'0' + d) as usize] = (d + 52) as i8;
            d += 1;
        }
        t[b'+' as usize] = 62;
        t[b'/' as usize] = 63;
        t
    };
    let mut out = Vec::with_capacity((input.len() * 3) / 4);
    let mut buf: u32 = 0;
    let mut bits: u8 = 0;
    for &b in input.as_bytes() {
        if b == b'=' || b == b'\n' || b == b'\r' || b == b' ' {
            continue;
        }
        let v = TABLE[b as usize];
        if v < 0 {
            return None;
        }
        buf = (buf << 6) | (v as u32);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push(((buf >> bits) & 0xFF) as u8);
        }
    }
    Some(out)
}

pub fn save_screenshot_path(base_dir: &str, source_name: &str) -> PathBuf {
    let safe: String = source_name
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' })
        .collect();
    let ts = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0);
    let dir = PathBuf::from(if base_dir.trim().is_empty() {
        default_screenshot_dir()
    } else {
        base_dir.trim().to_string()
    });
    let _ = fs::create_dir_all(&dir);
    dir.join(format!("OBS_{safe}_{ts}.png"))
}
