import { useState } from 'react';
import { HeatPill } from '../components/HeatPill';
import { Scorebug } from '../components/Scorebug';
import { SectionTitle } from '../components/SectionTitle';
import { formatClock, isOvertimeClock } from '../lib/engineMath';
import { formatTime, gameLabel, phaseText, seriesText, shortId } from '../lib/format';
import type { MatchState } from '../lib/types';
import { useAppStore } from '../store';

function Monitor({
  kind,
  match,
  panicActive,
  stinger,
}: {
  kind: 'preview' | 'program';
  match: MatchState | null;
  panicActive: boolean;
  stinger: boolean;
}) {
  const isProgram = kind === 'program';
  const phase = match?.clock.phase ?? null;
  const meta = match
    ? isProgram && panicActive
      ? 'STANDBY SCENE · DESKTOP PROTECTED'
      : `MATCH ${match.match_id} · ${gameLabel(match.game)} · ${match.source.toUpperCase()}`
    : 'NO SIGNAL';

  const stateLabel = isProgram
    ? panicActive
      ? 'PANIC STANDBY'
      : phase === 'OVERTIME_COUNTUP'
        ? 'LIVE · OT FSM'
        : phase === 'POST_MATCH'
          ? 'FINAL'
          : 'ON AIR'
    : phase
      ? phaseText(phase)
      : 'IDLE';

  return (
    <section
      className={`overflow-hidden rounded-xl border bg-[#050609] ${
        isProgram
          ? 'border-tally-program/75 shadow-[0_0_26px_rgba(239,68,68,0.16)]'
          : 'border-tally-preview/60'
      }`}
    >
      <div className="flex items-center justify-between gap-3 border-b border-line bg-white/[0.03] px-4 py-2 font-mono text-[10.5px] font-bold tracking-[0.08em]">
        <span className={isProgram ? 'text-tally-program' : 'text-tally-preview'}>
          {isProgram ? '● PROGRAM (LIVE ON TWITCH / YT)' : '● PREVIEW (NEXT UP)'}
        </span>
        <span className="truncate text-ink-muted">{meta}</span>
      </div>

      <div
        className="relative flex min-h-[208px] flex-col justify-between gap-4 p-4"
        style={{
          backgroundImage: 'radial-gradient(circle at 50% 0%, rgba(255,138,61,0.09), transparent 70%)',
        }}
      >
        {isProgram && panicActive ? (
          <div className="flex min-h-[168px] flex-col items-center justify-center gap-2 rounded-xl border border-solar/40 bg-gradient-to-br from-[#1A1208] via-[#0C0C0F] to-[#010207] px-4 py-8 text-center">
            <div className="font-mono text-[11px] tracking-[0.2em] text-solar">
              STANDBY / INTERMISSION ACTIVE
            </div>
            <div className="text-2xl font-extrabold">HABIFF LEAGUE NETWORK · BACK IN 60s</div>
            <div className="text-xs text-ink-dim">
              Host Desk Mics: LIVE (Global Bus) · Desktop Exposure: BLOCKED
            </div>
          </div>
        ) : match ? (
          <Scorebug match={match} big />
        ) : (
          <div className="flex min-h-[168px] items-center justify-center rounded-xl border border-dashed border-line-strong text-sm text-ink-muted">
            {isProgram
              ? 'No match on program'
              : 'No preview loaded — click a RedZone tile below'}
          </div>
        )}

        <div className="flex items-end justify-between gap-3 font-mono text-[11px] text-ink-dim">
          <span className="truncate">
            {match
              ? `${seriesText(match)} · ${match.roster_locked ? 'ROSTER LOCKED' : 'UNLOCKED'}${
                  isProgram && !panicActive ? ' · HOST DESK: 3 ACTIVE (VDO.NINJA)' : ''
                }`
              : '—'}
          </span>
          <span
            className={`shrink-0 rounded border px-1.5 py-0.5 text-[10px] font-bold tracking-wider ${
              isProgram
                ? panicActive
                  ? 'border-solar/60 bg-solar/15 text-solar-bright'
                  : 'border-tally-program/60 bg-tally-program/15 text-[#FCA5A5]'
                : 'border-tally-preview/50 bg-tally-preview/15 text-[#86EFAC]'
            }`}
          >
            {stateLabel}
          </span>
        </div>

        {isProgram && stinger && (
          <div className="animate-stinger pointer-events-none absolute inset-0 z-10 flex items-center justify-center bg-gradient-to-r from-transparent via-solar/95 to-[#010207] text-2xl font-extrabold tracking-[0.25em] text-[#09090B]">
            HABIFF CAST // CUT
          </div>
        )}
      </div>
    </section>
  );
}

function kindStyle(kind: string): string {
  switch (kind) {
    case 'goal':
      return 'bg-tally-program/15 text-[#FCA5A5]';
    case 'replay_tagged':
      return 'bg-solar/15 text-solar-bright';
    case 'overtime_start':
      return 'bg-heat/15 text-[#FCD34D]';
    case 'match_end':
      return 'bg-white/10 text-ink';
    case 'intermission':
      return 'bg-tally-program/20 text-[#FCA5A5]';
    case 'kickoff':
      return 'bg-[#38BDF8]/15 text-[#7DD3FC]';
    default:
      return 'bg-white/10 text-ink-dim';
  }
}

export function DirectorDeck() {
  const snapshot = useAppStore((s) => s.snapshot);
  const loadPreview = useAppStore((s) => s.loadPreview);
  const take = useAppStore((s) => s.take);
  const panic = useAppStore((s) => s.panic);
  const goal = useAppStore((s) => s.goal);
  const overtime = useAppStore((s) => s.overtime);
  const advance = useAppStore((s) => s.advance);
  const replay = useAppStore((s) => s.replay);
  const hitPad = useAppStore((s) => s.hitPad);
  const [stinger, setStinger] = useState(false);

  if (!snapshot) return null;

  const program = snapshot.matches.find((m) => m.match_id === snapshot.program_match_id) ?? null;
  const preview = snapshot.matches.find((m) => m.match_id === snapshot.preview_match_id) ?? null;
  const programFinished = program?.clock.phase === 'POST_MATCH';
  const canTake =
    !!program && !!preview && preview.match_id !== program.match_id && !snapshot.panic_active;
  const canEditProgram = !!program && !snapshot.panic_active && !programFinished;
  const programInOvertime = program ? isOvertimeClock(program.clock) : false;

  const handleTake = async () => {
    if (canTake) {
      setStinger(true);
      window.setTimeout(() => setStinger(false), 320);
    }
    await take();
  };

  const takeTitle = snapshot.panic_active
    ? 'Clear Panic Standby before cutting'
    : !program || !preview || preview.match_id === program.match_id
      ? 'Load a different match into Preview first'
      : 'Manual TAKE with stinger — cuts Preview to Program (Enter)';

  return (
    <div className="space-y-4">
      <div className="grid gap-4 xl:grid-cols-2">
        <Monitor kind="preview" match={preview} panicActive={false} stinger={false} />
        <Monitor
          kind="program"
          match={program}
          panicActive={snapshot.panic_active}
          stinger={stinger}
        />
      </div>

      <div className="flex flex-wrap items-center gap-2 rounded-xl border border-line bg-elevated p-3">
        <button
          type="button"
          onClick={() => void handleTake()}
          disabled={!canTake}
          title={takeTitle}
          className="inline-flex items-center gap-2 rounded-lg bg-solar px-5 py-2.5 text-sm font-extrabold tracking-wide text-[#09090B] shadow-[0_0_24px_rgba(255,138,61,0.25)] transition hover:bg-solar-bright disabled:cursor-not-allowed disabled:opacity-40"
        >
          <span>⚡ TAKE WITH STINGER</span>
          <span className="rounded bg-black/15 px-1.5 py-0.5 font-mono text-[10px]">ENTER</span>
        </button>

        <button
          type="button"
          onClick={() => void goal('blue')}
          disabled={!canEditProgram}
          className="rounded-lg border border-[#38BDF8]/50 bg-[#38BDF8]/10 px-3 py-2 text-xs font-bold tracking-wide text-[#7DD3FC] transition hover:bg-[#38BDF8]/20 disabled:cursor-not-allowed disabled:opacity-40"
        >
          +1 {program?.blue.tag ?? 'BLUE'} GOAL
        </button>
        <button
          type="button"
          onClick={() => void goal('orange')}
          disabled={!canEditProgram}
          className="rounded-lg border border-solar/50 bg-solar/10 px-3 py-2 text-xs font-bold tracking-wide text-solar-bright transition hover:bg-solar/20 disabled:cursor-not-allowed disabled:opacity-40"
        >
          +1 {program?.orange.tag ?? 'ORANGE'} GOAL
        </button>

        <button
          type="button"
          onClick={() => void overtime()}
          disabled={!canEditProgram}
          className="rounded-lg border border-line-strong bg-surface px-3 py-2 text-xs font-bold tracking-wide text-ink-dim transition hover:border-solar/60 hover:text-ink disabled:cursor-not-allowed disabled:opacity-40"
        >
          ⏱ {programInOvertime ? 'RETURN TO REGULATION' : 'SIMULATE OVERTIME FSM'}
        </button>

        <div className="flex items-center gap-1 rounded-lg border border-line bg-surface p-1">
          <button
            type="button"
            onClick={() => void advance(10)}
            disabled={!program}
            title="Advance program clock +10s through the FSM"
            className="rounded px-2 py-1 font-mono text-[10px] font-bold text-ink-dim transition hover:bg-hover hover:text-ink disabled:opacity-40"
          >
            +10s
          </button>
          <button
            type="button"
            onClick={() => void advance(25)}
            disabled={!program}
            title="Advance program clock +25s through the FSM"
            className="rounded px-2 py-1 font-mono text-[10px] font-bold text-ink-dim transition hover:bg-hover hover:text-ink disabled:opacity-40"
          >
            +25s
          </button>
        </div>

        <button
          type="button"
          onClick={() => void replay()}
          disabled={!program}
          className="rounded-lg border border-line-strong bg-surface px-3 py-2 text-xs font-bold tracking-wide text-ink-dim transition hover:border-solar/60 hover:text-ink disabled:cursor-not-allowed disabled:opacity-40"
        >
          🎬 TAG &amp; SAVE REPLAY (15s)
        </button>

        <button
          type="button"
          onClick={() => void panic()}
          className={`ml-auto inline-flex items-center gap-2 rounded-lg px-4 py-2 text-xs font-extrabold tracking-wide transition ${
            snapshot.panic_active
              ? 'bg-tally-program text-white shadow-[0_0_20px_rgba(239,68,68,0.35)] hover:bg-[#F87171]'
              : 'border border-tally-program/50 bg-tally-program/15 text-[#FCA5A5] hover:bg-tally-program hover:text-white'
          }`}
        >
          🛑 {snapshot.panic_active ? 'CLEAR PANIC / RETURN' : 'PANIC / STANDBY'}
          <span className="rounded bg-black/20 px-1.5 py-0.5 font-mono text-[10px]">P</span>
        </button>
      </div>

      <section className="rounded-xl border border-line bg-surface p-4">
        <SectionTitle
          title="SOUNDBOARD · GLOBAL AUDIO BUS"
          meta="cast-audio · routes to CABLE Input / OBS Virtual Audio"
          accent
        />
        <div className="grid grid-cols-2 gap-2 sm:grid-cols-3 lg:grid-cols-6">
          {snapshot.soundboard.map((pad) => (
            <button
              key={pad.id}
              type="button"
              onClick={() => void hitPad(pad.id)}
              className="group flex items-center justify-between gap-2 rounded-lg border border-line bg-elevated px-3 py-2.5 text-left transition hover:border-solar/60 hover:bg-hover"
            >
              <span className="min-w-0">
                <span className="block truncate text-[12.5px] font-bold">{pad.label}</span>
                <span className="block font-mono text-[10px] text-ink-muted">
                  GAIN {pad.gain.toFixed(2)} · {pad.file_path.split('/').pop()}
                </span>
              </span>
              {pad.hotkey && (
                <span className="shrink-0 rounded border border-line-strong bg-surface px-1.5 py-0.5 font-mono text-[10px] font-bold text-solar">
                  {pad.hotkey}
                </span>
              )}
            </button>
          ))}
        </div>
      </section>

      <section>
        <SectionTitle
          title="REDZONE RADAR · CONCURRENT MATCHES"
          meta={`${snapshot.matches.length} live · sorted by Heat Score · advisory only, never auto-cuts`}
          accent
        />
        <div className="grid grid-cols-1 gap-3 sm:grid-cols-2 xl:grid-cols-4">
          {snapshot.matches.map((match) => {
            const inProgram = match.match_id === snapshot.program_match_id;
            const inPreview = match.match_id === snapshot.preview_match_id;
            const heatRing =
              inProgram && !snapshot.panic_active
                ? 'border-tally-program/80 shadow-[0_0_0_1px_rgba(239,68,68,0.55)]'
                : inPreview
                  ? 'border-tally-preview/80 shadow-[0_0_0_1px_rgba(34,197,94,0.55)]'
                  : 'border-line';
            return (
              <button
                key={match.match_id}
                type="button"
                onClick={() => void loadPreview(match.match_id)}
                title={inProgram ? 'This match is on Program' : `Load Match ${match.match_id} into Preview`}
                className={`group rounded-xl border bg-surface p-3.5 text-left transition hover:-translate-y-0.5 hover:border-solar/60 ${heatRing}`}
              >
                <div className="mb-2 flex items-center justify-between gap-2">
                  <span className="truncate font-mono text-[10px] tracking-wide text-ink-muted">
                    MATCH {match.match_id} · {gameLabel(match.game)}
                  </span>
                  <HeatPill heat={match.heat} />
                </div>

                <div className="mb-2 grid grid-cols-[1fr_auto_1fr] items-center gap-2">
                  <div className="min-w-0">
                    <div className="truncate text-[13px] font-bold leading-tight">
                      {match.blue.name}
                    </div>
                    <div className="font-mono text-[10px] text-ink-muted">{match.blue.tag}</div>
                  </div>
                  <div className="font-mono text-base font-extrabold text-solar">
                    {match.blue_score}–{match.orange_score}
                  </div>
                  <div className="min-w-0 text-right">
                    <div className="truncate text-[13px] font-bold leading-tight">
                      {match.orange.name}
                    </div>
                    <div className="font-mono text-[10px] text-ink-muted">{match.orange.tag}</div>
                  </div>
                </div>

                <div className="flex items-center justify-between font-mono text-[11px] text-ink-dim">
                  <span>
                    {match.clock.phase === 'OVERTIME_COUNTUP'
                      ? `OT ${formatClock(match.clock)}`
                      : formatClock(match.clock)}{' '}
                    · {seriesText(match)}
                  </span>
                  {inProgram && !snapshot.panic_active ? (
                    <span className="inline-flex items-center gap-1 font-bold text-[#FCA5A5]">
                      <span className="h-1.5 w-1.5 rounded-full bg-tally-program" />
                      PGM
                    </span>
                  ) : inPreview ? (
                    <span className="inline-flex items-center gap-1 font-bold text-[#86EFAC]">
                      <span className="h-1.5 w-1.5 rounded-full bg-tally-preview" />
                      PVW
                    </span>
                  ) : (
                    <span className="text-ink-muted transition group-hover:text-solar">
                      CLICK → PVW
                    </span>
                  )}
                </div>
              </button>
            );
          })}
        </div>
      </section>

      <div className="grid gap-4 lg:grid-cols-3">
        <section className="rounded-xl border border-line bg-surface p-4">
          <SectionTitle title="INSTANT REPLAY QUEUE" meta={`${snapshot.replays.length} queued`} />
          {snapshot.replays.length === 0 ? (
            <div className="rounded-lg border border-dashed border-line-strong px-3 py-6 text-center text-xs text-ink-muted">
              No replays tagged yet. Press <span className="font-mono text-solar">R</span> or use
              TAG &amp; SAVE REPLAY.
            </div>
          ) : (
            <ul className="space-y-2">
              {snapshot.replays.map((item) => (
                <li
                  key={item.id}
                  className="flex items-center justify-between gap-3 rounded-lg border border-line bg-elevated px-3 py-2"
                >
                  <div className="min-w-0">
                    <div className="truncate text-[12.5px] font-semibold">{item.label}</div>
                    <div className="truncate font-mono text-[10px] text-ink-muted">
                      {shortId(item.id)} ·{' '}
                      {item.save_status === 'saved' || item.save_status === 'processed'
                        ? item.file_path
                        : item.save_status === 'failed'
                          ? `SAVE FAILED: ${item.save_error ?? 'unknown OBS error'}`
                          : item.save_status === 'processing'
                            ? 'RENDERING / UPLOADING…'
                            : 'WAITING FOR OBS SAVE…'}
                    </div>
                  </div>
                  <div className="flex shrink-0 items-center gap-2">
                    {item.slow_mo && (
                      <span className="rounded border border-solar/40 bg-solar/10 px-1.5 py-0.5 font-mono text-[10px] font-bold text-solar-bright">
                        0.6x
                      </span>
                    )}
                    <span
                      className={`font-mono text-[10px] font-bold uppercase ${
                        item.save_status === 'failed'
                          ? 'text-red-400'
                          : item.save_status === 'saved' || item.save_status === 'processed'
                            ? 'text-[#86EFAC]'
                            : 'text-solar-bright'
                      }`}
                    >
                      {item.save_status}
                    </span>
                    <span className="font-mono text-[11px] text-ink-dim">
                      {formatClock({
                        phase: 'REGULATION',
                        regulation_length_ms: 60_000,
                        remaining_ms: item.duration_ms,
                        overtime_elapsed_ms: 0,
                        countdown_ms: 0,
                        paused_from: null,
                        last_tick_ms: 0,
                        manual_override: false,
                      })}
                    </span>
                  </div>
                </li>
              ))}
            </ul>
          )}
        </section>

        <section className="rounded-lg border border-line bg-surface p-4 lg:col-span-2">
          <SectionTitle title="PRODUCER EVENT LOG" meta="newest first" />
          {snapshot.events.length === 0 ? (
            <div className="rounded-lg border border-dashed border-line-strong px-3 py-6 text-center font-mono text-[11px] text-ink-muted">
              ENGINE READY · OBS-WS-v5 STANDBY · {snapshot.matches.length} MATCHES SYNCED FROM LOCAL
              SNAPSHOT · AWAITING PRODUCER INPUT
            </div>
          ) : (
            <div className="max-h-64 space-y-1.5 overflow-y-auto pr-1 font-mono text-[11.5px]">
              {snapshot.events.map((event) => (
                <div key={event.id} className="flex items-start gap-2 leading-relaxed">
                  <span className="shrink-0 text-ink-muted">[{formatTime(event.ts_ms)}]</span>
                  <span
                    className={`w-24 shrink-0 rounded px-1 text-center text-[10px] font-bold uppercase ${kindStyle(
                      event.kind,
                    )}`}
                  >
                    {event.kind.replace(/_/g, ' ')}
                  </span>
                  <span className="text-ink-dim">{event.description}</span>
                </div>
              ))}
            </div>
          )}
        </section>
      </div>
    </div>
  );
}
