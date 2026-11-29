![OBS for Ballista](assets/thumbnail.png)

# OBS for Ballista

A flagship native Rust OBS Studio control suite built for **[Ballista](https://github.com/oparada1988/Ballista)** over OBS Studio's built-in **obs-websocket v5** server — zero extra OBS plugins required.

## Highlights

- **Pure `#000000` Black LCD & Borderless Active Accent Washes**: Crisp monochrome symbolic icons float cleanly against black Stream Deck LCDs with smooth top-to-black active gradients (and live Ballista accent color sync on active scenes).
- **2-State Custom Icon Support**: All 12 stateful OBS key actions expose independent **State 1 / State 2** slots in Ballista's Appearance panel so you can assign custom per-state icons cleanly with zero default gradient or forced label overlay.
- **30 FPS Live Stream Deck + Dial VU Meters**: Powered by Ballista's zero-disk volatile `SetFrame` fast-path and partial `200×100` touchscreen segment updates, with two selectable VU styles:
  - **Smooth Stereo Bars** *(default)* — smooth OBS green/amber/red stereo bars with floating peak-hold ticks and dB reference notches
  - **Segmented LED Console** — discrete 22-segment broadcast mixer LED blocks
- **Muted-Mic Activity Alert**: Detects pre-fader mic input while muted on Source Audio dials and pulses an amber warning so you never talk on mute again.
- **Full Broadcast Suite (15 Unified Actions)**:
  - **Source Audio** (Key: clean mute / PTM / PTT / monitor control; Dial: 30 FPS interactive stereo VU mixer strip with logarithmic OBS fader & tap-to-mute)
  - **Scene** (Key & Dial: live Ballista accent color on Program, Studio Mode Preview support, optional live scene thumbnails, dial scene carousel)
  - **Source Visibility** (top-level sources & nested OBS Groups with auto-rename sync)
  - **Stream / Record / Virtual Camera** (animated radiating broadcast waves on Stream, breathing glow on Record & Virtual Cam, live uptime & bitrate, optional Long-Press safety lock with circular hold-progress ring)
  - **Record Pause**, **Chapter Marker** (Hybrid MP4 + auto-numbering + ripple), **Replay Buffer** (Smart Tap=Save / Hold=Stop + animated "CLIP SAVED!" burst)
  - **Studio & Transition** (Key & Dial: toggle Studio Mode, trigger transitions, select transition & scrub duration ms)
  - **Media Source** (Key & Dial: Play/Pause/Stop/Restart, live progress bar, count-up/down timer, dial timeline scrubbing)
  - **Source Filter** (Key & Dial: toggle filters on keys, adjust live numeric filter parameters on dials)
  - **Screenshot** (capture Program or any source with shutter-flash animation)
  - **Collection & Profile** switcher
  - **OBS Live Stats** (Key & Dial: matches Ballista System Metrics with `Percentage`, `Live Graph`, and `Radial Gauge` styles for FPS, Bitrate, Dropped Frames %, and CPU)

## Quick Setup in OBS Studio

1. Open **OBS Studio** (28.0+ / 30+ / 33+).
2. Go to **Tools → WebSocket Server Settings**.
3. Enable **Enable WebSocket server** (default port `4455`).
4. In **Ballista → Plugin Settings → OBS Studio**, enter your host (`127.0.0.1` or LAN IP), port (`4455`), and password (if enabled), then click **Reconnect**.

## Building

```bash
chmod +x build-package.sh
./build-package.sh
```
