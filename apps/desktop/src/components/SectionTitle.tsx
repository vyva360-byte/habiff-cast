export function SectionTitle({
  title,
  meta,
  accent = false,
}: {
  title: string;
  meta?: string;
  accent?: boolean;
}) {
  return (
    <div className="mb-3 flex items-baseline justify-between gap-3">
      <h2
        className={`font-mono text-[11px] font-bold tracking-[0.14em] ${
          accent ? 'text-solar' : 'text-ink-dim'
        }`}
      >
        {title}
      </h2>
      {meta && <span className="font-mono text-[10px] text-ink-muted">{meta}</span>}
    </div>
  );
}
