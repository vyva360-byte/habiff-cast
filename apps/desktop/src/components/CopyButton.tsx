import { useState } from 'react';
import { copyText } from '../lib/clipboard';

export function CopyButton({
  text,
  label = 'COPY',
  className = '',
}: {
  text: string;
  label?: string;
  className?: string;
}) {
  const [copied, setCopied] = useState(false);

  const handleCopy = async () => {
    const ok = await copyText(text);
    if (!ok) return;
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  };

  return (
    <button
      type="button"
      onClick={() => void handleCopy()}
      title={`Copy: ${text}`}
      className={`shrink-0 rounded-md border px-2.5 py-1.5 font-mono text-[10px] font-bold tracking-wider transition ${
        copied
          ? 'border-tally-preview/60 bg-tally-preview/15 text-[#86EFAC]'
          : 'border-line-strong bg-elevated text-ink-dim hover:border-solar/60 hover:text-solar-bright'
      } ${className}`}
    >
      {copied ? 'COPIED ✓' : label}
    </button>
  );
}
