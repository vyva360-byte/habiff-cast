# HABIFF CAST — Public Open Core

The esports broadcast OS for real gamers, casters and multi-match networks.
Habiff Cast is a native **Rust (Tauri v2)** desktop engine with an embedded
local overlay host, a dependency bootstrapper, hardware control decks and a
game-agnostic telemetry core. It replaces brittle OBS plugin chains and
$1,200 vMix seats with one operator console built for grassroots leagues,
collegiate esports desks and multi-POV streamers.

This repository is the **public open-core**. It is licensed under
**MIT OR Apache-2.0**. Commercial Pro / Studio / Network features live in the
separate private repository `habiff-cast-pro` (All Rights Reserved). This repo
builds and runs completely without it.

## Broadcast safety rules (non-negotiable)

- **100% manual Program cuts.** Telemetry computes a RedZone Heat Score and
  raises producer alerts, but never cuts OBS Program. Every take is
  Preview -> Take with an explicit producer action.
- **Pre-match Roster Lock.** Official team names, tags, colors, logos and
  series scores live in SQLite (and Cloudflare D1 for Pro) and always override
  dirty in-game lobby strings.
- **Deterministic Clock & OT FSM.** `PRE_MATCH`, `COUNTDOWN`, `REGULATION`,
  `OVERTIME_COUNTUP`, `PAUSED`, `INTERMISSION`, `POST_MATCH`. A tied 0:00
  regulation clock enters overtime count-up; an overtime goal ends the match.
  The clock never sticks at 0:00.
- **Stale heartbeat protection.** More than 3 seconds without telemetry marks
  the adapter `Degraded`, preserves the score and roster, and unlocks manual
  producer control.
- **Global audio and one-tap Panic.** Host mics and the soundboard sit on
  persistent global audio buses. Panic Standby cuts Program to the
  intermission desk in one action and keeps host audio live.
- **100% local overlays.** The Axum overlay host on `127.0.0.1:4880` renders
  all browser-source graphics with zero internet dependency.

## Repository layout

```
habiff-cast/
├── Cargo.toml                   # Rust workspace
├── crates/
│   ├── cast-schema/             # Canonical MatchState, Clock/OT FSM, Heat Score, Roster Lock,
│   │                            #   Ed25519 license verification, SQLite repository
│   ├── cast-adapters/           # RL SOS WS, CS2 GSI HTTP, LoL Live poller, Manual + Webhook,
│   │                            #   fixtures, chaos test, cast-fleet-sim binary
│   ├── cast-obs/                # OBS WS v5 atomic bridge, Take macro, Panic Standby, audio guard
│   ├── cast-audio/              # Rodio/CPAL soundboard engine (Windows backend + simulated CI backend)
│   ├── cast-hardware/           # Stream Deck tally/HID, MIDI mapper, Bitfocus Companion WS bridge
│   ├── cast-bootstrap/          # Preflight Doctor, MediaMTX/FFmpeg sidecar supervisor, checksums
│   └── cast-server/             # Local Axum HTTP + WebSocket overlay host (:4880), /touch PIN desk
├── apps/
│   ├── desktop/                 # Tauri v2 shell + React 19 + TypeScript + Vite + Tailwind + Zustand
│   └── overlays/                # Transparent 1080p/4K OBS browser sources (scorebug, ticker,
│                                #   intermission desk, lower-third)
├── scripts/                     # PowerShell 7 preflight, verification and chaos QA harnesses
└── .buildkite/pipeline.yml      # Buildkite CI: hosted Linux verify + Windows MSVC cross-compile check
```

## Feature highlights

- **Rocket League (flagship):** BakkesMod SOS adapter (WS `127.0.0.1:49122`) with
  auto-reconnect, boost meters, ball speed, statfeed cards, deterministic OT.
- **CS2:** Valve Game State Integration HTTP receiver (`POST /gsi`).
- **League of Legends:** Live Client Data poller (`https://127.0.0.1:2999`).
- **Universal Manual Deck + JSON Webhook:** any other title works out of the box.
- **Director Deck UI:** dual Preview/Program monitors, 2–16 match RedZone grid
  sorted by Heat Score, TAKE WITH STINGER, Panic Standby, replay queue,
  soundboard, Roster Lock manager, VDO.Ninja multi-host desk, Dependency Doctor
  and hardware mapper. Runs in the Tauri shell on Windows and in a browser
  preview via the built-in local engine.
- **Overlays:** `/overlay/scorebug`, `/overlay/ticker`, `/overlay/intermission`,
  `/overlay/lower-third` with live WebSocket snapshots and demo fallback.
- **Touch director:** `/touch` on the LAN/Tailscale address, protected by a
  generated 6-digit PIN with lockout after 5 failed attempts.

## Requirements

- Rust stable (Windows: MSVC toolchain; Linux CI: gcc)
- Node 22+ and pnpm 10+
- PowerShell 7 (`pwsh`) for the automation scripts
- Windows only for the Tauri shell, real audio output, Stream Deck HID, MIDI
  and OBS: everything else builds and tests on Linux/macOS.

On Linux the Tauri, Rodio/CPAL and MIDI/Stream Deck dependencies are
target-gated behind `cfg(target_os = "windows")` so the workspace compiles and
tests headless. Real drivers are compiled on Windows only.

## Quick start

```powershell
# 1. Read-only toolchain / rig preflight
pwsh -File scripts/preflight.ps1

# 2. Install JS dependencies and run every verification script
pnpm install
pwsh -File scripts/verify-all.ps1

# 3. Run the local overlay host (default http://127.0.0.1:4880)
cargo run -p cast-server

# 4. Run the Director UI in a browser (uses the built-in local engine)
pnpm --filter habiff-cast-desktop dev

# 5. On Windows, run the real Tauri desktop shell
pnpm --filter habiff-cast-desktop tauri dev
```

### Verification commands

| Script | What it checks |
| --- | --- |
| `scripts/preflight.ps1` | rustc, cargo, node, pnpm, wrangler, git, OBS/BakkesMod paths, ports 4455/49122/4880/8889 |
| `scripts/verify-all.ps1` | License scan, `cargo test --workspace`, `pnpm -r typecheck`, `pnpm -r build`, overlays |
| `scripts/verify-adapters.ps1` | `cargo test -p cast-adapters` + `cast-fleet-sim` smoke |
| `scripts/verify-obs-bootstrap.ps1` | `cargo test -p cast-obs -p cast-bootstrap` |
| `scripts/verify-audio-hardware.ps1` | `cargo test -p cast-audio -p cast-hardware` |
| `scripts/verify-server.ps1` | Overlay build, `cargo test -p cast-server`, live smoke test |
| `scripts/verify-desktop.ps1` | Desktop typecheck, Vite build, `cargo test -p habiff-cast-desktop` |
| `scripts/run-broadcast-chaos-qa.ps1` | 5-gate pre-launch chaos harness + JSON/Markdown readiness report |

Chaos QA harness gates (from the blueprint):

1. **4-Match Telemetry Flood** — `cast-fleet-sim` replays 4 concurrent RL/CS2
   streams; asserts p99 update latency < 15 ms and RSS < 120 MB.
2. **Overtime FSM Torture Test** — 0:00 tie, OT, 5 s mid-OT disconnect,
   reconnect, OT goal; clock never freezes, Roster Lock names never revert.
3. **OBS Network Drop & Panic Drill** — mock OBS transport asserts auto
   reconnect with backoff and Panic Standby cut < 150 ms with Global Audio
   Buses preserved (runs against live OBS on 127.0.0.1:4455 when reachable).
4. **Cloud Disconnect Resilience** — local overlays, manual switching and
   Ed25519 offline license verification keep working with zero cloud access.
5. **Replay & Sidecar Hygiene** — zero orphan MediaMTX/FFmpeg processes and
   5 rapid event-tagged clips (Pro replay plugin is exercised when the sibling
   `habiff-cast-pro` repo is checked out next to this one).

```powershell
pwsh -File scripts/run-broadcast-chaos-qa.ps1 -Quick    # fast 10s flood
pwsh -File scripts/run-broadcast-chaos-qa.ps1           # full 30-minute flood
```

## Architecture contracts

- **Canonical schema:** `cast-schema::canonical_schema_json()` exports JSON
  Schema for `MatchState`, `RosterLockManifest`, `BroadcastEvent`,
  `ClockState` and `LicenseClaims`.
- **Adapters:** every adapter emits `AdapterMessage::{State, Event, Health}`
  over a Tokio channel and normalizes into one `MatchState`.
- **OBS bridge:** `ObsController` talks OBS WebSocket v5 and rejects
  telemetry-triggered takes with `ManualTakeRequired`. A `TakeMacroRequest`
  runs a pre-check before any mutation and then executes the stinger, Studio
  preview, SRT media-source swap, Studio transition, overlay match-id switch
  and optional audio cue. The desktop Director core attaches `CastObsBridge`
  (the Tauri shell uses the live `ObwsTransport`) on a worker thread with a
  10-second timeout. TAKE runs that macro and PANIC runs `panic_standby` /
  `clear_panic` for real. Both fail closed when OBS rejects the action.
- **Overlay protocol:** `/ws/overlay` immediately sends the current
  `BroadcastSnapshot` JSON (`matches`, `program_match_id`,
  `preview_match_id`, `panic_active`, `watermark`, `lower_third`,
  `last_event`, `updated_at_ms`) and a new frame on every change.
- **License tokens:** `HC1.<base64url(payload)>.<base64url(ed25519 sig)>`,
  signed over `HC1.<payload>`. The desktop verifies offline with an embedded
  public key and honours the 14-day offline grace window.
- **Local data:** `CastDb` stores teams, leagues, seasons, roster locks,
  matches, event history, VDO rooms, replay clips and soundboard pads in
  SQLite.

## Mock hardware and CI notes

- `cast-audio` uses `rodio`/`cpal` on Windows and a deterministic
  `SimulatedBackend` elsewhere; tests verify gain normalization, ducking and
  device selection.
- `cast-hardware` compiles real Stream Deck HID and MIDI listeners on Windows
  and simulated drivers elsewhere; the Bitfocus Companion WebSocket bridge is
  fully cross-platform and integration-tested.
- Fixtures under `crates/cast-adapters/fixtures/` provide full Rocket League
  overtime and CS2 matches so every adapter is testable without launching a
  game. The BakkesMod SOS wire protocol is documented in
  `fixtures/README.md`; adjust the mapping there if your SOS build differs.
- Playwright is optional for `scripts/smoke-overlays.mjs`: when not installed
  the script runs HTTP + WebSocket checks only.
- CI runs on Buildkite hosted Ubuntu runners (`.buildkite/pipeline.yml`).
  The Linux lane runs the license check, `cargo test --workspace`, pnpm
  typecheck/build and overlay validate/build through `scripts/verify-all.ps1`.
  The Windows lane cross-compiles the Tauri shell and its test binaries for
  `x86_64-pc-windows-msvc` from Linux with `cargo-xwin` (Windows CRT/SDK
  headers and `lld-link`), without executing the tests. Real OBS, Stream Deck
  HID/MIDI and real audio output remain Windows-hardware acceptance items and
  are not exercised by the automated suite.
- Native Windows test execution and MSI + NSIS packaging need a Windows runner:
  a self-hosted Buildkite agent on queue `windows-medium`, or Buildkite hosted
  Windows queues (Trial, Pro or Enterprise plan). The native commands are
  `pnpm install --frozen-lockfile`, `pnpm --filter habiff-cast-desktop build`,
  `cargo check -p habiff-cast-desktop --target x86_64-pc-windows-msvc` and
  `cargo test -p habiff-cast-desktop --target x86_64-pc-windows-msvc`.
- In the Tauri shell the Director command core shares one `OverlayHub` with the
  local overlay + touch server (`127.0.0.1:4880`) and applies authenticated
  touch commands to the same state, so TAKE / Preview / Panic / goals update
  every OBS Browser Source. TAKE, PANIC and replay tagging are bridged to
  `cast-obs`: the Tauri command path invokes the OBS v5 take macro, Panic
  Standby / restore and `SaveReplayBufferWithTag`. TAKE and PANIC fail closed
  when OBS rejects the action, and the Director snapshot reports `obs.enabled`,
  `obs.connected`, `obs.last_action` and `obs.last_error`. Fail closed means:
  TAKE leaves Program unchanged; PANIC engage leaves the desk armed unchanged;
  PANIC clear keeps standby engaged until OBS confirms the restore. A failed
  OBS call is never retried automatically. A timed-out call is cancelled by the
  OBS worker and the connection is reset; local state stays fail closed even
  though OBS may have applied part of the action. Replay tagging stays
  fail-soft: the clip is saved locally even when OBS cannot save its replay
  buffer. The browser preview and tests without a bridge run in simulated mode.
- OBS bridge defaults (override with `HABIFF_CAST_OBS_HOST`,
  `HABIFF_CAST_OBS_PORT`, `HABIFF_CAST_OBS_PASSWORD`,
  `HABIFF_CAST_OBS_STANDBY_SCENE`, `HABIFF_CAST_OBS_SCENE_PREFIX`,
  `HABIFF_CAST_OBS_OBSERVER_SOURCE`): WebSocket v5 on `127.0.0.1:4455`; match
  scenes `Director - Match <N>` (`m2` -> `Director - Match 2`); one observer
  media source `Observer SRT 01` repointed to `srt://observer-NN:8890`;
  standby scene `STANDBY / INTERMISSION`; stinger transition `Habiff Stinger`
  at 450 ms; short reconnect backoff (3 attempts). Read requests fall back to a
  raw WebSocket v5 call when OBS 28-30.x omits UUID fields, and TAKE polls
  `CurrentPreviewScene` before triggering the stinger so the preview is staged.
- Live OBS evidence (2026-12-28): a disposable Linux lab ran the live lane
  against OBS Studio 30.0.2 + obs-websocket 5.3.4 and OBS Studio 32.2.0 +
  obs-websocket 5.7.4 with synthetic scenes and local media. Both passed TAKE
  with stinger, observer source remap (including a missing port mapped to
  `:8890`), PANIC engage/clear, replay buffer save, and fail-closed checks.
  The lane is opt-in with `HABIFF_CAST_LIVE_OBS=1` (plus
  `HABIFF_CAST_LIVE_OBS_MEDIA=<path>`; `HABIFF_CAST_LIVE_OBS_OFFLINE=1` for the
  offline test). These are synthetic lab results, not native Windows or
  physical hardware acceptance.

## Acceptance status and evidence

- Durable status and blockers: [`PROJECT-STATUS.md`](PROJECT-STATUS.md)
- Machine-readable ledger: [`docs/acceptance/ledger.json`](docs/acceptance/ledger.json)
- Evidence and checksums: [`docs/acceptance/evidence/`](docs/acceptance/evidence/)
- Native Windows runbook: [`docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md`](docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md)
- Physical device scripts: [`docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md`](docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md)

Browser acceptance (overlays, touch control, Director UI) runs against the
real local server and the built desktop bundle with Playwright Chromium:

```bash
cargo build -p cast-server
pnpm -r build
node scripts/generate-ui-fixture.mjs   # refresh scripts/fixtures/ui-snapshot.json from LocalEngine
HABIFF_PLAYWRIGHT_MODULE=/path/to/playwright/index.mjs \
  node scripts/e2e-browser-acceptance.mjs --out reports/acceptance/browser-e2e.json
```

The browser test uses synthetic local data and an injected Tauri IPC mock for
the OBS badge states. It is not native Tauri or Windows acceptance.

Native Windows runtime, installers, physical devices, and signing are still
**blocked**; see `PROJECT-STATUS.md` for the exact prerequisites. Do not treat
cross-compile or browser-preview results as native acceptance.

## Licensing

- Public core: **MIT OR Apache-2.0** (see `LICENSE-MIT`, `LICENSE-APACHE`).
- Do not copy code from PolyForm Noncommercial, GPL or AGPL sources.
  `scripts/check-licenses.mjs` enforces this in CI.
- `habiff-cast-pro` is **All Rights Reserved** and is not required to build or
  run anything in this repository.

See [CONTRIBUTING.md](CONTRIBUTING.md) for clean-room and broadcast-safety
rules.
