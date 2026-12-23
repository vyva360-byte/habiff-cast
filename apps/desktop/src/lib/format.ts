import type { GameKind, HeatLevel, MatchState } from './types';

export function gameLabel(game: GameKind): string {
  if (typeof game === 'string') {
    const labels: Record<string, string> = {
      rocket_league: 'ROCKET LEAGUE',
      cs2: 'CS2',
      lol: 'LEAGUE OF LEGENDS',
      manual: 'MANUAL DECK',
    };
    return labels[game] ?? game.toUpperCase();
  }
  return game.other.toUpperCase();
}

export function heatText(level: HeatLevel): string {
  return level === 'high' ? 'HIGH' : level === 'med' ? 'MED' : 'LOW';
}

export function seriesText(match: MatchState): string {
  return `BO${match.best_of} · SERIES ${match.series_blue_wins}-${match.series_orange_wins}`;
}

export function phaseText(phase: string): string {
  return phase.replace(/_/g, ' ');
}

export function formatTime(tsMs: number): string {
  const d = new Date(tsMs);
  return [d.getHours(), d.getMinutes(), d.getSeconds()].map((n) => String(n).padStart(2, '0')).join(':');
}

export function shortId(id: string, max = 12): string {
  return id.length > max ? `${id.slice(0, max)}…` : id;
}

export function clamp(value: number, min: number, max: number): number {
  return Math.max(min, Math.min(max, value));
}
