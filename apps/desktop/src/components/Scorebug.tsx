import type { MatchState } from '../lib/types';
import { formatClock, isOvertimeClock } from '../lib/engineMath';
import { phaseText } from '../lib/format';

/** Broadcast scorebug: Roster Lock colors, deterministic clock, boost meters. */
export function Scorebug({ match, big = false }: { match: MatchState; big?: boolean }) {
  const overtime = isOvertimeClock(match.clock);
  const hasBoost = match.players.some((p) => p.boost !== null);
  return (
    <div className="w-full">
      <div className="grid grid-cols-[1fr_auto_1fr] items-stretch overflow-hidden rounded-xl border border-line-strong bg-[#0A0C12]/95">
        <div
          className="flex min-w-0 items-center justify-between gap-2 px-3 py-3"
          style={{
            borderLeft: `4px solid ${match.blue.primary_color}`,
            background: `linear-gradient(90deg, ${match.blue.primary_color}24, transparent)`,
          }}
        >
          <div className="flex min-w-0 items-center gap-2">
            {match.blue.logo_url && (
              <img
                src={match.blue.logo_url}
                alt=""
                className="h-7 w-7 shrink-0 rounded object-contain"
              />
            )}
            <div className="min-w-0 leading-tight">
              <div className={`truncate font-extrabold tracking-tight ${big ? 'text-2xl' : 'text-lg'}`}>
                {match.blue.name}
              </div>
              <div className="font-mono text-[10px] tracking-widest text-ink-muted">
                {match.blue.tag}
              </div>
            </div>
          </div>
          <div className={`font-mono font-extrabold leading-none ${big ? 'text-4xl' : 'text-3xl'}`}>
            {match.blue_score}
          </div>
        </div>

        <div
          className={`flex min-w-[108px] flex-col items-center justify-center px-4 py-2 text-center ${
            overtime ? 'bg-tally-program/25 text-[#FCA5A5]' : 'bg-[#161925] text-white'
          }`}
        >
          <div
            className={`font-mono font-extrabold leading-none ${big ? 'text-3xl' : 'text-2xl'} ${
              overtime ? 'animate-pulse-ot' : ''
            }`}
          >
            {formatClock(match.clock)}
          </div>
          <div className="mt-1.5 font-mono text-[9px] tracking-[0.14em] text-ink-muted">
            {phaseText(match.clock.phase)}
          </div>
        </div>

        <div
          className="flex min-w-0 items-center justify-between gap-2 px-3 py-3"
          style={{
            borderRight: `4px solid ${match.orange.primary_color}`,
            background: `linear-gradient(270deg, ${match.orange.primary_color}24, transparent)`,
          }}
        >
          <div className={`font-mono font-extrabold leading-none ${big ? 'text-4xl' : 'text-3xl'}`}>
            {match.orange_score}
          </div>
          <div className="flex min-w-0 flex-row-reverse items-center gap-2">
            {match.orange.logo_url && (
              <img
                src={match.orange.logo_url}
                alt=""
                className="h-7 w-7 shrink-0 rounded object-contain"
              />
            )}
            <div className="min-w-0 text-right leading-tight">
              <div className={`truncate font-extrabold tracking-tight ${big ? 'text-2xl' : 'text-lg'}`}>
                {match.orange.name}
              </div>
              <div className="font-mono text-[10px] tracking-widest text-ink-muted">
                {match.orange.tag}
              </div>
            </div>
          </div>
        </div>
      </div>

      {hasBoost && (
        <div className="mt-2.5 grid grid-cols-2 gap-x-4 gap-y-1">
          {(['blue', 'orange'] as const).map((side) => (
            <div key={side} className="flex flex-col gap-1">
              {match.players
                .filter((p) => p.side === side)
                .map((player) => {
                  const boost = player.boost ?? 0;
                  return (
                    <div
                      key={`${side}-${player.name}`}
                      className="flex items-center gap-1.5 font-mono text-[10px] text-ink-dim"
                    >
                      <span className="w-12 truncate">{player.name}</span>
                      <div className="h-1.5 flex-1 overflow-hidden rounded-full bg-white/10">
                        <div
                          className="h-full rounded-full transition-[width] duration-200"
                          style={{
                            width: `${boost}%`,
                            backgroundColor: side === 'blue' ? '#38BDF8' : '#FF8A3D',
                          }}
                        />
                      </div>
                      <span className={`w-6 text-right ${boost >= 90 ? 'text-solar' : ''}`}>
                        {boost}
                      </span>
                    </div>
                  );
                })}
            </div>
          ))}
        </div>
      )}
    </div>
  );
}
