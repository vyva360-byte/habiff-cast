# Disposable OBS lab used for live OBS evidence (Linux cloud VM)

The live OBS receipts in this folder come from a disposable, synthetic Linux lab.
No live channel, paid stream, or Victor PC was used.

| Item | Value |
| --- | --- |
| Host | Freebuff cloud Linux VM (2 vCPU, 3.9 GB RAM, rootless, no sudo) |
| Display | `Xvfb` virtual display (headless) |
| OBS A | OBS Studio 30.0.2 + obs-websocket 5.3.4, WebSocket `ws://127.0.0.1:4455`, auth disabled |
| OBS B | OBS Studio 32.2.0 + obs-websocket 5.7.4, WebSocket `ws://127.0.0.1:4455`, auth disabled |
| Media | Synthetic local `volatile.mp4` (FFmpeg 7.0.2 generated audio+video clip) for `ffmpeg_source` inputs |
| Scenes | Synthetic Director / Match / Intermission scenes and a stinger transition created by the lab scripts |
| Replay | OBS Replay Buffer, `RecFormat2=mkv` on OBS 30, `RecFormat2=hybrid_mp4` on OBS 32 |
| Test lane | `cargo test -p habiff-cast-desktop --test live_obs_tests` with `HABIFF_CAST_LIVE_OBS=1` |

Environment variables used by the live lane:

- `HABIFF_CAST_LIVE_OBS=1` enables the live OBS tests.
- `HABIFF_CAST_LIVE_OBS_MEDIA=/tmp/obs-lab/volatile.mp4` path to synthetic media.
- `HABIFF_CAST_LIVE_OBS_OFFLINE=1` runs the offline fail-closed test with OBS stopped.

Observed protocol quirks that the product handles (all reproduced live):

1. OBS 30 omits `sceneUuid`, `inputUuid`, and `transitionUuid` in some responses, which
   breaks strict typed deserialization in newer `obws` versions. `cast-obs` falls back
   to a raw WebSocket v5 request for affected read requests.
2. `obws` 0.15 refuses OBS < 30.2 / obs-websocket < 5.5 by default. The transport uses
   `DangerousConnectConfig` to keep the documented OBS >= 28 support; the RPC version
   check still runs.
3. OBS 32 returns success for `SetCurrentPreviewScene` before the preview is staged.
   `ObsController::confirm_preview_scene` polls `CurrentPreviewScene` before triggering
   the stinger; otherwise TAKE cuts Program to the old preview.
4. OBS 32 only starts the Replay Buffer with `RecFormat2=hybrid_mp4`; saving/stopping
   is asynchronous.
5. OBS 32 color sources reject `SetInputMute`, so the live test lane uses audio-capable
   `ffmpeg_source` inputs.

These are synthetic lab results. They are not native Windows acceptance, not physical
hardware acceptance, and not an installed-product acceptance run.
