# Candidate Receipt — 2026-12-28 continuation

This receipt closes the audit findings from the single independent final audit
and records exact source, CI, and evidence state. It is a handoff document, not
a release approval.

## 1. Exact commits, trees, branches

| Repo | Ref | Commit | Tree |
| --- | --- | --- | --- |
| `vyva360-byte/habiff-cast` (public) | `origin/main` (baseline, untouched) | `a522f01fcda56ebeae86abe15e29a6baf0baadf7` | `773fb3e5a1eba52f82b377260cef22c5cab49241` |
| public | candidate code commit | `a4591df104f154ba31438471e822ce78254fe4d0` | `5bb5989f0ec67b4f6ca2aeebba6744e504e06c4a` |
| public | `continuation/broadcast-acceptance-20261228` tip | docs-only receipt commit on top of `a4591df` (this file; exact hash in final handoff / `git log -1`) | see `git rev-parse HEAD^{tree}` |
| `vyva360-byte/habiff-cast-pro` (private) | `origin/main` (baseline, untouched) | `9e591615ccfc0706534b6a71df8d667050525bff` | `f9c54781b299c809657007b450104520902b9642` |
| Pro | candidate code commit | `9869e24bb17ac723f011b4b23e691e1f40ea1b89` | `09c42545ccc4e5d89f93a95d73b9511f49e5aa85` |
| Pro | CI docs commit | `b1d7aca9ca5f0affaeff436972ec4fac7680e8e3` | `8a071c37c22c70ed2ef2cae21005132d8d146c73` |
| Pro | `continuation/broadcast-acceptance-20261228` tip | docs-only receipt commit on top of `b1d7aca` (this batch; exact hash in final handoff) | see `git rev-parse HEAD^{tree}` |

Backup tags (unchanged): `backup/main-pre-obs-integration-20261227`
(commit `8c837df5db9232bc1b3e19a1128fc85d437d637e`),
`backup/obs-branch-pre-integration-20261227`
(commit `a77e218d913ac5cb011c6dde15f36f5b98ccf13c`).

Local `main` refs were synced to `origin/main` in both checkouts (remote
`main` was never changed):
- Public old local `main` `a77e218` preserved as branch
  `archive/local-main-pre-sync-20261228` (it contains 0 commits not in
  `origin/main`).
- Pro old local `main` `b229d7870717468ab05746b6d8abda1d81bd8ad2` preserved as
  tag `backup/pro-local-main-pre-sync-20261228` and branch
  `archive/local-main-pre-sync-20261228` (2 commits not in `origin/main`).

No force-push, main merge, tag push, release, deploy, or production change was
done.

## 2. Buildkite receipts

### Public pipeline `habiff-cast` (id `01a2b7fe-5327-4f7f-b6c9-8e3bac1e4d1e`)

- Historical: build #3 passed on `8d7427f`; build #4 passed on `a522f01`.
- Current candidate: **build #5 passed** on branch
  `continuation/broadcast-acceptance-20261228`, commit
  `a4591df104f154ba31438471e822ce78254fe4d0`, finished
  `2026-12-28T14:08:30.523Z`.
  - Upload job `01a2bcee-f5fd-4ace-9784-eb15675f6a34` passed (agent `qa4n01ibp4sge-1`).
  - Linux verify job `01a2bcef-10d1-4f80-906c-4ec5292bfabc` passed (agent `sqda4sue8f21s-1`), ended `VERIFY_ALL_OK`.
  - Windows MSVC cross-check job `01a2bcef-10f4-4558-aea3-cef69d1ea180` passed (agent `svcr838i43ld6-1`), ended `WINDOWS_CROSS_CHECK_OK` (`cargo xwin check` + `cargo xwin test --no-run`).
  - This Windows job is compile/link proof only, not native Windows runtime.
- Evidence: `docs/acceptance/evidence/buildkite-build-5.json` (trimmed
  receipt), `buildkite-build-5-linux.log`, `buildkite-build-5-windows-cross.log`,
  `buildkite-build-5-upload.log`. Historical trimmed receipts:
  `buildkite-build-3.json`, `buildkite-build-4.json`.

### Pro pipeline `habiff-cast-pro` (id `01a2b800-0d78-4b3e-bf0d-8642ca658ddc`)

- Only the existing pipeline was used. No duplicate pipeline was created;
  webhook settings were not changed.
- Build #1 on `9869e24` failed (`pnpm: command not found` on the hosted Linux
  agent). Log kept: `habiff-cast-pro/docs/acceptance/evidence/buildkite-pro-build-1-failed.log`.
- Minimal step configuration fix applied to the existing pipeline: install
  `pnpm@10.28.0` when missing and clone the public sibling at
  `${BUILDKITE_BRANCH:-main}`. Mirrored in
  `habiff-cast-pro/.buildkite/pipeline.yml`.
- Build #2 on `9869e24bb17ac723f011b4b23e691e1f40ea1b89` **passed**
  (job `01a2bcf0-efa9-4623-94a6-254118da0a1b`, agent `ln7govi4ijelo-1`);
  public sibling cloned at `a4591df104f154ba31438471e822ce78254fe4d0`.
  Log shows license check, typecheck, theme-studio 26, billing-api 64,
  clip-pipeline 24, room-hub 31 tests passed.
- Trigger: proven builds were created with Buildkite API
  `POST /v2/organizations/vyva/pipelines/habiff-cast-pro/builds`. Pushing Pro
  commit `b1d7aca` did **not** auto-trigger a build (list stayed at #1 and #2).
  New commits need an API trigger or a connected GitHub webhook.
- Scope: this lane does not run pro-plugin Rust/FFmpeg tests, workerd tests, or
  wrangler dry-runs; those are local `verify-pro.ps1` evidence. GitHub Actions
  remains billing-locked (`startup_failure` x8) and was not rerun.
- Evidence (Pro): `buildkite-pro-build-2.json` (trimmed),
  `buildkite-pro-build-2-passed.log`, `buildkite-pro-build-1-failed.log`,
  `pro-verify-continuation.log`.

## 3. Independent final audit (one run)

The single independent auditor ran on the branch heads above. Scores: SPEC
6/10, DESIGN 6/10, CORRECTNESS 7/10, QUALITY 5/10. It re-ran `cast-obs`
23/23, browser E2E 21/21, and Pro plugin 30/30 with real FFmpeg.

| Finding | Disposition |
| --- | --- |
| Missing `CANDIDATE-RECEIPT.md`; Buildkite #5 result, Pro CI correction and pending ledger edits uncommitted | Fixed: this receipt; committed ledger/status updates and build #5 trimmed receipt/logs |
| Coarse blueprint traceability; blueprint HTML absent | Improved: overlay row split into `P1-12a..f`; added `P0-04`/`P5-05`/`P5-06` and Pro `PR-12`/`PR-13`; `blueprint_traceability` notes the missing HTML and owner action |
| Overstated evidence labels | Fixed: chaos run marked baseline `a522f01` (not candidate-head re-run); OBS 28/29 marked not live-tested; live OBS run counted as 2 live tests + 1 skipped offline test (offline test separate) |
| Raw Buildkite JSON committed with `pipeline.provider.webhook_url` and config | Fixed in current files: builds #3/#4/#5 and Pro #2 receipts are trimmed (no webhook/provider/config). History in earlier commits `a4591df` (public) and `b1d7aca` (Pro) still contains the raw JSON; no force-push. Owner should rotate the webhook URL (tracked as B-05 / PB-04) |
| Pro CI manual trigger not documented | Fixed in Pro `PROJECT-STATUS.md`, README, ledger and this receipt |
| Local `main` refs not canonical | Fixed: synced both local `main` refs to `origin/main`; old refs archived/tagged |
| Fixture had no generator | Fixed: added `scripts/generate-ui-fixture.mjs`; regenerated `scripts/fixtures/ui-snapshot.json`; re-ran browser E2E 21/21 |
| Pro README said "signed MSI/NSIS pipeline" | Fixed: unsigned wording aligned with no-updater/no-signing reality |
| Pro deck summary omitted `cancel_queued` and partial-output cleanup | Fixed in Pro status/ledger |
| Design/quality suggestions: split 726-line E2E script, separate OBS lab rig helper from assertions, move storage/soundboard mapping out of command layer, trim duplicated docs, shorten Windows runbook | Not changed in this pass; recorded as non-blocking follow-ups. No behavior defect was found in these areas. |

## 4. Evidence and checks

- `docs/acceptance/evidence/SHA256SUMS.txt` covers every evidence file except
  itself; `sha256sum -c` passed after regeneration.
- JSON validation (`python3 -m json.tool`) passed for both ledgers and all
  committed Buildkite receipt JSON files.
- No webhook URL token (`/deliver/`), `"webhook_url"` field or pipeline
  provider/config blob exists in the committed evidence JSON/logs; the ledger
  and this receipt mention the field name only as a finding.
- Browser E2E re-run after fixture regeneration:
  `E2E_BROWSER_OK passed=21 failed=0` (`browser-e2e.json`,
  `browser-e2e-run.log`).
- Local `verify-all` (223 Rust tests passed, 1 ignored) and `verify-pro`
  (30 Rust FFmpeg tests + 145 Vitest + 5 workerd + dry-runs) evidence remains
  `cast-verify-continuation.log` and Pro `pro-verify-continuation.log`.
- No product source changed after the auditor's reproduced test runs; this
  follow-up changes docs, evidence receipts, fixture (timestamp only) and adds
  the fixture generator script.

## 5. Remaining blockers and release decision

Still blocked, with exact prerequisites in `PROJECT-STATUS.md`:
- Native Windows runtime, OBS/audio integration, NSIS/MSI packaging,
  install/upgrade/rollback/uninstall, 30-minute soak (no authorized Windows
  runner/VM; hosted Windows 422 refused, not retried).
- Physical Stream Deck/MIDI/audio/Companion/touch/VDO.Ninja devices (manual
  script ready).
- Signed installers/release artifacts (no signing credentials, no Windows
  packaging host); no download URLs or screenshots verified against a release
  artifact because no release was published.
- Live Cloudflare/Stripe provider checks (not run by design; no production
  bindings touched).
- Buildkite webhook URL rotation in owner control (history exposure above).
- Original blueprint HTML for exact one-to-one ledger mapping.

**Decision:** GO for owner review of the Linux-verified candidate. **NO-GO**
for release, deploy, or merge to `main` until the blocked native/device/live
gates are resolved or explicitly waived, webhook rotation is addressed, and
the owner authorizes the exact candidate.
