import type { RedZoneHeatScore } from '../lib/types';
import { heatText } from '../lib/format';

export function HeatPill({ heat, compact = false }: { heat: RedZoneHeatScore; compact?: boolean }) {
  const style =
    heat.level === 'high'
      ? 'border-tally-program/50 bg-tally-program/15 text-[#FCA5A5]'
      : heat.level === 'med'
        ? 'border-heat/50 bg-heat/15 text-[#FCD34D]'
        : 'border-line bg-white/5 text-ink-muted';
  return (
    <span
      title={heat.reasons.join(' · ')}
      className={`inline-flex shrink-0 items-center gap-1 rounded border px-1.5 py-0.5 font-mono text-[10px] font-bold tracking-wider ${style}`}
    >
      HEAT {heat.score}
      {!compact && ` · ${heatText(heat.level)}`}
    </span>
  );
}
