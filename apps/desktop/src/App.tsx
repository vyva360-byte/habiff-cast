import { useEffect } from 'react';
import { useAppStore, type ViewKey } from './store';
import { DoctorHardware } from './views/DoctorHardware';
import { DirectorDeck } from './views/DirectorDeck';
import { RosterLockManager } from './views/RosterLockManager';
import { VdoDesk } from './views/VdoDesk';

const NAV: { key: ViewKey; label: string; num: string }[] = [
  { key: 'director', label: 'Director Deck', num: '01' },
  { key: 'roster', label: 'Roster Lock', num: '02' },
  { key: 'vdo', label: 'VDO Desk', num: '03' },
  { key: 'doctor', label: 'Doctor & Hardware', num: '04' },
];

function Orb({ size = 32 }: { size?: number }) {
  return (
    <div
      className="shrink-0 rounded-full shadow-[0_0_22px_rgba(255,138,61,0.45)]"
      style={{
        width: size,
        height: size,
        background: 'radial-gradient(circle at 32% 28%, #FFD2A6 0%, #FF8A3D 48%, #B94808 100%)',
      }}
    />
  );
}

export default function App() {
  const snapshot = useAppStore((s) => s.snapshot);
  const view = useAppStore((s) => s.view);
  const setView = useAppStore((s) => s.setView);
  const init = useAppStore((s) => s.init);
  const mode = useAppStore((s) => s.mode);
  const error = useAppStore((s) => s.error);
  const notice = useAppStore((s) => s.notice);
  const setError = useAppStore((s) => s.setError);
  const take = useAppStore((s) => s.take);
  const panic = useAppStore((s) => s.panic);
  const goal = useAppStore((s) => s.goal);
  const overtime = useAppStore((s) => s.overtime);
  const replay = useAppStore((s) => s.replay);

  useEffect(() => {
    void init();
  }, [init]);

  useEffect(() => {
    const onKey = (event: KeyboardEvent) => {
      const target = event.target as HTMLElement | null;
      if (target && ['INPUT', 'TEXTAREA', 'SELECT'].includes(target.tagName)) return;
      if (event.metaKey || event.ctrlKey || event.altKey) return;
      const key = event.key.toLowerCase();
      if (key === 'enter') {
        event.preventDefault();
        void take();
      } else if (key === 'p') void panic();
      else if (key === 'b') void goal('blue');
      else if (key === 'o') void goal('orange');
      else if (key === 't') void overtime();
      else if (key === 'r') void replay();
    };
    window.addEventListener('keydown', onKey);
    return () => window.removeEventListener('keydown', onKey);
  }, [take, panic, goal, overtime, replay]);

  if (!snapshot) {
    return (
      <div className="flex min-h-screen flex-col items-center justify-center gap-4 bg-void text-ink">
        <Orb size={44} />
        <div className="font-mono text-xs tracking-[0.2em] text-solar">BOOTING DIRECTOR DECK</div>
        <div className="text-sm text-ink-dim">Connecting to the local broadcast engine…</div>
        {error && (
          <div className="mt-2 max-w-md rounded-lg border border-tally-program/50 bg-tally-program/10 px-4 py-2 text-center text-sm text-[#FCA5A5]">
            {error}
          </div>
        )}
      </div>
    );
  }

  const license = snapshot.license;
  const licenseBadgeClass =
    license.valid && license.tier !== 'community'
      ? 'border-solar/50 bg-solar/15 text-solar-bright'
      : license.valid
        ? 'border-line-strong bg-elevated text-ink-dim'
        : 'border-tally-program/50 bg-tally-program/15 text-[#FCA5A5]';
  const licenseDotClass = license.valid
    ? license.tier === 'community'
      ? 'bg-ink-muted'
      : 'bg-solar'
    : 'bg-tally-program';

  return (
    <div className="flex min-h-screen flex-col">
      <header className="sticky top-0 z-30 flex h-14 shrink-0 items-center gap-4 border-b border-line bg-[#0A0A0E]/95 px-4 backdrop-blur lg:px-5">
        <div className="flex items-center gap-2.5">
          <Orb />
          <div className="leading-tight">
            <div className="text-sm font-extrabold tracking-[0.08em]">HABIFF CAST</div>
            <div className="font-mono text-[10px] text-solar">cast.habiff.si · Director Deck</div>
          </div>
        </div>

        <nav className="ml-2 flex h-full items-center gap-1 overflow-x-auto">
          {NAV.map((item) => (
            <button
              key={item.key}
              type="button"
              onClick={() => setView(item.key)}
              className={`flex h-full items-center gap-1.5 whitespace-nowrap border-b-2 px-3 text-[13px] font-semibold transition ${
                view === item.key
                  ? 'border-solar bg-solar/10 text-solar-bright'
                  : 'border-transparent text-ink-dim hover:bg-elevated hover:text-ink'
              }`}
            >
              <span className="font-mono text-[10px] text-ink-muted">{item.num}</span>
              {item.label}
            </button>
          ))}
        </nav>

        <div className="ml-auto flex items-center gap-2">
          {snapshot.panic_active && (
            <span className="animate-pulse rounded-full border border-tally-program/60 bg-tally-program/15 px-2.5 py-1 font-mono text-[10px] font-bold tracking-widest text-[#FCA5A5]">
              ● PANIC STANDBY
            </span>
          )}
          <span
            className={`hidden items-center gap-1.5 rounded-full border px-2.5 py-1 font-mono text-[10px] font-bold tracking-wider sm:inline-flex ${
              !snapshot.obs.enabled
                ? 'border-line bg-elevated text-ink-dim'
                : snapshot.obs.connected
                  ? 'border-tally-preview/50 bg-tally-preview/10 text-[#86EFAC]'
                  : snapshot.obs.last_error
                    ? 'border-tally-program/50 bg-tally-program/10 text-[#FCA5A5]'
                    : 'border-solar/40 bg-solar/10 text-solar-bright'
            }`}
            title={
              snapshot.obs.last_error ??
              snapshot.obs.last_action ??
              'OBS WebSocket v5 bridge (connects on TAKE / PANIC)'
            }
          >
            <span
              className={`h-1.5 w-1.5 rounded-full ${
                !snapshot.obs.enabled
                  ? 'bg-ink-muted'
                  : snapshot.obs.connected
                    ? 'bg-tally-preview'
                    : snapshot.obs.last_error
                      ? 'bg-tally-program'
                      : 'bg-solar'
              }`}
            />
            {!snapshot.obs.enabled
              ? 'OBS SIMULATED'
              : snapshot.obs.connected
                ? 'OBS LIVE'
                : snapshot.obs.last_error
                  ? 'OBS ERROR'
                  : 'OBS BRIDGE'}
          </span>
          <span className="hidden items-center gap-1.5 rounded-full border border-line bg-elevated px-2.5 py-1 font-mono text-[10px] text-ink-dim sm:inline-flex">
            <span
              className={`h-1.5 w-1.5 rounded-full ${mode === 'TAURI' ? 'bg-tally-preview' : 'bg-solar'}`}
            />
            {mode === 'TAURI' ? 'TAURI SHELL' : 'BROWSER PREVIEW'}
          </span>
          <span
            className={`inline-flex items-center gap-1.5 rounded-full border px-2.5 py-1 font-mono text-[10px] font-bold tracking-wider ${licenseBadgeClass}`}
            title={license.message}
          >
            <span className={`h-1.5 w-1.5 rounded-full ${licenseDotClass}`} />
            {license.label}
            {license.status === 'grace' ? ' · GRACE' : ''}
            {!license.valid ? ' · FALLBACK' : ''}
          </span>
        </div>
      </header>

      <main className="mx-auto w-full max-w-[1500px] flex-1 px-4 py-5 lg:px-6">
        {error && (
          <div className="animate-rise mb-4 flex items-center justify-between gap-3 rounded-lg border border-tally-program/50 bg-tally-program/10 px-4 py-2.5 text-sm text-[#FCA5A5]">
            <span>{error}</span>
            <button
              type="button"
              onClick={() => setError(null)}
              className="shrink-0 font-mono text-[11px] underline decoration-dotted hover:text-white"
            >
              DISMISS
            </button>
          </div>
        )}

        {view === 'director' && <DirectorDeck />}
        {view === 'roster' && <RosterLockManager />}
        {view === 'vdo' && <VdoDesk />}
        {view === 'doctor' && <DoctorHardware />}
      </main>

      <footer className="flex flex-wrap items-center justify-between gap-x-6 gap-y-1 border-t border-line px-5 py-2.5 font-mono text-[10px] text-ink-muted">
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="text-ink-dim">SHORTCUTS</span>
          <span>ENTER TAKE</span>
          <span>P PANIC</span>
          <span>B / O GOALS</span>
          <span>T OVERTIME</span>
          <span>R REPLAY</span>
        </div>
        <div className="flex flex-wrap items-center gap-x-3 gap-y-1">
          <span className="text-ink-dim">LOCAL OVERLAYS</span>
          <span>http://127.0.0.1:4880/overlay/scorebug</span>
          <span>· ticker · intermission · lower-third</span>
        </div>
        <div>v1.0.0 · MIT / Apache-2.0 CORE</div>
      </footer>

      {notice && (
        <div className="animate-rise fixed bottom-5 right-5 z-50 max-w-md rounded-lg border border-solar/50 bg-[#12141C] px-4 py-2.5 text-[13px] font-medium text-ink shadow-[0_18px_50px_rgba(0,0,0,0.55)]">
          {notice}
        </div>
      )}
    </div>
  );
}
