// Browser-preview mirror of cast-schema's deterministic heat score and clock
// helpers. The desktop shell (Tauri) uses the Rust implementation directly.

import type { ClockState, HeatLevel, MatchState, RedZoneHeatScore } from './types';

export function winsNeeded(bestOf: number): number {
  return Math.floor(bestOf / 2) + 1;
}

export function heatLevel(score: number): HeatLevel {
  if (score >= 70) return 'high';
  if (score >= 40) return 'med';
  return 'low';
}

export function isOvertimeClock(clock: ClockState): boolean {
  return clock.phase === 'OVERTIME_COUNTUP' || (clock.phase === 'PAUSED' && clock.paused_from === 'OVERTIME_COUNTUP');
}

function floorClock(ms: number): string {
  const total = Math.floor(Math.max(0, ms) / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`;
}

function ceilClock(ms: number): string {
  const total = Math.ceil(Math.max(0, ms) / 1000);
  return `${Math.floor(total / 60)}:${String(total % 60).padStart(2, '0')}`;
}

/** Mirror of ClockState::display in cast-schema. */
export function formatClock(clock: ClockState): string {
  if (clock.phase === 'COUNTDOWN') return ceilClock(clock.countdown_ms);
  if (isOvertimeClock(clock)) return `+${floorClock(clock.overtime_elapsed_ms)}`;
  return ceilClock(clock.remaining_ms);
}

/** Mirror of cast_schema::heat::compute_heat (deterministic, 0-100). */
export function computeHeat(match: MatchState): RedZoneHeatScore {
  const phase = match.clock.phase;
  if (phase === 'POST_MATCH' || phase === 'PRE_MATCH') {
    return { score: 0, level: 'low', reasons: [phase === 'POST_MATCH' ? 'match ended' : 'pre-match'] };
  }
  if (phase === 'INTERMISSION' || phase === 'COUNTDOWN') {
    return { score: 5, level: 'low', reasons: ['between games'] };
  }

  let score = 0;
  const reasons: string[] = [];
  const diff = Math.abs(match.blue_score - match.orange_score);
  const closeness = diff === 0 ? 30 : diff === 1 ? 26 : diff === 2 ? 18 : diff === 3 ? 8 : 0;
  if (closeness > 0) {
    score += closeness;
    reasons.push(diff === 0 ? 'tied score' : diff === 1 ? 'one-goal game' : diff === 2 ? 'two-goal game' : 'close score');
  }

  const effective = phase === 'PAUSED' ? (match.clock.paused_from ?? 'REGULATION') : phase;
  if (effective === 'OVERTIME_COUNTUP') {
    score += 20;
    score += 25;
    reasons.push('overtime', 'clock pressure');
    if (diff === 0) {
      score += 10;
      reasons.push('sudden death');
    }
  } else {
    const length = Math.max(1, match.clock.regulation_length_ms);
    const fractionLeft = Math.max(0, match.clock.remaining_ms) / length;
    if (fractionLeft <= 0.25) {
      score += 25;
      reasons.push('late clock');
    } else if (fractionLeft <= 0.5) {
      score += 15;
      reasons.push('second half');
    } else if (fractionLeft <= 0.75) {
      score += 8;
      reasons.push('mid game');
    }
    if (match.clock.remaining_ms <= 30_000 && diff <= 1) {
      score += 15;
      reasons.push('clutch window');
    }
  }

  const needed = winsNeeded(match.best_of);
  const bluePoint = match.series_blue_wins + 1 >= needed;
  const orangePoint = match.series_orange_wins + 1 >= needed;
  if (bluePoint && orangePoint) {
    score += 15;
    reasons.push('winner-takes-series');
  } else if (bluePoint || orangePoint) {
    score += 10;
    reasons.push('series match point');
  }

  const clamped = Math.max(0, Math.min(100, score));
  return { score: clamped, level: heatLevel(clamped), reasons };
}
