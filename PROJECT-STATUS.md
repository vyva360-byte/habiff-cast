# HABIFF CAST — Project Status (public open core)

Updated: 2026-12-28 (continuation session)
Branch: `continuation/broadcast-acceptance-20261228`
Status vocabulary: `not_run`, `implementation_only`, `fixture_verified`,
`runtime_verified`, `installed_acceptance`, `blocked`, `complete`.
Machine-readable ledger: [`docs/acceptance/ledger.json`](docs/acceptance/ledger.json)
Evidence + checksums: [`docs/acceptance/evidence/`](docs/acceptance/evidence/)

This file is a durable checkpoint. It separates historical receipts (prior
canonical `main`) from current continuation-branch evidence. Nothing here is a
claim of native Windows, physical hardware, or production acceptance.

## 1. Baseline (verified from Git and GitHub on 2026-12-28)

| Item | Value |
| --- | --- |
| Public repo | `vyva360-byte/habiff-cast` (public, MIT OR Apache-2.0) |
| Public `origin/main` | `a522f01fcda56ebeae86abe15e29a6baf0baadf7` |
| Public `main` tree | `773fb3e5a1eba52f82b377260cef22c5cab49241` |
| Backup tag `backup/main-pre-obs-integration-20261227` | annotated tag -> commit `8c837df5db9232bc1b3e19a1128fc85d437d637e` |
| Backup tag `backup/obs-branch-pre-integration-20261227` | annotated tag -> commit `a77e218d913ac5cb011c6dde15f36f5b98ccf13c` |
| Continuation branch | `continuation/broadcast-acceptance-20261228` (created from `origin/main`, local; pushed in this batch) |
| Toolchain | Rust 1.101.0 (`4fe83d837`, 2026-12-22), Cargo 1.101.0, Node v24.22.1, pnpm 10.28.0, PowerShell 7.4.6, FFmpeg 7.0.2 static |
| Host used | Freebuff cloud Linux VM (2 vCPU, 3.9 GB RAM, rootless). Victor's PC was not used. |

Canonical `main` was not modified, merged, or force-pushed. No public tag,
release, or production deploy was created.

### Historical receipts (prior `main`, not current-head proof)

- Buildkite pipeline `habiff-cast` (org `vyva`, pipeline id
  `01a2b7fe-5327-4f7f-b6c9-8e3bac1e4d1e`, queue `linux-small`):
  - Build #3 on `8d7427f` (`integration/obs-on-main`): passed (Linux verify + Windows MSVC cross-check).
  - Build #4 on `a522f01fcda56ebeae86abe15e29a6baf0baadf7` (`main`): passed.
    Jobs: `01a2bc55-300e-49a7-9151-ed1184061bfa` (upload, passed),
    `01a2bc55-54c1-4305-bcd0-834a5b5be0d2` (Linux verify, passed),
    `01a2bc55-54e5-421a-971f-69436ce47eed` (Windows MSVC cross-compile, passed).
  - Receipts: `docs/acceptance/evidence/buildkite-build-3.json`,
    `docs/acceptance/evidence/buildkite-build-4.json`.
  - These prove Linux verification and Windows compile/link only. They are not
    native Windows runtime or install proof.

## 2. Current candidate changes (uncommitted at time of writing; commit/push
receipt is recorded in `docs/acceptance/CANDIDATE-RECEIPT.md`)

- OBS transport/controller hardening (`crates/cast-obs/`):
  - Keep OBS >= 28 support with `DangerousConnectConfig` (skip the `obws` 0.15
    minimum-version gate; RPC version check remains).
  - Raw WebSocket v5 read fallback for OBS 28–30.x responses that omit
    `sceneUuid` / `inputUuid` / `transitionUuid`.
  - Preview confirmation polling (`confirm_preview_scene`) before the stinger
    trigger fixes the OBS 32 preview-staging race.
  - Replay buffer status/start/save checks; panic uses a direct cut transition.
  - Mock transport preview readback support; new unit tests.
- Tauri command layer: audio cue on TAKE/PANIC, persistent SQLite DB wiring,
  touch pad mapping, replay/panic fail-closed behavior; `obs_bridge_tests`
  updated.
- Live OBS test lane: `apps/desktop/src-tauri/tests/live_obs_tests.rs`
  (real OBS via WebSocket, skipped unless `HABIFF_CAST_LIVE_OBS=1`).
- Overlays: snapshot validation/normalization, safe empty/malformed match
  handling, escaped ticker/intermission scores, logo URL scheme check, no stale
  scorebug when matches are empty.
- Touch control page: mobile overflow fix at 390 px, `:focus-visible` outlines,
  visible focus for Director UI.
- Browser E2E acceptance: `scripts/e2e-browser-acceptance.mjs` plus fixture
  `scripts/fixtures/ui-snapshot.json` (generated from the real LocalEngine).
- Acceptance kit docs/scripts: `docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md`,
  `docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md`,
  `scripts/native-windows-acceptance.ps1`.

## 3. Verification results on the current candidate

All counts are from `docs/acceptance/evidence/cast-verify-continuation.log`
unless noted.

| Layer | Result | Status |
| --- | --- | --- |
| `scripts/verify-all.ps1` | PASS (`VERIFY_ALL_OK`): license-check, cargo-test-workspace, pnpm-typecheck, pnpm-build, overlays-validate, overlays-build | `complete` |
| Rust workspace tests | 223 passed, 0 failed, 1 ignored (spanning 34 targets; includes cast-obs 23, cast-server, desktop bridge tests) | `runtime_verified` / `fixture_verified` per row |
| Live OBS 32.2.0 + obs-websocket 5.7.4 | 3/3 live tests passed: take1 rpc 57 ms, stinger preview swap 774 ms; take2 touch with missing SRT port mapped `:8890`, swap 736 ms; PANIC engage 18 ms, clear 10 ms; Replay Buffer saved mp4 1,108,333 bytes; missing-scene fail-closed OK | `runtime_verified` |
| Live OBS 30.0.2 + obs-websocket 5.3.4 | 3/3 live tests passed: take1 rpc 60 ms, swap 757 ms; take2 swap 812 ms; PANIC engage 36 ms, clear 37 ms; Replay Buffer saved mkv 5,510,356 bytes | `runtime_verified` |
| OBS offline (port 1) | 1 passed: `LIVE_OBS_OFFLINE_OK elapsed_take_ms=305` | `runtime_verified` |
| Browser E2E (Playwright Chromium, real cast-server) | 21/21 checks PASS (`E2E_BROWSER_OK`): all 4 overlays, touch auth/PIN/touch-to-Program, lower third, PANIC, replay/SFX ACKs, escaping/XSS, malformed snapshots, empty/missing matches, idempotent updates, reconnect + state recovery after server restart, Director UI shortcuts/focus/responsive, OBS badge states (simulated, bridge, live, error), unauthorized/malformed touch WS | `runtime_verified` (synthetic local data; not OBS browser source) |
| 30-minute chaos run | `OVERALL: READY`, quick=false: telemetry flood 1800 s, 4 matches, 93,400,329 updates, p50 0.03 ms, p99 0.093 ms, max 340.799 ms, RSS 10.3 MB; overtime FSM, OBS drill, cloud disconnect, replay sidecar gates PASS | `runtime_verified` (telemetry runtime; other gates mix local tests + mock/live OBS detection) |
| Pro candidate (`habiff-cast-pro`) | `VERIFY_PRO_OK`: pro-plugin 30 Rust tests (real FFmpeg 7.0.2, 28.24 s), theme-studio 26, billing-api 64, clip-pipeline 24, room-hub 31, workerd 5, wrangler dry-runs PASS | see Pro `PROJECT-STATUS.md` |

Live OBS evidence: `docs/acceptance/evidence/live-obs-32.2.0.log`,
`live-obs-30.0.2.log`, `live-obs-offline.log`,
`obs-lab-environment.md`. Lab details: synthetic scenes, synthetic media, Xvfb,
local channel only. No live stream was used.

## 4. Defects reproduced and fixed in this candidate

| ID | Defect | Fix | Regression evidence |
| --- | --- | --- | --- |
| D-001 | PANIC used the configured stinger preview path; missing scene or stinger failure could leave Program ambiguous | Panic uses a direct Cut transition to standby; engage/clear fail closed on missing confirmation | cast-obs tests + live OBS 30/32 panic metrics |
| D-002 | Replay buffer inactive was not detected before save | Check replay buffer status and start it when inactive; async stop/save handled | cast-obs tests + live OBS replay saves (mp4/mkv) |
| D-003 | OBS 32 `SetCurrentPreviewScene` returned success before staging preview; TAKE cut old preview | Poll `CurrentPreviewScene` until it matches target (bounded 2 s) before stinger trigger | `take_waits_for_obs_preview_confirmation_before_trigger` + live OBS 32 take2 |
| D-004 | OBS 28–30.x responses without UUID fields failed typed deserialization | Raw WebSocket v5 fallback for affected read requests | `raw_obs_request` tests + live OBS 30.0.2 run |
| D-005 | `obws` strict version gate rejected OBS < 30.2 / obs-websocket < 5.5 | `DangerousConnectConfig` bypasses library gate; RPC version check stays | transport tests + live OBS 30.0.2 |
| D-006 | Overlay ticker/intermission inserted scores via `innerHTML` unescaped | Normalized and escaped all scores/names; numeric coercion for scores | browser E2E `overlay_escaping_no_injection` |
| D-007 | Scorebug froze stale match on Program when snapshot had no matches | Empty state clears boost row, hides scorebug, sets `empty` class; ticker clears | browser E2E `empty_matches_and_missing_team_fields` |
| D-008 | Overlay renderers crashed on malformed match/team/clock objects | Snapshot normalization with defaults for teams, clock, heat, players, lower third | browser E2E `malformed_snapshot_rejected_safely` + no page errors |
| D-009 | Touch page overflowed horizontally at 390 px (PIN input min-width) | `min-width: 0; width: 100%` on PIN/tel input | browser E2E mobile overflow check |
| D-010 | No visible keyboard focus ring on touch/Director buttons | `:focus-visible` rules in touch page and Director CSS | browser E2E focus outline checks (2 px) |
| D-011 | Tauri shell did not emit the audio cue / persist DB according to contract; touch pad id and MIDI map drift | Commands/lib fixes, pad id fix in touch page, MIDI map aligned in Doctor view | `obs_bridge_tests`, `cargo test --workspace` |
| D-012 | Pro replay deck queued duplicate event IDs and had no explicit bounded retry/state errors | Idempotent event check, `retry_failed`, `ReplayStatus::as_str`, typed errors | Pro `pro-plugin` 30 tests (see Pro ledger) |

## 5. Blockers and honest gaps

| Gate | Status | Exact missing prerequisite |
| --- | --- | --- |
| Native Windows Tauri runtime, OBS/audio integration, NSIS/MSI packaging, install/upgrade/rollback/uninstall, 30-minute Windows soak | `blocked` | No authorized native Windows runner or interactive Windows VM. Hosted Windows was refused HTTP 422 on the current Buildkite plan; do not retry or upgrade. Cross-compile is compile/link only. Kit: `docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md`, `scripts/native-windows-acceptance.ps1`. |
| Physical Stream Deck HID, MIDI controller, real audio output, Companion hardware, LAN/Tailscale touch devices, VDO.Ninja | `blocked` | No physical equipment or audio device in the cloud VM. Manual script: `docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md`. |
| Real audible soundboard playback in Tauri | `blocked` | No audio device; CI uses simulated backend. No shipped `sfx/*.wav` files in repo. |
| Signed installers / release artifacts | `blocked` | No signing credentials; no Windows packaging host. No signed or unsupported package is claimed. |
| Provider-side Cloudflare/Stripe live checks | `blocked` (not run by design) | No production bindings or live payment credentials were used or changed. |
| Mid-operation OBS kill / cable-pull on live OBS | `fixture_verified` only | Mock transport and offline fail-closed cover it; a live mid-operation kill run was not executed. |
| Independent final audit | see `CANDIDATE-RECEIPT.md` | Auditor runs after commit/push; findings handled there. |

## 6. Release decision

- **GO for owner review of the Linux-verified candidate** on branch
  `continuation/broadcast-acceptance-20261228`.
- **NO-GO for release / merge to `main`** until: native Windows acceptance kit
  runs on an authorized Windows runner/VM, physical device scripts run, and the
  independent auditor has no unresolved release-blocking findings.
- No merge, tag, release, or production deploy was done. Owner approval is
  required for those actions.

## 7. Next actions

1. Review the candidate commit/build receipt (`docs/acceptance/CANDIDATE-RECEIPT.md`)
   and Buildkite result on the continuation branch.
2. Provide an authorized native Windows runner/VM (or AWS BuildBox access if
   supplied) and run `docs/acceptance/NATIVE-WINDOWS-ACCEPTANCE.md`.
3. Run `docs/acceptance/MANUAL-DEVICE-ACCEPTANCE.md` on the production PC with
   real OBS, audio, Stream Deck/MIDI, and touch devices.
4. Resolve auditor findings (if any), then request owner authorization for
   main merge/tag/release/deploy.
