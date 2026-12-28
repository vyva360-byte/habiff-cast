# HABIFF CAST — Manual Device Acceptance Scripts

These scripts cover hardware and external paths that CI cannot prove: Stream
Deck HID, MIDI, real audio output, Bitfocus Companion, VDO.Ninja and the
touch director. Each item states what is already covered by automated tests
and what needs a human on the Windows rig.

## Common preconditions

- Use the candidate build on the Windows rig (see
  `NATIVE-WINDOWS-ACCEPTANCE.md`). Record the exact commit and tree.
- Configure OBS as in `NATIVE-WINDOWS-ACCEPTANCE.md` section 3.1
  (WebSocket v5 on 4455, scenes `Director - Match 1..4`,
  `STANDBY / INTERMISSION`, inputs `Observer SRT 01`, `Desktop Capture`,
  `Game Capture`, `Host Mic 1`, `Host Mic 2`, `Soundboard Bus`, transition
  `Habiff Stinger`).
- Never test on a live broadcast or a paid channel. Use local media, local
  audio files and a spare room.
- Evidence folder: `reports/native-windows/manual/<device>/`. Save one note per
  item with screenshots/photos/screen recording, observed values and PASS/FAIL.
  Never save the touch PIN, OBS password or VDO room password in evidence.
- UI badge reference: `OBS SIMULATED`, `OBS BRIDGE`, `OBS LIVE`, `OBS ERROR`.
  In the Tauri shell the bridge is attached, so expect `OBS BRIDGE` before the
  first OBS action, `OBS LIVE` after a successful action and `OBS ERROR` after
  a failed one.

---

## A. Elgato Stream Deck HID

### Automated coverage (Linux CI, simulated)

`crates/cast-hardware/src/tally.rs`:
`program_and_preview_tallies`, `program_tally_wins_over_preview_and_heat`,
`heat_above_80_flashes_amber_only_when_idle`, `flash_cycle_is_500ms`,
`function_keys_and_match_key_actions`, `match_count_caps_at_twelve_slots`,
`debouncer_blocks_double_cuts_per_key`, `hardware_action_json_is_tagged`,
`labels_default_when_missing_or_blank`.
Deck layout through the command core:
`apps/desktop/src-tauri` tests `deck_layout_marks_program_and_preview_tallies`,
`hardware_actions_use_obs_for_take_panic_and_replay`.
The Windows HID driver (`windows_deck.rs`, `elgato-streamdeck` 0.14) is only
compiled on Windows; it is not exercised by CI.

### Prerequisites

- Elgato Stream Deck (15-key MK.2 layout is what the code targets; other
  models are untested), plugged directly into USB, not claimed by another
  program (close the Elgato software if it holds the device).
- App running in the Tauri shell with OBS configured.

### Steps and expected observations

| ID | Step | Expected | Evidence |
| --- | --- | --- | --- |
| SD-01 | Plug the deck, start the app, watch the keys for 5 s | Driver connects to the first deck, sets brightness 80, paints the 15-key grid every 250 ms. Match key for the UI Program match is solid red `#EF4444` with sublabel PGM; Preview match key is solid green `#22C55E` with PVW; other match keys are idle `#1F2430` unless heat > 80 | Photo/screen recording of deck; app console for `Stream Deck bridge unavailable`/`read failed` |
| SD-02 | Click a different match in the UI to load Preview | The new Preview key turns green within ~250–500 ms; the old one returns to its heat/idle color; Program key stays red | Photo before/after |
| SD-03 | Press a match key (keys 0..3 for the four demo matches) | The same action as clicking that match in the RedZone grid: UI preview loads that match; OBS is not touched by preview loading | Photo + UI screenshot |
| SD-04 | Press key 12 (TAKE) | Runs the same OBS-aware TAKE as the UI/Enter: OBS Program moves to the Preview match (stinger 450 ms), UI Program/Preview swap, overlay updates, badge `OBS LIVE`; key 12 is idle color (the grid paints only match tallies) | Photo + UI/OBS screenshots |
| SD-05 | Press key 13 (REPLAY) | Same as R: replay clip added, OBS SaveReplayBuffer called, event `ReplayTagged` | UI screenshot + OBS replay file |
| SD-06 | Press key 14 (PANIC), then again | First press: OBS cuts to `STANDBY / INTERMISSION`, UI panic banner, key 14 has no tally color change (the grid paints key 14 idle/heat_alert label `PANIC` only); second press clears and restores OBS. UI and OBS agree | Photos + UI/OBS screenshots |
| SD-07 | Send a goal (B/O) and advance the clock until an idle match has heat > 80 | The idle match key flashes amber `#F59E0B` on a 500 ms on / 500 ms off cycle (driver repaints every 250 ms). A Program or Preview match never flashes: tally priority is Program > Preview > Heat | Screen recording (>= 3 s) |
| SD-08 | Press the same key twice inside 120 ms | Debouncer fires once per key per 120 ms window (no double TAKE) | UI event log shows one action |
| SD-09 | Unplug the deck while the app runs | Driver logs `Stream Deck read failed: ...` on the console and stops; the app, UI, OBS and overlays keep working | Console log + UI still responsive |
| SD-10 | Replug the deck | Record behavior. The bridge thread is not restarted automatically in this build; expect that the app must be restarted to paint again | Note + retest after restart |

Hardware note: on the physical deck the driver paints a solid 72x72 color
image only. Text labels (`OBS vs APX`, `PGM`, `HOT 90`) appear in the digital
`hardware_keys` data and the Director UI grid, not burned into the key image.
Record this if the blueprint requires readable labels on the hardware keys.

Pass: SD-01..SD-08 pass with photos; SD-09 confirms the app survives unplug;
SD-10 is recorded (restart recovery documented).

---

## B. MIDI controller

### Automated coverage

`crates/cast-hardware/src/midi.rs`: `parses_note_on_off_and_control_change`,
`ignores_short_system_and_unsupported_messages`, `mapper_maps_note_and_cc_bindings`,
`mapper_respects_channel_and_unbound_controls`, `bindings_round_trip_through_json`.
The Windows `midir` listener (`windows_midi.rs`) is compiled on Windows only.

### Actual runtime bindings vs UI text (known mismatch)

- Runtime (`apps/desktop/src-tauri/src/runtime.rs::default_midi_bindings`):
  MIDI channel 1 (zero-based channel 0), Note 60 = TAKE, Note 61 = PANIC
  toggle, Note 62 = REPLAY tag. Note On velocity 0 is treated as Note Off; it
  triggers nothing. Control Change messages are parsed and can be bound in
  code, but no CC binding is active by default.
- Port selection: `HABIFF_CAST_MIDI_PORT` (exact port name). If unset, the
  first listed MIDI input port is used. If no port exists, the bridge is
  skipped silently (no crash).
- The Doctor & Hardware view shows a static "recommended map" (Note 36/37/38/
  40, CC 7/1) that does **not** match the runtime bindings. Record this
  mismatch as a defect; use the runtime numbers below for the test.
- There is no binding editor in the UI in this build.

### Prerequisites

- A USB MIDI controller or a MIDI loopback/virtual port that can send Note On
  60/61/62 on channel 1 with velocity > 0. Close other apps that open the port.
- Optional: set `HABIFF_CAST_MIDI_PORT` to the exact port name from the app
  log or Windows MIDI device list.

### Steps and expected observations

| ID | Step | Expected | Evidence |
| --- | --- | --- | --- |
| MIDI-01 | Start app with the controller connected; load Preview = match 2 | App starts; no `MIDI bridge unavailable` error in console. (There is no UI indicator for MIDI port selection; check the console only in dev) | Console log screenshot |
| MIDI-02 | Send Note On 60, velocity 100, channel 1 | Same as TAKE: OBS cuts to Preview with stinger; UI/OBS agree; badge `OBS LIVE` | UI/OBS screenshots + event text |
| MIDI-03 | Send Note Off 60 (or Note On 60 with velocity 0) | Nothing happens; TAKE does not repeat | Event log unchanged |
| MIDI-04 | Send Note On 61, velocity 127, channel 1 | PANIC engages (OBS standby, UI banner, global audio live). Send 61 again: PANIC clears and OBS restores | Screenshots + OBS readback |
| MIDI-05 | Send Note On 62, velocity 127, channel 1 | REPLAY tag: clip row + `ReplayTagged` event + OBS replay save | UI + OBS file |
| MIDI-06 | Send Note 60 on channel 2 (status byte 0x91), then an unbound note on channel 1 (for example 55) | No action for both (bindings are channel 1 only) | Event log unchanged |
| MIDI-07 | Send a short/invalid MIDI message or a realtime clock byte | Ignored without error; app keeps running | Console/UI stable |
| MIDI-08 | Unplug the controller while the app runs | Record behavior (the `midir` connection ends; the app keeps working; reconnecting a device likely needs an app restart). Note what you see | Note + UI still responsive |

Pass: MIDI-02..MIDI-07 pass; MIDI-08 recorded.

---

## C. Real audio output, soundboard and global audio buses

### Automated coverage

`crates/cast-audio/src/engine.rs`: `supported_audio_formats`,
`ducking_reduces_gain_and_restores`, `unknown_pad_returns_error`,
`load_bank_validates_sorts_and_keeps_old_bank_on_error`,
`load_bank_from_db_reads_rows`, `master_volume_clamps_to_unit_range`,
`device_selection_and_unknown_device`. `threaded.rs`:
`test_threaded_backend_does_not_deadlock_on_drop`,
`threaded_backend_plays_stops_and_lists_devices`. These run against the
simulated backend. The real `rodio`/`cpal` backend (`rodio_backend.rs`) is
compiled on Windows only and is not run in CI.

### Important facts before you start

- The six default pads are stored in SQLite and reference files relative to
  the app working directory:
  `sfx/goal_horn.wav` (Goal Horn, gain 0.9, F1),
  `sfx/redzone_whip.wav` (RedZone Whip, 0.8, F2),
  `sfx/ot_siren.wav` (OT Siren, 0.85, F3),
  `sfx/crowd_pop.wav` (Crowd Pop, 0.7, F4),
  `sfx/air_horn.wav` (Air Horn, 0.8, F5),
  `sfx/buzzer.wav` (Period Buzzer, 0.9, F6).
  **The repository ships no `sfx/` audio files.** For a real playback test,
  create `sfx/` with WAV (or MP3/OGG) files using these exact names. A missing
  file makes the real backend return `cannot open 'sfx/...': ...`, which the UI
  surfaces as an error. In the installed app the working directory differs
  from a repo checkout — record the real path you used or the error you saw.
- Playback goes to the selected output device, which defaults to the Windows
  default output device. There is no in-app device selector in this build;
  route the app to OBS Virtual Audio / VB-Cable with Windows per-app audio
  routing or by making that device the default output.
- The TAKE path does not play the recorded `SFX_REDZONE_WHIP` cue (see
  `NATIVE-WINDOWS-ACCEPTANCE.md` OBS-05). Pads play from the Director UI pad
  buttons (hotkey labels F1..F6 are shown, but there is no global F-key
  handler in the app), from touch `SFX HORN`, and from hardware actions.
- Known defect to verify: on the touch page, `SFX HORN` sends `horn` and maps
  to `sfx-goal-horn` (works); `RedZone Whip` sends `whoosh` and the Tauri
  command maps it to `sfx-whoosh`, which is not in the default bank, so it
  fails with pad-not-found. Record it under audio-06.

### Prerequisites

- A Windows output device you can hear or monitor (headphones or OBS Audio
  Monitoring on the virtual cable).
- `sfx/` folder with short test files (for example 1–2 s tones) at the six
  paths above, placed where the app's working directory resolves them.

### Steps and expected observations

| ID | Step | Expected | Evidence |
| --- | --- | --- | --- |
| AUDIO-01 | Click the Goal Horn pad in the Director UI soundboard | The file plays on the default output device at the pad gain (0.9 × master 0.85 = 0.765 effective). UI pad shows a trigger state; no error | Recording/screenshot + note which device played |
| AUDIO-02 | Click Goal Horn and RedZone Whip quickly one after the other | Both cues overlap (separate mixer sinks); neither cuts the other off | Recording |
| AUDIO-03 | Trigger a pad while PANIC is engaged | The pad still plays (soundboard is a global bus and is not blocked by panic) | Recording + UI panic banner |
| AUDIO-04 | Rename one file so it is missing, then trigger that pad | Error shown/returned (cannot open file); app stays responsive; other pads still work | Screenshot of error |
| AUDIO-05 | Touch page (same PC, `http://127.0.0.1:4880/touch`, enter the PIN from the app console): tap `SFX HORN` | Goal Horn plays on the real backend; the UI/event state updates | Recording + touch screenshot (mask PIN) |
| AUDIO-06 | Touch page: tap `RedZone Whip` | Known defect: pad id `sfx-whoosh` is not found, so no audio plays. Record FAIL with the console/UI evidence | Screenshot/note |
| AUDIO-07 | Against OBS: ensure inputs `Host Mic 1`, `Host Mic 2`, `Soundboard Bus` exist and are unmuted; play a host mic/commentary source and trigger a pad; engage PANIC; then clear it | During PANIC: OBS Program is `STANDBY / INTERMISSION`, `Desktop Capture`/`Game Capture` are muted, all three global audio inputs stay unmuted and audible (host commentary and soundboard keep running). After clear: capture sources are unmuted and Program returns; host audio never dropped | OBS mixer screenshots, audio recording, event payload `global_bus_live=true` |
| AUDIO-08 | Record actual audio behavior for a missing virtual cable / no output device | Record error text; the app must not crash. The engine falls back to the system default device when the selected device cannot open | Screenshot/console |
| AUDIO-09 | Ducking and device selection | Not exposed in the Tauri UI in this build; covered by simulated-backend unit tests only (`ducking_reduces_gain_and_restores`, `device_selection_and_unknown_device`). Re-run those tests and record "implementation only + fixture-verified", not hardware-verified | Test log |

Pass: AUDIO-01..AUDIO-05 and AUDIO-07 pass; AUDIO-06 and AUDIO-08 are
recorded; AUDIO-09 is recorded as unit-verified only.

---

## D. Bitfocus Companion WebSocket bridge

### Automated coverage

`crates/cast-hardware/tests/companion_ws.rs`:
`companion_greets_sends_commands_and_broadcasts_state`,
`companion_reports_bad_messages_and_survives_client_disconnect`.
The Tauri runtime starts the bridge on `127.0.0.1:4456`
(`start_companion_bridge` in `runtime.rs`) and pushes state after every
command.

### Protocol (custom JSON WebSocket, not a native Companion module)

- Server -> client: `{"type":"state","program":0,"preview":1,"panic":false,"heat":[...],"matches":["OBS vs APX",...]}`
  on connect and on each state change; `{"type":"pong"}`; `{"type":"error","message":"..."}`.
- Client -> server:
  - `{"type":"ping"}`
  - `{"type":"command","action":"take"}` (also `"panic_toggle"`, `"replay_tag"`, `"mute_master"`, `"refresh_overlay"`)
  - `{"type":"command","action":"preview_match","index":1}`
  - `{"type":"command","action":"soundboard","pad_id":"sfx-goal-horn"}`
  - `{"type":"command","action":{"type":"preview_match","index":1}}` (tagged object form)

### Steps

| ID | Step | Expected | Evidence |
| --- | --- | --- | --- |
| CMP-01 | With the app running on Windows, connect a WebSocket client to `ws://127.0.0.1:4456`. Quick check with Node 24 (an interactive stock-client test; run it in a separate terminal): `node -e "const w=new WebSocket('ws://127.0.0.1:4456');w.onmessage=e=>console.log(e.data);w.onopen=()=>{w.send(JSON.stringify({type:'ping'}));setTimeout(()=>{w.send(JSON.stringify({type:'command',action:'preview_match',index:1}));},300);setTimeout(()=>{w.send(JSON.stringify({type:'command',action:'take'}));},900);setTimeout(()=>process.exit(0),2500)}"` | First frame is `state` with 4 matches and current program/preview indexes (matches sorted by heat). `pong` reply. After the preview command the UI preview becomes match index 1 and a new `state` frame shows `preview: 1`. After `take`, OBS cuts with the real stinger, UI/OBS agree, and `state` shows the swapped `program`/`preview`; badge `OBS LIVE` | Save console output + UI/OBS screenshots |
| CMP-02 | Send `{"type":"command","action":"panic_toggle"}`, then again | First: OBS standby + UI panic banner + `state.panic=true`; second: restored + `state.panic=false` | Console output + screenshots |
| CMP-03 | Send malformed JSON, `{"type":"nope"}`, `{"type":"command","action":"make_coffee"}`, and `{"type":"command","action":"soundboard"}` (no pad_id) | Each returns `{"type":"error","message":"..."}`; connection stays open; the app keeps working | Console output |
| CMP-04 | Disconnect the client and reconnect | New connection gets a fresh `state` frame; no stale state; server keeps running | Console output |
| CMP-05 | Wire a Bitfocus Companion button (via Companion's generic WebSocket module/trigger if you use one) | Button sends the same JSON, the Director UI, OBS and overlays react. If Companion cannot send raw frames with your installed modules, record CMP-05 as "protocol verified with raw client; Companion mapping not verified" instead of PASS | Companion config screenshot + UI screenshot |

Pass: CMP-01..CMP-04 pass; CMP-05 is PASS only when an actual Companion
button drives the bridge.

---

## E. VDO.Ninja multi-host desk

### Automated coverage

`apps/desktop/src-tauri` command test `vdo_room_generates_pin_and_role_links`
(room id `habiff-cast-<8 hex>`, 6-digit PIN, Director/Caster/Analyst/Guest URLs
carry room and PIN, DB record saved). No live network test is automated.

### Steps

| ID | Step | Expected | Evidence |
| --- | --- | --- | --- |
| VDO-01 | Open the Multi-Host VDO.Ninja desk view; generate a room for 2 hosts | A room `habiff-cast-xxxxxxxx` with 6-digit PIN appears. Links: Director (`https://vdo.ninja/?director=<room>&p=<pin>`), Caster 1..N (`https://vdo.ninja/?push=<room>-cN&room=<room>&p=<pin>&label=Caster%20N`), Analyst (`...<room>-an...`), Guest (`...<room>-guest...`). Copy buttons copy each URL | Screenshot with PIN masked, copied URLs (mask PIN) |
| VDO-02 | Generate again with a different host count (1..4) | New room id and PIN; host count clamps to 1..4; links match the new values | Screenshot |
| VDO-03 | (Only with owner approval and no live broadcast) open the Director link and one Caster link in two browsers on the test rig | Both join the same room locked by the PIN; the Director sees the caster. If external VDO.Ninja is not approved or unreachable, record BLOCKED/not run — do not fake it | Screenshot + note |
| VDO-04 | Copy the OBS Browser Source snippet for a host | URL is a valid https VDO.Ninja push/view URL for the same room; adding it as an OBS Browser Source is optional | Screenshot |
| VDO-05 | Close and reopen the app; open VDO desk | Known gap: in-memory DB, so the generated room is gone after restart. Record the observation (same root cause as INST-08) | Screenshot |

Pass: VDO-01, VDO-02, VDO-04 pass; VDO-03 run only when approved; VDO-05
recorded as a known gap.

---

## F. Touch director (loopback, PIN lockout, LAN/Tailscale)

### Automated coverage

`crates/cast-server/tests/server_tests.rs`: pages/assets served, `/health` and
`/api/snapshot`, `/ws/overlay` snapshot/pong/broadcast, touch auth + `/ws/touch`
commands, `touch_auth_locks_out_after_five_failures`, `ws_touch_rejects_missing_credentials_and_accepts_pin_query`,
`overlay_dir_override_serves_custom_html_with_embedded_fallback`.
`touch_bridge_tests.rs`: `touch_commands_drive_the_demo_overlay_hub`.
Desktop tests: `touch_take_and_panic_drive_the_obs_bridge` (bridge path)
and `touch_take_and_panic_also_drive_obs` (command-core path).

Server rules (from `crates/cast-server/src/server.rs`): PIN is 6 digits;
5 failed attempts inside a 60 s window lock auth for the rest of that window
(HTTP 429); a valid token lasts 24 h (86,400,000 ms); `/ws/touch` accepts a
valid token query or the PIN.

### Reachability fact (known gap)

The Tauri shell binds the overlay/touch server to `127.0.0.1:4880`. Therefore:

- **Same PC:** `http://127.0.0.1:4880/touch` works and drives the real
  Director state and OBS.
- **LAN / Tailscale tablet:** cannot reach the Tauri shell's 4880 listener. The
  only LAN option today is the standalone binary:
  `cargo run -p cast-server -- --bind 0.0.0.0:4880` (or the built
  `target/debug/cast-server`). That binary runs the demo overlay hub, not the
  Tauri Director or OBS. Record LAN touch -> OBS as NOT MET unless the owner
  accepts the standalone mode as a separate demo. Never expose the port to the
  internet.

### Steps

| ID | Step | Expected | Evidence |
| --- | --- | --- | --- |
| TOUCH-01 | Open `http://127.0.0.1:4880/touch` on the rig; enter a wrong PIN 5 times | Each wrong attempt logs `Wrong PIN.` and status `LOCKED`; from the 6th attempt the reply is HTTP 429 and the page logs `Locked out. Wait 60 seconds.` | Screenshots (PIN masked) |
| TOUCH-02 | Wait 60 s from the first failure, enter the correct PIN (from the app console: `CAST_SERVER_LISTENING ... PIN=...`) | Pad view opens, status `CONNECTED`, log `Touch director connected.` | Screenshot (mask PIN) |
| TOUCH-03 | Tap `M2` then `Take to Program` | Preview switches to match 2 (UI + overlays), then TAKE runs the real OBS-aware macro (stinger 450 ms, observer SRT swap, transition); UI and OBS agree; badge `OBS LIVE` | Screenshots UI + OBS + overlay |
| TOUCH-04 | Tap `Panic / Standby`, then again | OBS pans to standby with the global buses live and mutes the capture sources; second tap restores; UI + overlay panic state match OBS | Screenshots |
| TOUCH-05 | Tap `Tag Replay` | Replay clip row + event; OBS replay buffer save (same as R) | Screenshot + OBS file |
| TOUCH-06 | Tap `Lower 3rd` repeatedly | Cycles the three chyrons on the lower-third overlay (visible/hidden toggles); the Director UI/overlay shows the chyron | Screenshot of `/overlay/lower-third` |
| TOUCH-07 | Tap `SFX HORN`, then `RedZone Whip` | Horn plays (see AUDIO-05). RedZone Whip fails by the known `sfx-whoosh` id mismatch (AUDIO-06); record it | Recording + note |
| TOUCH-08 | Tap `Disconnect`; then reconnect with the PIN | Socket closes, status `DISCONNECTED`; reconnect works with a fresh auth; token remains valid until app restart | Screenshots |
| TOUCH-09 | Set a tablet/phone viewport (for example 390x844) on the touch page | Layout stays usable: 3-column grid becomes 2 columns below 420 px; all buttons reachable; no horizontal scroll | Screenshot |
| TOUCH-10 | LAN/Tailscale: from a second device on the same tailnet, open `http://<rig-ip>:4880/touch` | Expected today: connection refused (loopback binding). Record FAIL against the LAN touch requirement. Then, only if useful, run the standalone `cast-server --bind 0.0.0.0:4880`, verify the page loads and commands change the standalone demo hub (not OBS), and record that difference | Screenshot + note |

Pass: TOUCH-01..TOUCH-09 pass (TOUCH-07 with the known SFX defect recorded);
TOUCH-10 is recorded as a gap until the shell binds a LAN interface with
authentication and a firewall prompt.

---

## Result summary

Copy into `reports/native-windows/manual/SUMMARY.md`:

```
Candidate commit / tree:
Rig: Windows build, GPU, OBS version:
Stream Deck model/serial:        SD-01..10: pass/fail/blocked
MIDI device/port:                MIDI-01..08: pass/fail/blocked
Audio device(s) + sfx files:     AUDIO-01..09: pass/fail/blocked
Companion version/module:        CMP-01..05: pass/fail/blocked
VDO.Ninja approval:              VDO-01..05: pass/fail/blocked
Touch device/browser:            TOUCH-01..10: pass/fail/blocked
Open defects:
Release decision: GO / NO-GO
```

Do not mark a device PASS without the named hardware present. If equipment is
unavailable, write `BLOCKED — device not available` and keep the steps here
for the next run.
