# HABIFF CAST — Native Windows Acceptance Kit

This kit defines the native Windows acceptance gate for the public open-core
`habiff-cast` repository (v1.0.0, base commit `a522f01`, branch
`continuation/broadcast-acceptance-20261228`). It is written so an owner or a
runner operator can execute the gate later with no extra design work.

## 0. Status and scope

| Item | Value |
| --- | --- |
| Repository | `vyva360-byte/habiff-cast` (public, MIT OR Apache-2.0) |
| Verified base commit | `a522f01fcda56ebeae86abe15e29a6baf0baadf7` (tree `773fb3e5a1eba52f82b377260cef22c5cab49241`) |
| Native Windows gate | **BLOCKED** — no authorized Windows runner exists today |
| Blocking evidence | Buildkite hosted queue create for `windows-medium` returned HTTP 422 `Windows machine type is not available for this organization`. The org queue list has `linux-small`, `linux-medium`, `linux-large` and macOS queues only. No Windows queue and no Windows agent exist. |
| Cross-compile receipt (NOT native proof) | Buildkite builds #3 and #4: Linux lane `VERIFY_ALL_OK`, Windows lane `WINDOWS_CROSS_CHECK_OK` (`cargo xwin check` + `cargo xwin test --no-run` for `x86_64-pc-windows-msvc`). This proves compile and link only. It does not run Tauri, OBS, audio, HID, MIDI, installers or the UI. |

Smallest action to unblock: connect one self-hosted Windows machine to the
existing `habiff-cast` Buildkite pipeline with queue `windows-medium`
(section 1.1), or upgrade the Buildkite plan and create the hosted Windows
queue. Then run `scripts/native-windows-acceptance.ps1` and the manual items
in sections 3, 4 and 5. Do not create a second pipeline and do not retry
GitHub Actions (the account billing lock is unchanged).

### Known implementation facts that affect acceptance

Read these before you record a FAIL. Each one is true of the source at the
candidate commit.

1. **No disk persistence in the Tauri shell.** `AppState::new()` opens an
   in-memory SQLite database seeded with the four demo matches. Teams, roster
   locks, replays, events and VDO rooms made in the UI do not survive an app
   restart. The install/update sections below therefore check and record this
   gap; they must not be reported as "settings preserved".
2. **Installers do not bundle sidecars.** `apps/desktop/src-tauri/tauri.conf.json`
   has no `externalBin` or `resources` entry. MediaMTX and FFmpeg are not
   shipped in the MSI/NSIS. The Doctor check `sidecar_checksums` is `SKIPPED`
   when no `sidecars/sidecars.json` exists. The `cast-bootstrap` sidecar
   supervisor and checksum verifier exist and are unit-tested, but the Tauri
   runtime does not start sidecars in this build.
3. **TAKE audio cue is recorded, not audible.** Every TAKE receipt records
   `audio_cue:SFX_REDZONE_WHIP` as the last macro step. The command core does
   not play that pad on TAKE. Soundboard pads play only from the pad buttons,
   touch `SFX HORN` and hardware actions. Record this as a gap if the blueprint
   item "audio cue on TAKE" is required.
4. **PANIC restore state is in memory only.** `clear_panic()` restores the
   previous Program scene only in the same app process that engaged panic. If
   the app restarts while OBS sits on the standby scene, the new process does
   not know the previous scene. Restore OBS Program by hand after a crash.
5. **Touch SFX "RedZone Whip" does not resolve in the Tauri shell.** The touch
   page sends `pad_id: "whoosh"`, which the Tauri command maps to `sfx-whoosh`.
   The default bank has `sfx-redzone-whip`, not `sfx-whoosh`. `SFX HORN`
   (`horn` -> `sfx-goal-horn`) is correct. Record `whoosh` as a defect.
6. **MIDI recommended map in the UI differs from the runtime bindings.** The
   Doctor view lists Note 36/37/38/40 and CC 7/1 as a "recommended map". The
   runtime in `src/runtime.rs` binds Note 60 (TAKE), 61 (PANIC) and 62
   (REPLAY) on channel 1 (zero-based channel 0). There is no binding editor.
7. **Touch page in the Tauri shell listens on loopback only.** The shell binds
   the overlay host to `127.0.0.1:4880`. A LAN or Tailscale tablet can reach
   the touch page only when the standalone `cast-server --bind 0.0.0.0:4880`
   runs, and that standalone hub is the demo hub, not the Tauri Director/OBS
   state. See `MANUAL-DEVICE-ACCEPTANCE.md`.
8. **Unsigned release only.** No Authenticode signature, no updater manifest,
   no `latest.json`. `unsigned-release.json` states `signed: false` and
   `signature_type: "none"`. Never describe the artifacts as signed.
9. **Automated chaos gate G3 uses the mock OBS transport.** When port 4455 is
   open it records `obs_port_4455_open=true`, but it still runs the
   deterministic mock drill suite. Real OBS checks are manual (section 3).

---

## 1. Runner recipe

### 1.1 Option A — self-hosted Buildkite agent on queue `windows-medium`

Machine requirements:

- Windows 11 x64 (or Windows Server 2022/2025 x64 with Desktop Experience).
  The agent must run in an **interactive logged-in desktop session** (for
  example a scheduled task or auto-logon user session). Do not run it as a
  Windows service in session 0: OBS, WebView2 and audio do not work there.
- 4+ vCPU, 8 GB RAM minimum (16 GB recommended), 40+ GB free disk.
- DirectX-capable GPU for real OBS/WebView2 (NVIDIA GPU with NVENC for the
  Doctor NVENC/AV1 probe; without NVENC that Doctor check fails and is
  recorded as FAIL on the rig).
- Network access to GitHub, nodejs.org/npm, crates.io, Buildkite and (first
  installers only) the Tauri WiX/NSIS tooling.
- A physical monitor or virtual display adapter is recommended so the desktop
  stays at 1920x1080 or higher.

Install these tools (PowerShell 7, elevated once):

```powershell
# Git for Windows (includes git in PATH)
winget install --id Git.Git -e --source winget
# PowerShell 7
winget install --id Microsoft.PowerShell -e --source winget
# Node.js 24 x64 — install from https://nodejs.org or winget, then verify >= v24
node --version
# pnpm 10.28.0 (matches package.json packageManager)
npm install -g pnpm@10.28.0 --no-fund --no-audit
pnpm --version
# Rust stable MSVC toolchain + Windows target
# Install "Visual Studio Build Tools 2022" with "Desktop development with C++"
# (MSVC v143 + Windows 10/11 SDK) first, then:
winget install --id Rustlang.Rustup -e --source winget
rustup default stable-x86_64-pc-windows-msvc
rustup target add x86_64-pc-windows-msvc
rustc --version
cargo --version
# WebView2 Evergreen Runtime is present on Windows 11. Check it:
Get-ItemProperty 'HKLM:\SOFTWARE\WOW6432Node\Microsoft\EdgeUpdate\Clients\{F3017226-FE2A-4295-8BDF-00C3A9A7E4C5}' -ErrorAction SilentlyContinue
# Buildkite agent (install per Buildkite docs; do NOT put the agent token in any repo file)
# Agent tags must include queue=windows-medium. Verify:
buildkite-agent --version
```

Buildkite agent configuration (agent config file, not the repository):

- `tags = "queue=windows-medium,os=windows,arch=amd64,desktop=interactive"`
- `build-path`, `hooks-path` leave at defaults unless your org requires them.
- Add the pipeline step below only after the agent is online. The current
  `.buildkite/pipeline.yml` has two Linux-hosted steps (`linux-verify`,
  `windows-cross-check`); do not remove them. Add a third step:

```yaml
  - key: windows-native
    label: ":windows: Native Windows acceptance"
    agents:
      queue: windows-medium
    timeout_in_minutes: 180
    command: pwsh -NoProfile -File scripts/native-windows-acceptance.ps1
    artifact_paths:
      - "reports/native-windows/**/*.json"
      - "reports/native-windows/**/*.md"
      - "reports/native-windows/**/artifacts/*"
```

Checkout rules:

- Let Buildkite check out the pipeline commit. Record the exact values:
  `git rev-parse HEAD`, `git rev-parse HEAD^{tree}`, `git status --porcelain`
  (must be empty). Put them in the report: the script does this for you.
- Never run this gate on `main` unless the owner names that exact commit.
- If you also run the private Pro checks (section 6), check out
  `vyva360-byte/habiff-cast-pro` at its exact commit as a sibling directory
  named `habiff-cast-pro` next to `habiff-cast` (for example
  `C:\agent\builds\habiff-cast\..\habiff-cast-pro`). Use a Buildkite agent
  environment secret for the clone token. Never log or commit the token.

### 1.2 Option B — Buildkite hosted Windows (after plan upgrade)

After a Trial, Pro or Enterprise plan is active:

1. Create a hosted queue `windows-medium` in the Default cluster (API:
   `POST /v2/organizations/vyva/clusters/d4ea8258-b376-4f5a-9588-21061f4ede1b/queues`).
2. Add the same `windows-native` step as in 1.1.
3. Hosted Windows runners are non-interactive. They can run the automated
   script, MSI/NSIS bundles and `cargo test --workspace`, but they cannot
   prove real OBS scenes, audio output, HID/MIDI devices or a visible Tauri
   window. Keep sections 3, 4 and 5 on a real desktop.

### 1.3 Exact native command sequence (PowerShell 7, from the repo root)

```powershell
# 0. Identity of the checkout under test
git rev-parse HEAD
git rev-parse "HEAD^{tree}"
git status --porcelain

# 1. Toolchain gate (must all succeed)
node --version                 # expect v24.x (Node 22+ accepted by README)
pnpm --version                 # expect 10.28.0
rustc --version                # expect stable x86_64-pc-windows-msvc
cargo --version
rustup target list --installed # expect x86_64-pc-windows-msvc

# 2. JavaScript dependencies + static gates
pnpm install --frozen-lockfile
node scripts/check-licenses.mjs
pnpm --filter habiff-cast-desktop build
Test-Path apps/desktop/dist/index.html   # must be True

# 3. Full Rust workspace tests on native Windows
cargo test --workspace --locked

# 4. Optional explicit desktop target run (same host target on Windows)
cargo test -p habiff-cast-desktop --locked --target x86_64-pc-windows-msvc -- --nocapture

# 5. Rig preflight (read-only JSON; rig warnings do not fail the build tools)
pwsh -NoProfile -File scripts/preflight.ps1 -Json

# 6. Unsigned Windows MSI + NSIS (tauri.conf.json targets ["msi","nsis"])
#    tauri.conf.json runs "pnpm build" before compiling the frontend.
pnpm --filter habiff-cast-desktop exec tauri build
Get-ChildItem target/release/bundle/msi/*.msi
Get-ChildItem target/release/bundle/nsis/*.exe

# 7. Full 30-minute chaos/soak gate (default = 1800 s; never -Quick for acceptance)
pwsh -NoProfile -File scripts/run-broadcast-chaos-qa.ps1
```

All-in-one wrapper: `pwsh -NoProfile -File scripts/native-windows-acceptance.ps1`
(switches and outputs in section 2). The wrapper runs steps 0–7 and writes the
JSON/Markdown report.

Notes:

- `--locked` requires the committed `Cargo.lock` (present at the repo root)
  and fails if Cargo would need to change it.
- Step 6 downloads the Tauri WiX and NSIS tooling on first use; allow network
  access or pre-seed the Tauri cache. The first build compiles the full Tauri
  workspace in release mode and takes several minutes.
- Output paths used by the repository scripts: MSI in
  `target/release/bundle/msi/*.msi`, NSIS in `target/release/bundle/nsis/*.exe`
  (see `habiff-cast-pro/scripts/verify-release.ps1` and
  `habiff-cast-pro/.github/workflows/release.yml`).

---

## 2. Automated native script

`scripts/native-windows-acceptance.ps1` (PowerShell 7, Windows only):

| Switch | Effect |
| --- | --- |
| `-SkipInstallers` | Skip the Tauri MSI/NSIS build and artifact collection |
| `-SkipChaos` | Skip the chaos harness |
| `-SkipObs` | Skip the OBS/preflight environment probe |
| `-ChaosSeconds <n>` | Flood duration for the chaos harness (default 1800 = full 30 min) |
| `-OutputDir <path>` | Report root (default `reports/native-windows`) |
| `-ObsExe <path>` | OBS executable to inspect (default `C:\Program Files\obs-studio\bin\64bit\obs64.exe`) |

Each run writes a new folder `reports/native-windows/run-<UTC>/` with:

- `native-windows-acceptance-<UTC>.json` and `.md` — the machine-readable and
  human-readable report (commit, tree, toolchain, OBS probe, every step with
  status and seconds, test counts, artifact hashes).
- `logs/` — full output log per step.
- `artifacts/` — copied MSI/NSIS (unless skipped), `SHA256SUMS.txt` and
  `unsigned-release.json` (with `signed: false`, `signature_type: "none"` and
  per-file SHA-256, byte size and Authenticode status).
- `chaos-qa/` — chaos harness JSON/Markdown report (unless skipped).

Exit code: `0` and `NATIVE_WINDOWS_ACCEPTANCE_OK` when no step is `FAIL` or
`NOT_RUN`; `1` and `NATIVE_WINDOWS_ACCEPTANCE_FAILED` otherwise; `2` when not
run on Windows. A step that is `SKIP` because of a switch does not fail the
run, but the report marks the run as **partial** and lists what is missing.

Acceptance item map (automated part):

| ID | Acceptance item | Automated by | Manual part |
| --- | --- | --- | --- |
| WIN-01 | Exact checkout identity | script metadata (`commit`, `tree`, `dirty`) | — |
| WIN-02 | Toolchain versions pinned (Node 24, pnpm 10.28.0, Rust MSVC) | script `ENV-01` | — |
| WIN-03 | Frozen lockfile install | script `BUILD-01` | — |
| WIN-04 | License/contamination scan | script `BUILD-02` | — |
| WIN-05 | Frontend typecheck + production build | script `BUILD-03` | — |
| WIN-06 | Full native Rust workspace tests (all crates, Tauri deps compiled) | script `TEST-01` | — |
| WIN-07 | Rig preflight + OBS install/port probe | script `OBS-01` | OBS-01..03 |
| WIN-08 | Unsigned MSI + NSIS build, checksums, unsigned-release.json | script `INST-01` | INST-01..06 |
| WIN-09 | 30-minute chaos/soak harness (mock OBS drill + telemetry flood + sidecars) | script `CHAOS-01` | OBS-xx, section 5 |
| WIN-10 | Real OBS TAKE/PANIC/replay behavior | — (unit + mock only in CI) | OBS-04..16 |
| WIN-11 | Fresh install / launch / update / rollback / uninstall | — | section 4 |
| WIN-12 | 30-minute live app + OBS soak and performance budgets | — | section 5 |
| WIN-13 | HID / MIDI / audio output / Companion / VDO / LAN touch | — | `MANUAL-DEVICE-ACCEPTANCE.md` |

---

## 3. Real OBS Studio acceptance

### 3.1 Install and configure OBS (exact names matter)

1. Install OBS Studio 28 or newer (30.x is the tested line).
   `winget install --id OBSProject.OBSStudio -e` or the installer from
   obsproject.com. Verify:
   `(Get-Item 'C:\Program Files\obs-studio\bin\64bit\obs64.exe').VersionInfo.ProductVersion`.
2. Start OBS. Open Settings -> Output -> Replay Buffer: enable it, set maximum
   replay time to 15 s or more, note the replay file path. Open Settings ->
   Video: base and output resolution 1920x1080.
3. Tools -> WebSocket Server Settings: enable the WebSocket server, port 4455.
   Set a password only if you will also set `HABIFF_CAST_OBS_PASSWORD`. Keep
   the password out of screenshots and logs.
4. Create **Studio Mode**: the bridge enables it itself; for manual checks you
   may also enable it in OBS.
5. Create a scene collection for the test with these exact names:
   - Scenes: `Director - Match 1`, `Director - Match 2`, `Director - Match 3`,
     `Director - Match 4` (the bridge maps match id `mN` to
     `Director - Match N`; env `HABIFF_CAST_OBS_SCENE_PREFIX` changes the
     prefix, default `Director - Match `). Add `Director - Match 5` and up only
     if the Director has those matches.
   - Scene: `STANDBY / INTERMISSION` (env `HABIFF_CAST_OBS_STANDBY_SCENE`
     overrides it).
   - Inputs (names are matched exactly):
     - `Observer SRT 01` — **Media Source** (the bridge writes its settings:
       `input = srt://observer-NN:8890`, `restart_on_active = true`,
       `close_when_inactive = false`).
     - `Desktop Capture` and `Game Capture` — capture sources present in the
       match scenes; PANIC mutes them when they exist.
     - `Host Mic 1`, `Host Mic 2`, `Soundboard Bus` — audio inputs (for example
       Audio Input Capture). All three must exist and be unmuted for PANIC to
       succeed. PANIC fails closed before any cut if one is missing.
   - Transition: `Habiff Stinger`. The TAKE macro selects it and sets its
     duration to 450 ms at take time.
6. Add Browser Sources in the match scenes (and the intermission scene) that
   point at the local overlays:
   `http://127.0.0.1:4880/overlay/scorebug`,
   `http://127.0.0.1:4880/overlay/ticker`,
   `http://127.0.0.1:4880/overlay/intermission`,
   `http://127.0.0.1:4880/overlay/lower-third`
   (1920x1080, transparent background). Set OBS Program to `Director - Match 1`
   by hand before the first TAKE: the app starts with `m1` on Program and `m2`
   on Preview, and loading Preview in the UI does not change OBS.
7. Optional: if you want MediaMTX/FFmpeg sidecars, place a `sidecars` folder
   next to the working directory with `sidecars.json` in the format
   `{ "sidecars": [ { "name", "file_name", "url", "sha256" } ] }`. The
   installers do not include this folder.

### 3.2 Environment variables (set before starting the app)

| Variable | Default | Meaning |
| --- | --- | --- |
| `HABIFF_CAST_OBS_HOST` | `127.0.0.1` | OBS WebSocket v5 host |
| `HABIFF_CAST_OBS_PORT` | `4455` | OBS WebSocket v5 port |
| `HABIFF_CAST_OBS_PASSWORD` | unset | OBS WebSocket password (optional) |
| `HABIFF_CAST_OBS_STANDBY_SCENE` | `STANDBY / INTERMISSION` | PANIC scene |
| `HABIFF_CAST_OBS_SCENE_PREFIX` | `Director - Match ` | Match scene prefix |
| `HABIFF_CAST_OBS_OBSERVER_SOURCE` | `Observer SRT 01` | Observer media source |
| `HABIFF_CAST_ADAPTERS` | `webhook,cs2,sos,lol` | Telemetry adapters to start (`none` disables) |
| `HABIFF_CAST_WEBHOOK_BIND` | `127.0.0.1:49702` | Generic webhook receiver bind |
| `HABIFF_CAST_CS2_GSI_BIND` | adapter default | CS2 GSI receiver bind |
| `HABIFF_CAST_SOS_URL` | `ws://127.0.0.1:49122` | BakkesMod SOS URL |
| `HABIFF_CAST_MIDI_PORT` | first MIDI port | MIDI input port name |
| `HABIFF_CAST_LICENSE_PUBKEY` | embedded key | License public key override |

The OBS bridge timeout is 10 s per job (`OBS_BRIDGE_TIMEOUT`), plus 0.5 s reply
grace. The desktop config allows 3 connect attempts: after attempt 1 and 2 it
sleeps 150 ms, then 300 ms (`reconnect_base_ms=150`, `reconnect_max_ms=1000`).

### 3.3 Launch

- Dev shell: `pnpm --filter habiff-cast-desktop tauri dev` from the repo root.
- Installed build: start `Habiff Cast` from the Start menu (section 4).
- In dev, the console prints:
  - `OBS_BRIDGE attached 127.0.0.1:4455 (stinger `Habiff Stinger`@450ms, standby scene `STANDBY / INTERMISSION`)`
  - `CAST_SERVER_LISTENING http://127.0.0.1:4880 PIN=<6 digits> TOUCH=http://127.0.0.1:4880/touch`
  Record the URL. Do not copy the PIN into evidence.
- The header badge shows the OBS state: `OBS SIMULATED` (no bridge),
  `OBS BRIDGE` (bridge attached, no successful call yet), `OBS LIVE` (last
  call succeeded), `OBS ERROR` (last call failed).

Evidence folder for this section: `reports/native-windows/manual/obs/`.
Use one note per item (`OBS-04.md`) with a screenshot, the OBS readback, the
UI state and pass/fail. Never include the PIN, password or tokens.

### 3.4 OBS acceptance matrix

For every "OBS readback" item, verify in the OBS window itself (scene name
under Program/Preview, transition name, media source properties, mixer mute
icons, Output -> Replay Buffer status) or with an OBS WebSocket v5 client. Do
not rely on the Director UI alone: the point is that UI and OBS agree.

| ID | Action | Expected result | How to verify | Evidence |
| --- | --- | --- | --- | --- |
| OBS-01 | Start app with OBS open and WebSocket enabled, no command yet | Badge `OBS BRIDGE` (enabled, not yet connected). OBS shows `Director - Match 1` as Program. Overlay host `:4880` answers `/health` with 200 | Screenshot of badge; `Invoke-RestMethod http://127.0.0.1:4880/health` | badge + health JSON |
| OBS-02 | Click match `m2` in the RedZone grid (Preview) | UI Preview shows match 2; UI Program stays match 1. OBS is NOT changed by preview loading (Program and Preview scenes unchanged) | Screenshot UI and OBS before/after | screenshots |
| OBS-03 | Press TAKE (Enter or button) with preview = match 2 | OBS: transition set to `Habiff Stinger` (450 ms), Preview scene `Director - Match 2`, `Observer SRT 01` input = `srt://observer-02:8890` (port 8890 added because the feed has no port), Studio transition fires, Program scene becomes `Director - Match 2`. UI: Program = match 2, Preview = match 1, badge `OBS LIVE`. Overlay scorebug shows match 2 teams/score. Event log: `ATOMIC TAKE ... OBS stinger fired ...`, payload `obs.applied=true`, `obs.steps` = `set_transition:Habiff Stinger@450ms`, `preview_scene:Director - Match 2`, `observer_source:Observer SRT 01=srt://observer-02:8890`, `trigger_studio_transition`, `overlay_switch:m2`, `audio_cue:SFX_REDZONE_WHIP` | OBS Program/Preview readback + Media Source properties + transition duration; UI screenshots; OBS transition visible (~450 ms stinger). Check `/api/snapshot` Program id = `m2` | screenshots, event text, timing note |
| OBS-04 | Run automated unit checks for SRT mapping and scene naming (no real OBS needed): `cargo test -p habiff-cast-desktop -- srt_url_gets_ingest_port_only_when_missing scene_mapping_uses_match_number obs_helpers_map_scene_and_srt_feed` | All 3 tests pass. Cases: `m2` -> `Director - Match 2`; `srt://observer-02` -> `srt://observer-02:8890`; explicit port `srt://observer-02:9000` unchanged; host+path `srt://relay.example/live?x=1` -> `srt://relay.example:8890/live?x=1`; `https://...` unchanged. The demo matches all omit a port, so real-OBS TAKE shows the added `:8890`; explicit-port and non-SRT pass-through are unit-verified only in this build (there is no UI to edit a match source) | Run command, capture output; on real OBS read OBS-03 Media Source properties | test log + OBS-03 screenshot |
| OBS-05 | TAKE audio cue | Receipt lists `audio_cue:SFX_REDZONE_WHIP` (see OBS-03 steps). **Known gap:** no audible cue plays from TAKE; pads play only from soundboard/touch/hardware. Record "recorded only" and FAIL the audible-cue requirement | Listen during TAKE; check `obs.steps` | note + event text |
| OBS-06 | Press R (or Replay button) to tag a replay | UI adds a replay clip (`clip-xxxxxxxxxx`, 15 s default, slow-mo queued) and a `ReplayTagged` event. OBS SaveReplayBuffer is called; with Replay Buffer enabled a new file appears in the configured replay folder. Badge `OBS LIVE`. Pressing R 5 times quickly makes 5 distinct clip rows (no duplicate id) | OBS Output -> Replay Buffer / folder listing; UI replay queue; event log | screenshots, file listing |
| OBS-07 | Press R with OBS Replay Buffer disabled, or while OBS is closed | Fail-soft: the local clip row and event stay; `obs.last_error` is set; badge `OBS ERROR`; no crash; UI stays responsive | OBS readback + UI badge + event text | screenshot + note |
| OBS-08 | Press P (PANIC) while live on match 2 | OBS Program jumps straight to `STANDBY / INTERMISSION`; `Desktop Capture` and `Game Capture` are muted (if present); `Host Mic 1`, `Host Mic 2`, `Soundboard Bus` are unmuted; UI shows `PANIC STANDBY` banner and panic state on overlays; event payload `obs.applied=true`, `previous_scene=Director - Match 2`, `standby_scene=STANDBY / INTERMISSION`, `global_bus_live=true`; badge `OBS LIVE` | OBS Program + mixer mute icons; overlay `/overlay/intermission` or scorebug panic state; event payload | screenshots + event text |
| OBS-09 | PANIC fail-closed precheck: rename or delete `STANDBY / INTERMISSION`, or mute/remove `Host Mic 2`, then press P on a fresh Program | Error shown; **no cut** (OBS Program unchanged, no source muted); UI `panic_active` stays false; event `OBS PANIC CUT FAILED ... Panic not engaged · Program unchanged`; badge `OBS ERROR`. Restore the scene/input and repeat: succeeds | OBS readback + UI + event | screenshots + note |
| OBS-10 | Clear PANIC: press P again | OBS Program returns to the previous scene (`Director - Match 2`); sources muted by panic are unmuted; global bus inputs unmuted; UI banner clears; overlay panic false; event `PANIC CLEARED ... obs.applied=true` (`restored_scene`), `global_bus_live=true`; badge `OBS LIVE` | OBS Program + mixer; UI; event | screenshots + event text |
| OBS-11 | Clear PANIC while OBS is down: engage PANIC, close OBS, press P | Error; **panic stays engaged** in UI and overlays; event `OBS PANIC CLEAR FAILED ... Panic stays engaged`; badge `OBS ERROR`. Restart OBS, press P again: restore succeeds and matches OBS | UI screenshot, event, then OBS readback after retry | screenshots + timing |
| OBS-12 | OBS offline at startup: close OBS, start app, TAKE | Fails in about 0.5–1.5 s (3 connect attempts with 150/300 ms backoff plus connect time), not 10 s of UI freeze. UI Program and Preview unchanged. Event `OBS TAKE FAILED ... Program stays on ...`. Badge `OBS ERROR`. No automatic retry. Start OBS, TAKE again: succeeds, badge `OBS LIVE` | Stopwatch/console timestamps; UI screenshots before/after; event text | screenshots + timings |
| OBS-13 | Partial failure after individual OBS calls: temporarily rename `Director - Match 2` (precheck) then TAKE | Precheck fails before any mutation: OBS transition, Preview scene and `Observer SRT 01` stay unchanged; UI Program unchanged; event names `missing scene`. Restore the scene name | OBS readback (transition name, preview scene, source settings) + UI | screenshots + note |
| OBS-14 | Drop connection mid-TAKE (close OBS right after pressing TAKE), timeout, dropped response, lost confirmation | Either a transport error or, if OBS goes silent, the worker deadline fires after 10 s (+0.5 s grace) and cancels the future, disconnects and returns `OBS ... timed out after 10000 ms; the operation was cancelled and OBS state may be partial`. UI stays fail-closed: Program does not change locally. OBS may be partly changed — check OBS by hand and reconcile. Badge `OBS ERROR`. The next command reconnects; the failed action is never retried automatically | OBS readback vs UI; event text; elapsed time | screenshots + timings + explicit "OBS actual scene" note |
| OBS-15 | Stale snapshot / duplicate or concurrent commands: press TAKE twice quickly; press Enter and P together; press TAKE while panic is engaged; press TAKE when preview equals program | Commands are serialized by one operation lock. The second TAKE returns `no preview match is loaded` (or `that match is already on program`) and does not change OBS or UI. TAKE while panic is active returns `panic standby is active; clear it before editing the program match` with no OBS call. No interleaved OBS requests; UI and OBS still agree after the burst | UI error toast, event log order, OBS readback | screenshots + event order |
| OBS-16 | Restart during PANIC; and reconnect after OBS restart | Known limit: after an app restart, UI shows panic not active while OBS is still on `STANDBY / INTERMISSION`. Pressing P then records the standby scene as "previous" (`obs_panic_not_active` path applies when OBS panic was not active). Operator must set OBS Program back to the match scene by hand before further TAKEs. Record the mismatch honestly; verify the next TAKE after manual restore puts UI and OBS back in agreement | OBS readback + UI after restart; event log | screenshots + note |

Additional OBS checks worth recording (no separate ID needed): TAKE with
`HABIFF_CAST_OBS_PASSWORD` set (success), wrong password (fail closed, badge
`OBS ERROR`), `HABIFF_CAST_OBS_STANDBY_SCENE` override, `HABIFF_CAST_OBS_OBSERVER_SOURCE`
override, and touch TAKE/PANIC from `http://127.0.0.1:4880/touch` (the touch
page drives the same OBS-aware commands as the UI).

---

## 4. Installer, install, update, rollback, uninstall, recovery

Use a clean Windows VM (or two: one for MSI, one for NSIS). Snapshot it first
so the run is repeatable. Verify hashes before you install:
`Get-FileHash <file> -Algorithm SHA256` must equal `SHA256SUMS.txt` and the
hash in the JSON report. Confirm `unsigned-release.json` says `signed: false`,
`signature_type: "none"`. Check each artifact with
`Get-AuthenticodeSignature <file>` and record the real status (expect
`NotSigned`). Do not install anything you did not hash.

| ID | Step | Commands / actions | Expected result | Evidence |
| --- | --- | --- | --- | --- |
| INST-01 | Artifact identity | Compare file names, byte sizes and SHA-256 with `artifacts/SHA256SUMS.txt`, `unsigned-release.json` and the JSON report | All match. One `.msi` and one `.exe` (NSIS). Authenticode status `NotSigned` | hash output + JSON |
| INST-02 | Fresh MSI install | `msiexec /i "<msi>" /l*v msi-install.log` (or double-click). Record install path from Apps & Features / Start menu | Installer exits 0; `Habiff Cast` entry exists; start menu shortcut launches `Habiff Cast.exe`; log has no rollback | install log, screenshot |
| INST-03 | Fresh NSIS install (second VM) | Run `<nsis>.exe` (silent: `<nsis>.exe /S`); record install folder | Exits 0; shortcut launches app; record the real folder (per-user or per-machine depends on the installer mode) | screenshot + folder path |
| INST-04 | First launch and onboarding | Start app. Read the window and the Dependency Doctor tab; run preflight in app | Window opens (title `Habiff Cast — Director Deck`, 1440x900 default, min 1180x720). Footer shows `v1.0.0 · MIT / Apache-2.0 CORE`. Overlay host answers on `127.0.0.1:4880/health`. Doctor shows all 10 checks (`os_gpu`, `obs_install`, `obs_ws_v5`, `nvenc_av1`, `bakkesmod_sos`, `virtual_audio`, `overlay_port`, `webrtc_port`, `srt_port`, `sidecar_checksums`). With OBS configured: `obs_install` PASS, `obs_ws_v5` PASS; `sidecar_checksums` is SKIPPED without a sidecars folder | screenshots of window, footer, Doctor |
| INST-05 | OBS configured vs unconfigured | Run one TAKE with OBS open and OBS closed | Configured: OBS moves Program as in OBS-03. Unconfigured/closed: TAKE fails closed in ~0.5–1.5 s, Program unchanged, UI responsive, badge `OBS ERROR` | screenshots + timings |
| INST-06 | Offline first run | Disconnect network; start app; run TAKE/PANIC/replay with OBS local; open overlays and touch page on loopback | App starts, overlays render, OBS actions work locally, license falls back offline without blocking the UI (footer license badge shows fallback/grace state as designed) | screenshots |
| INST-07 | Data created in UI | Create a team or edit a roster lock, generate a VDO room, add a replay, change watermark | UI shows the change and DB-backed lists update in-session | screenshots |
| INST-08 | Restart persistence (known gap) | Close and reopen app; check INST-07 data | **Expected today: all INST-07 changes are gone** (in-memory seeded DB, `AppState::new()`). Record FAIL against the "preserved user settings" requirement, with the observation. Do not write PASS | before/after screenshots |
| INST-09 | Update / reinstall over existing | Close app, install the same artifact again (repair/overwrite) on top | Installer exits 0; app launches; version still v1.0.0; no leftover processes; INST-08 gap still applies. A newer version is not part of this candidate — record "no newer artifact available" | logs + screenshots |
| INST-10 | Rollback | Install a prior release artifact over the candidate (only if the owner supplies a prior MSI/NSIS from releases). With no prior artifact, record BLOCKED ("no prior signed-off artifact supplied") | If supplied: prior version launches and behaves; user data state recorded | logs |
| INST-11 | Uninstall (MSI and NSIS) | MSI: `msiexec /x "<msi>" /qn` or Apps & Features. NSIS: run the uninstaller in the install folder (silent `/S`) | Uninstaller exits 0; `Habiff Cast.exe` gone; no `Cast`/`Habiff` process left; port 4880 closed; note whether `%APPDATA%`/`%LOCALAPPDATA%` app data was removed | screenshots, `Get-Process`, `Test-NetConnection 127.0.0.1 -Port 4880` |
| INST-12 | Reinstall after uninstall and data preservation | Reinstall same artifact; check INST-07 data if it existed | App installs and starts. Because INST-08 is already not persistent, record preserved data as NOT MET unless a later build adds persistence | screenshots |
| INST-13 | Failure recovery: corrupt state file | Back up any file under the app data folder; corrupt it (write garbage); start app; restore backup; start again | Record what happens (clean start, error dialog, or crash). The app must not enter a crash loop with no way out. Restore backup must bring back the previous state where applicable | screenshots/logs |
| INST-14 | Recovery: port 4880 busy | Start another listener on 4880, then start app | UI window still opens. Console/dev log shows `overlay server bridge failed`; overlays/touch unavailable until the port is free. Record exact visible behavior (release build has no console; check Doctor `overlay_port` FAIL) | screenshot + netstat |
| INST-15 | No false signing/download claims | Read README/About/footer/RELEASE notes of the artifact | No text claims the build is signed, has an updater, or auto-updates. `createUpdaterArtifacts` is false in `tauri.conf.json`; no `latest.json` is produced | note |

Uninstall commands depend on the installed product code (MSI) and the
uninstaller name (NSIS). Record the exact command you used and its output.

---

## 5. 30-minute soak and performance budgets

Run on the Windows rig with OBS configured and the app open (installed build
or `tauri dev`).

1. **Chaos harness (full):**
   `pwsh -NoProfile -File scripts/run-broadcast-chaos-qa.ps1`
   This runs G1 (`cast-fleet-sim --matches 4 --seconds 1800`) for 30 minutes,
   then G2 overtime torture, G3 OBS drop/panic drill (mock transport; records
   `obs_port_4455_open`), G4 offline overlays/license/server, G5 sidecar
   no-orphan test and Pro replay tests when the sibling repo is present.
   Acceptance: report `overall: READY`, all five gates `PASS`, and
   `flood_seconds: 1800`. A gate that reports `SKIP` is not a pass.
2. **Live app + OBS soak (30 minutes):** with OBS recording and Replay Buffer
   on, loop every 30 s: TAKE to the next match, one goal, one replay tag,
   PANIC on, wait 5 s, PANIC off. Let the OBS Browser Sources run the whole
   time. Record:
   - Task Manager (or `Get-Process "Habiff Cast" | Select-Object CPU, WorkingSet64`):
     start, peak and end memory and CPU for the app, OBS and any FFmpeg process.
   - OBS Stats window: dropped frames, CPU, FPS; recording/replay file count.
   - Event log: no repeated errors, no stuck `OBS ERROR` after a successful
     action, UI and OBS Program agree at the end.
   - Overlays: no blank page, no duplicate ticker rows after reconnects,
     overlay reconnect after OBS Browser Source refresh.
3. **Budgets to check against receipts and logs:**

| Metric | Budget | Where measured |
| --- | --- | --- |
| Telemetry update latency p99 (4-match flood) | < 15 ms | chaos G1 `metrics.p99_ms` |
| Telemetry simulator RSS | < 120 MB | chaos G1 `metrics.rss_kb` (< 122880 KB) |
| PANIC cut time | < 150 ms | UI event payload `obs.elapsed_ms` / receipt `elapsed_ms` |
| OBS reconnect after restart | < 3 s | `ObsConfig` 3 attempts, 150 ms then 300 ms backoff; stopwatch in OBS-12/OBS-14 |
| OBS call deadline | 10 s (+0.5 s grace), fail closed | `OBS_BRIDGE_TIMEOUT`; OBS-14 |
| Orphan MediaMTX/FFmpeg after exit | 0 | `Get-Process`; chaos G5 sidecar test |
| Desktop RSS while idle | blueprint target < 38 MB | Task Manager / `Get-Process` (report actual; do not change the budget) |

Record failures with numbers. Do not raise a budget to hide a miss.

---

## 6. Private Pro contract (only with a sibling checkout)

When `habiff-cast-pro` is checked out at its exact candidate commit next to
this repository (`..\habiff-cast-pro`), run from the Pro directory:

```powershell
node scripts/check-licenses.mjs
pwsh -NoProfile -File scripts/verify-pro.ps1
pwsh -NoProfile -File scripts/verify-release.ps1 -BuildInstallers
```

`verify-release.ps1 -BuildInstallers` requires Windows. It runs the Ed25519
license tests, billing webhook signature tests, the mock replay CLI and the
`tauri build` from the public sibling, then expects exactly two installers
under `habiff-cast/target/release/bundle`, copies checksums to
`habiff-cast-pro/reports/release-checksums.txt` and writes
`habiff-cast-pro/reports/unsigned-release.json`. Record both file hashes.
Live Stripe, Cloudflare deploy and external webhooks are out of scope for this
kit; do not use production credentials or send real charges.

---

## 7. Result record and exit criteria

Copy this block into `reports/native-windows/manual/SUMMARY.md` (gitignored):

```
Candidate commit:
Tree:
Runner / Buildkite job ID:
Started (UTC):            Finished (UTC):
Windows build:            GPU:
OBS version:              pnpm / node / rustc:
Script result:            (NATIVE_WINDOWS_ACCEPTANCE_OK / FAILED / partial)
MSI path + SHA-256:
NSIS path + SHA-256:
OBS-01..16:               pass / fail / blocked (list failing IDs)
INST-01..15:              pass / fail / blocked (list failing IDs)
Chaos 30 min:             READY / NOT_READY + report path
Live soak 30 min:         metrics + notes
Manual devices:           pass / fail / not run (per MANUAL-DEVICE-ACCEPTANCE.md)
Release decision:         GO / NO-GO
Open defects:
```

Exit criteria for **native Windows acceptance PASS**:

- `scripts/native-windows-acceptance.ps1` exits 0 with no `FAIL`/`NOT_RUN`
  and was not run with `-SkipInstallers` or `-SkipChaos`.
- All real OBS items OBS-01..OBS-16 are PASS, or each FAIL is a recorded,
  accepted defect with a signed owner decision. OBS-05, OBS-15 and OBS-16 have
  known gaps described in section 0 and must be recorded, not hidden.
- INST-01..INST-15 are executed; INST-08 (persistence) and INST-10 (rollback
  without a prior artifact) stay recorded as failures/blockers until fixed or
  supplied.
- Full 30-minute chaos report is `READY` with `flood_seconds: 1800`.
- Artifacts and checksums are attached for handoff, and nothing in the report
  claims signing, auto-update or a native pass that did not happen.

Until a Windows runner exists, this whole gate stays **BLOCKED**. The Linux
verification lane and Windows cross-compile lane remain valid evidence for
WIN-03..WIN-06 only.
