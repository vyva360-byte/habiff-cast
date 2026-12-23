import { useEffect, useState, type FormEvent } from 'react';
import { SectionTitle } from '../components/SectionTitle';
import { useAppStore } from '../store';
import type { CheckStatus } from '../lib/types';

const STATUS_STYLE: Record<CheckStatus, string> = {
  pass: 'border-tally-preview/50 bg-tally-preview/15 text-[#86EFAC]',
  warn: 'border-heat/50 bg-heat/15 text-[#FCD34D]',
  fail: 'border-tally-program/50 bg-tally-program/15 text-[#FCA5A5]',
  skipped: 'border-line bg-white/5 text-ink-muted',
};

const STATUS_LABEL: Record<CheckStatus, string> = {
  pass: 'PASS',
  warn: 'WARN',
  fail: 'FAIL',
  skipped: 'SKIP',
};

const MIDI_BINDINGS = [
  { input: 'Note 36 · Ch 1', action: 'TAKE WITH STINGER', kind: 'Note' },
  { input: 'Note 37 · Ch 1', action: 'PANIC / STANDBY', kind: 'Note' },
  { input: 'Note 38 · Ch 1', action: 'TAG & SAVE REPLAY', kind: 'Note' },
  { input: 'Note 40 · Ch 1', action: 'SOUNDBOARD · GOAL HORN', kind: 'Note' },
  { input: 'CC 7 · Ch 1', action: 'MASTER VOLUME', kind: 'Control Change' },
  { input: 'CC 1 · Ch 1', action: 'SOUNDBOARD · AIR HORN', kind: 'Control Change' },
];

export function DoctorHardware() {
  const snapshot = useAppStore((s) => s.snapshot);
  const preflight = useAppStore((s) => s.preflight);
  const runDoctor = useAppStore((s) => s.runDoctor);
  const fixCheck = useAppStore((s) => s.fixCheck);
  const verifyLicense = useAppStore((s) => s.verifyLicense);
  const [token, setToken] = useState('');

  useEffect(() => {
    if (!preflight) void runDoctor();
  }, [preflight, runDoctor]);

  if (!snapshot) return null;

  const report = preflight;
  const counts: Record<CheckStatus, number> = { pass: 0, warn: 0, fail: 0, skipped: 0 };
  if (report) {
    for (const check of report.checks) counts[check.status] += 1;
  }
  const license = snapshot.license;

  const handleVerify = (event: FormEvent) => {
    event.preventDefault();
    void verifyLicense(token.trim() ? token.trim() : null);
  };

  return (
    <div className="grid gap-4 lg:grid-cols-[1.08fr_1fr]">
      <div className="space-y-4">
        <section className="rounded-xl border border-line bg-surface p-4">
          <div className="mb-3 flex flex-wrap items-center justify-between gap-3">
            <div>
              <h2 className="font-mono text-[11px] font-bold tracking-[0.14em] text-solar">
                DEPENDENCY DOCTOR · PREFLIGHT
              </h2>
              <p className="mt-1 text-[12px] text-ink-dim">
                One-click preflight: OBS ≥ 28, OBS WS v5, NVENC/AV1, BakkesMod SOS, virtual audio,
                MediaMTX and overlay ports, sidecar checksums.
              </p>
            </div>
            <button
              type="button"
              onClick={() => void runDoctor()}
              className="rounded-lg border border-solar/60 bg-solar/15 px-3.5 py-2 text-xs font-extrabold tracking-wide text-solar-bright transition hover:bg-solar hover:text-[#09090B]"
            >
              RUN PREFLIGHT
            </button>
          </div>

          {report && (
            <>
              <div className="mb-3 flex flex-wrap items-center gap-2">
                {(['pass', 'warn', 'fail', 'skipped'] as const).map((status) => (
                  <span
                    key={status}
                    className={`rounded-full border px-2.5 py-0.5 font-mono text-[10px] font-bold tracking-wider ${STATUS_STYLE[status]}`}
                  >
                    {counts[status]} {status === 'skipped' ? 'SKIPPED' : status.toUpperCase()}
                  </span>
                ))}
                <span className="ml-auto font-mono text-[10px] text-ink-muted">
                  GENERATED {new Date(report.generated_at_ms).toLocaleTimeString()}
                </span>
              </div>

              <ul className="space-y-2">
                {report.checks.map((check) => (
                  <li key={check.id} className="rounded-lg border border-line bg-elevated px-3 py-2.5">
                    <div className="flex items-start gap-3">
                      <span
                        className={`mt-0.5 w-12 shrink-0 rounded border px-1.5 py-0.5 text-center font-mono text-[10px] font-bold tracking-wider ${STATUS_STYLE[check.status]}`}
                      >
                        {STATUS_LABEL[check.status]}
                      </span>
                      <div className="min-w-0 flex-1">
                        <div className="flex flex-wrap items-baseline gap-x-2">
                          <span className="text-[13px] font-bold">{check.label}</span>
                          <span className="font-mono text-[10px] text-ink-muted">{check.id}</span>
                        </div>
                        <div className="mt-0.5 text-[11.5px] leading-snug text-ink-dim">
                          {check.detail}
                        </div>
                        {check.status !== 'pass' && check.fix_hint && (
                          <div className="mt-1 text-[11px] leading-snug text-heat">
                            Fix: {check.fix_hint}
                          </div>
                        )}
                      </div>
                      {check.status !== 'pass' && (
                        <button
                          type="button"
                          onClick={() => void fixCheck(check.id)}
                          className="shrink-0 rounded-md border border-line-strong bg-surface px-2.5 py-1.5 font-mono text-[10px] font-bold tracking-wider text-ink-dim transition hover:border-solar/60 hover:text-solar-bright"
                        >
                          FIX
                        </button>
                      )}
                    </div>
                  </li>
                ))}
              </ul>
            </>
          )}
          {!report && (
            <div className="rounded-lg border border-dashed border-line-strong px-3 py-8 text-center font-mono text-[11px] text-ink-muted">
              RUNNING PREFLIGHT…
            </div>
          )}
        </section>

        <section className="rounded-xl border border-line bg-surface p-4">
          <SectionTitle
            title="LICENSE · OFFLINE ED25519 (HC1)"
            meta={license.tier === 'community' ? 'community tier active' : 'pro tier active'}
            accent
          />
          <form onSubmit={handleVerify} className="mb-3 flex flex-col gap-2 sm:flex-row">
            <input
              value={token}
              onChange={(e) => setToken(e.target.value)}
              placeholder="Paste HC1.eyJ… license token (leave empty for Community Core)"
              className="min-w-0 flex-1 rounded-lg border border-line-strong bg-void/60 px-3 py-2 font-mono text-[11px] text-ink outline-none placeholder:text-ink-muted focus:border-solar/70"
            />
            <div className="flex gap-2">
              <button
                type="submit"
                className="rounded-lg border border-solar/60 bg-solar/15 px-3.5 py-2 text-xs font-extrabold tracking-wide text-solar-bright transition hover:bg-solar hover:text-[#09090B]"
              >
                VERIFY
              </button>
              <button
                type="button"
                onClick={() => {
                  setToken('');
                  void verifyLicense(null);
                }}
                className="rounded-lg border border-line-strong bg-elevated px-3 py-2 text-xs font-bold text-ink-dim transition hover:border-solar/50 hover:text-ink"
              >
                CLEAR
              </button>
            </div>
          </form>

          <div
            className={`mb-3 flex items-start gap-2 rounded-lg border px-3 py-2.5 text-[12px] ${
              license.valid && license.tier !== 'community'
                ? 'border-solar/40 bg-solar/[0.07] text-ink'
                : license.valid
                  ? 'border-line bg-elevated text-ink-dim'
                  : 'border-tally-program/50 bg-tally-program/10 text-[#FCA5A5]'
            }`}
          >
            <span
              className={`mt-1 h-2 w-2 shrink-0 rounded-full ${
                license.valid ? (license.tier === 'community' ? 'bg-ink-muted' : 'bg-solar') : 'bg-tally-program'
              }`}
            />
            <div>
              <div className="font-bold">
                {license.label}
                <span className="ml-2 font-mono text-[10px] uppercase tracking-wider text-ink-muted">
                  status: {license.status}
                </span>
              </div>
              <div className="mt-0.5 text-[11.5px] leading-snug">{license.message}</div>
            </div>
          </div>

          <dl className="grid grid-cols-2 gap-2 sm:grid-cols-3">
            {[
              { label: 'SEATS', value: String(license.seat_limit) },
              { label: 'MAX MATCHES', value: String(license.max_matches) },
              { label: 'MAX HOSTS', value: String(license.max_hosts) },
              { label: 'R2 QUOTA', value: `${license.r2_quota_gb} GB` },
              { label: 'WATERMARK', value: license.watermark ? 'ON' : 'OFF' },
              { label: 'OFFLINE GRACE', value: `${license.offline_grace_days} DAYS` },
            ].map((item) => (
              <div key={item.label} className="rounded-lg border border-line bg-elevated px-3 py-2">
                <dt className="font-mono text-[9.5px] tracking-widest text-ink-muted">{item.label}</dt>
                <dd className="mt-0.5 font-mono text-sm font-bold text-ink">{item.value}</dd>
              </div>
            ))}
          </dl>

          {license.features.length > 0 && (
            <div className="mt-3 flex flex-wrap gap-1.5">
              {license.features.map((feature) => (
                <span
                  key={feature}
                  className="rounded border border-solar/40 bg-solar/10 px-1.5 py-0.5 font-mono text-[10px] text-solar-bright"
                >
                  {feature}
                </span>
              ))}
            </div>
          )}
        </section>
      </div>

      <div className="space-y-4">
        <section className="rounded-xl border border-line bg-surface p-4">
          <SectionTitle
            title="STREAM DECK · 15-KEY TALLY GRID"
            meta="PVW green · PGM red · heat > 80 flashing amber"
            accent
          />
          <div className="grid grid-cols-5 gap-2">
            {snapshot.hardware_keys.map((key) => (
              <div
                key={key.index}
                className={`relative flex min-h-[62px] flex-col justify-between overflow-hidden rounded-lg border px-2 py-1.5 ${
                  key.flashing ? 'animate-pulse' : ''
                }`}
                style={{
                  borderColor: key.color === 'idle' ? 'rgba(255,255,255,0.1)' : key.hex,
                  backgroundColor: key.color === 'idle' ? '#12141C' : `${key.hex}26`,
                }}
                title={`Key ${key.index} · ${key.color}`}
              >
                <div>
                  <div className="truncate text-[10.5px] font-extrabold leading-tight">
                    {key.label}
                  </div>
                  <div className="truncate font-mono text-[9px] tracking-wide text-ink-muted">
                    {key.sublabel}
                  </div>
                </div>
                <div className="mt-1 flex items-center justify-between">
                  <span className="font-mono text-[8.5px] text-ink-muted">K{key.index}</span>
                  <span
                    className="h-1.5 w-1.5 rounded-full"
                    style={{ backgroundColor: key.hex }}
                  />
                </div>
                <div
                  className="absolute inset-x-0 bottom-0 h-[3px]"
                  style={{ backgroundColor: key.hex }}
                />
              </div>
            ))}
          </div>
          <div className="mt-3 flex flex-wrap gap-3 font-mono text-[10px] text-ink-muted">
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-sm bg-tally-preview" /> PREVIEW
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-sm bg-tally-program" /> PROGRAM
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-sm bg-heat" /> HEAT ALERT
            </span>
            <span className="inline-flex items-center gap-1.5">
              <span className="h-2 w-2 rounded-sm bg-[#1F2430]" /> IDLE
            </span>
          </div>
          <p className="mt-2 text-[11px] leading-snug text-ink-dim">
            Rendered by cast-hardware from live Program / Preview / Heat state. Keys 0–11 load a match
            into Preview; K12 TAKE, K13 REPLAY, K14 PANIC. Per-key debounce 120 ms blocks
            double-cuts.
          </p>
        </section>

        <section className="rounded-xl border border-line bg-surface p-4">
          <SectionTitle
            title="MIDI BINDINGS · RECOMMENDED MAP"
            meta="cast-hardware MidiMapper"
            accent
          />
          <div className="overflow-x-auto rounded-lg border border-line">
            <table className="w-full border-collapse text-left">
              <thead>
                <tr className="bg-elevated font-mono text-[10px] uppercase tracking-wider text-ink-muted">
                  <th className="px-3 py-2 font-semibold">Input</th>
                  <th className="px-3 py-2 font-semibold">Type</th>
                  <th className="px-3 py-2 font-semibold">Action</th>
                </tr>
              </thead>
              <tbody>
                {MIDI_BINDINGS.map((binding) => (
                  <tr key={binding.input} className="border-t border-line">
                    <td className="px-3 py-2 font-mono text-[11px] text-ink">{binding.input}</td>
                    <td className="px-3 py-2 font-mono text-[10.5px] text-ink-muted">{binding.kind}</td>
                    <td className="px-3 py-2 text-[11.5px] font-semibold text-solar-bright">
                      {binding.action}
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
          <p className="mt-2 text-[11px] leading-snug text-ink-dim">
            MIDI note on/off and control-change frames are parsed in Rust (<code className="font-mono text-solar">midir</code>{' '}
            on Windows) and mapped to Director actions. The Bitfocus Companion WebSocket bridge
            listens on <code className="font-mono text-solar">127.0.0.1:4456</code>.
          </p>
        </section>
      </div>
    </div>
  );
}
