import { useState } from 'react';
import { CopyButton } from '../components/CopyButton';
import { SectionTitle } from '../components/SectionTitle';
import { useAppStore } from '../store';

const OVERLAY_INFO: Record<string, { name: string; desc: string }> = {
  '/overlay/scorebug': {
    name: 'LIVE SCOREBUG',
    desc: '1920×1080 transparent · Roster Lock colors · boost meters · OT pulse · goal banner',
  },
  '/overlay/ticker': {
    name: 'REDZONE TICKER',
    desc: 'Bottom crawl cycling every active match with score, clock and heat pills',
  },
  '/overlay/intermission': {
    name: 'INTERMISSION DESK',
    desc: 'Standby desk · series board · sponsor slot · Community watermark hook',
  },
  '/overlay/lower-third': {
    name: 'LOWER-THIRD CHYRON',
    desc: 'Animated caster / analyst / player chyron with accent color',
  },
};

function roleStyle(role: string): string {
  if (role === 'director') return 'border-solar/50 bg-solar/15 text-solar-bright';
  if (role.startsWith('caster')) return 'border-tally-preview/50 bg-tally-preview/15 text-[#86EFAC]';
  if (role === 'analyst') return 'border-[#38BDF8]/50 bg-[#38BDF8]/15 text-[#7DD3FC]';
  return 'border-[#A78BFA]/50 bg-[#A78BFA]/15 text-[#DDD6FE]';
}

export function VdoDesk() {
  const snapshot = useAppStore((s) => s.snapshot);
  const generateVdo = useAppStore((s) => s.generateVdo);
  const [hosts, setHosts] = useState(2);

  if (!snapshot) return null;
  const room = snapshot.vdo_room;

  return (
    <div className="grid gap-4 lg:grid-cols-[1.1fr_1fr]">
      <section className="rounded-xl border border-line bg-surface p-4">
        <SectionTitle
          title="MULTI-HOST DESK · VDO.NINJA P2P WEBRTC"
          meta="isolated links · echo-free mix-minus"
          accent
        />

        <div className="mb-4 flex flex-wrap items-end gap-3 rounded-xl border border-line bg-elevated p-3.5">
          <label className="block">
            <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
              CASTER SLOTS
            </span>
            <select
              value={hosts}
              onChange={(e) => setHosts(Number(e.target.value))}
              className="w-32 rounded-lg border border-line-strong bg-void/60 px-3 py-2 text-sm text-ink outline-none focus:border-solar/70"
            >
              {[1, 2, 3, 4].map((n) => (
                <option key={n} value={n}>
                  {n} caster{n === 1 ? '' : 's'}
                </option>
              ))}
            </select>
          </label>
          <div className="min-w-0 flex-1 text-[11.5px] leading-snug text-ink-dim">
            Generates isolated Director, Caster, Analyst and Guest links with one room password.
            Director link stays locked; host mics bind to the OBS Global Audio Bus.
          </div>
          <button
            type="button"
            onClick={() => void generateVdo(hosts)}
            className="rounded-lg bg-solar px-4 py-2.5 text-xs font-extrabold tracking-wide text-[#09090B] shadow-[0_0_24px_rgba(255,138,61,0.22)] transition hover:bg-solar-bright"
          >
            {room ? 'REGENERATE ROOM' : 'GENERATE ROOM'}
          </button>
        </div>

        {!room ? (
          <div className="rounded-xl border border-dashed border-line-strong px-4 py-10 text-center">
            <div className="mb-1.5 text-sm font-bold text-ink">No VDO.Ninja room yet</div>
            <div className="text-xs text-ink-dim">
              Pick the caster slot count and press GENERATE ROOM. Links appear here with one-click
              copy buttons.
            </div>
          </div>
        ) : (
          <div className="space-y-3">
            <div className="grid gap-3 sm:grid-cols-2">
              <div className="rounded-xl border border-line bg-elevated p-3.5">
                <div className="mb-1 font-mono text-[10px] tracking-widest text-ink-muted">
                  ROOM ID
                </div>
                <div className="flex items-center justify-between gap-2">
                  <span className="truncate font-mono text-sm font-bold text-ink">
                    {room.room_id}
                  </span>
                  <CopyButton text={room.room_id} />
                </div>
              </div>
              <div className="rounded-xl border border-solar/40 bg-solar/[0.06] p-3.5">
                <div className="mb-1 font-mono text-[10px] tracking-widest text-ink-muted">
                  ROOM PASSWORD · LOCKED DIRECTOR LINK
                </div>
                <div className="flex items-center justify-between gap-2">
                  <span className="font-mono text-2xl font-extrabold tracking-[0.3em] text-solar">
                    {room.pin}
                  </span>
                  <CopyButton text={room.pin} />
                </div>
              </div>
            </div>

            <ul className="space-y-2">
              {room.links.map((link) => (
                <li
                  key={link.role}
                  className="flex items-center gap-3 rounded-lg border border-line bg-elevated px-3 py-2.5"
                >
                  <span
                    className={`w-24 shrink-0 rounded border px-2 py-1 text-center font-mono text-[10px] font-bold uppercase tracking-wider ${roleStyle(
                      link.role,
                    )}`}
                  >
                    {link.role}
                  </span>
                  <div className="min-w-0 flex-1">
                    <div className="text-[12.5px] font-semibold">{link.label}</div>
                    <code className="block truncate font-mono text-[10.5px] text-ink-muted">
                      {link.url}
                    </code>
                  </div>
                  <CopyButton text={link.url} />
                </li>
              ))}
            </ul>

            <div className="rounded-lg border border-line bg-void/60 px-3 py-2.5 font-mono text-[10.5px] leading-relaxed text-ink-muted">
              Stored locally in SQLite (vdo_rooms). Share only the role link each guest needs; the
              director link and password never leave the producer desk.
            </div>
          </div>
        )}
      </section>

      <section className="rounded-xl border border-line bg-surface p-4">
        <SectionTitle
          title="OBS BROWSER SOURCE SNIPPETS"
          meta="cast-server · 127.0.0.1:4880 · 100% local"
          accent
        />
        <ul className="space-y-2.5">
          {snapshot.overlay_routes.map((route) => {
            const info = OVERLAY_INFO[route] ?? { name: route, desc: 'Browser source overlay' };
            const url = `http://127.0.0.1:4880${route}`;
            return (
              <li key={route} className="rounded-xl border border-line bg-elevated p-3.5">
                <div className="mb-1.5 flex items-center justify-between gap-2">
                  <span className="font-mono text-[11px] font-bold tracking-widest text-solar-bright">
                    {info.name}
                  </span>
                  <CopyButton text={url} label="COPY URL" />
                </div>
                <div className="mb-2 text-[12px] text-ink-dim">{info.desc}</div>
                <code className="block rounded-lg border border-line bg-void/70 px-2.5 py-1.5 font-mono text-[11px] text-ink">
                  {url}
                </code>
              </li>
            );
          })}
        </ul>

        <div className="mt-3 rounded-lg border border-solar/30 bg-solar/[0.06] p-3 text-[11.5px] leading-relaxed text-ink-dim">
          <span className="font-bold text-solar-bright">Offline-first:</span> overlays render from the
          local Rust Axum host on port 4880. If the cloud room drops, on-screen graphics and manual
          switching keep running.
        </div>

        <div className="mt-3 flex items-center justify-between rounded-lg border border-line bg-void/60 px-3 py-2.5">
          <div>
            <div className="font-mono text-[10px] tracking-widest text-ink-muted">
              TOUCH DIRECTOR (LAN / TAILSCALE · 6-DIGIT PIN)
            </div>
            <code className="font-mono text-[11px] text-ink-dim">http://127.0.0.1:4880/touch</code>
          </div>
          <CopyButton text="http://127.0.0.1:4880/touch" label="COPY URL" />
        </div>
      </section>
    </div>
  );
}
