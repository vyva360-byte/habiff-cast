# Contributing to Habiff Cast

Habiff Cast is an open-core project. The public core in this repository is
released under **MIT OR Apache-2.0**. Commercial Pro / Studio / Network
features live in a separate, private repository (`habiff-cast-pro`) and are
All Rights Reserved.

## Clean-room rules

1. Every contribution to this repository must be your own original work or
   code you have the right to submit under MIT OR Apache-2.0.
2. Do **not** copy code from PolyForm Noncommercial, GPL, AGPL, or other
   incompatible repositories. A license check runs in CI and rejects
   contaminated files.
3. Do **not** add Microsoft Azure dependencies or references. The cloud plane
   is Cloudflare only (Workers, Durable Objects, D1, R2, KV, Queues).
4. Do **not** commit secrets, `.env` files, license signing keys, or sidecar
   binaries. Sidecars (MediaMTX, FFmpeg) are downloaded by the bootstrapper and
   verified by SHA-256.
5. Public builds must compile without any code or crate from `habiff-cast-pro`.

## Broadcast safety rules

These are non-negotiable in every pull request:

- **100% manual program cuts.** Telemetry may raise Heat Score alerts but must
  never auto-cut OBS Program scenes. Always enforce Preview -> Take.
- **Roster Lock is the source of truth.** In-game lobby strings never override
  locked team names, tags, colors, or logos.
- **The clock never sticks at 0:00.** A tied regulation clock transitions to
  `OVERTIME_COUNTUP`; an overtime goal transitions to `POST_MATCH`.
- **Stale telemetry preserves state.** After 3 seconds without telemetry the
  adapter is marked `Degraded`, the score is preserved, and manual producer
  control unlocks.
- **Panic Standby is atomic.** One command cuts Program to the Standby desk
  and keeps Global Host Audio Bus live.

## Development

Requirements: Rust (stable, Windows MSVC), Node 22+, pnpm 10+, PowerShell 7.

```powershell
pwsh -File scripts/preflight.ps1
cargo test --workspace
pnpm install
pnpm -r typecheck
```

## Code style

- Rust: `cargo fmt`, `cargo clippy --workspace -- -D warnings` where practical.
- TypeScript: strict mode, no `any` unless justified.
- Keep the obsidian/solar design tokens (`#010207`, `#FF8A3D`, `#22C55E`,
  `#EF4444`) for all UI and overlays.
- Write tests for state machines, adapters, license verification, and any
  change to broadcast safety behavior.

## Commit messages

Short imperative subject, then a sentence on why. Example:
`Add overtime count-up guard to ClockStateMachine`.
