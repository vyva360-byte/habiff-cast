import { useEffect, useState, type FormEvent } from 'react';
import { SectionTitle } from '../components/SectionTitle';
import { winsNeeded } from '../lib/engineMath';
import { clamp } from '../lib/format';
import type { RosterLockManifest, TeamIdentity } from '../lib/types';
import { useAppStore } from '../store';

const BEST_OF_OPTIONS = [1, 3, 5, 7] as const;

const INPUT_CLASS =
  'w-full rounded-lg border border-line-strong bg-void/60 px-3 py-2 text-sm text-ink outline-none placeholder:text-ink-muted focus:border-solar/70';

function Stepper({
  label,
  value,
  max,
  accent,
  onChange,
}: {
  label: string;
  value: number;
  max: number;
  accent: string;
  onChange: (next: number) => void;
}) {
  return (
    <div className="rounded-lg border border-line bg-elevated px-3 py-2.5">
      <div className="mb-2 font-mono text-[10px] tracking-widest text-ink-muted">{label}</div>
      <div className="flex items-center justify-between gap-2">
        <button
          type="button"
          onClick={() => onChange(clamp(value - 1, 0, max))}
          disabled={value <= 0}
          className="h-8 w-8 rounded-md border border-line-strong bg-surface font-mono text-lg font-bold text-ink-dim transition hover:border-solar/60 hover:text-ink disabled:opacity-30"
        >
          −
        </button>
        <span className="font-mono text-2xl font-extrabold" style={{ color: accent }}>
          {value}
        </span>
        <button
          type="button"
          onClick={() => onChange(clamp(value + 1, 0, max))}
          disabled={value >= max}
          className="h-8 w-8 rounded-md border border-line-strong bg-surface font-mono text-lg font-bold text-ink-dim transition hover:border-solar/60 hover:text-ink disabled:opacity-30"
        >
          +
        </button>
      </div>
    </div>
  );
}

export function RosterLockManager() {
  const snapshot = useAppStore((s) => s.snapshot);
  const teams = useAppStore((s) => s.teams);
  const saveTeam = useAppStore((s) => s.saveTeam);
  const lockRoster = useAppStore((s) => s.lockRoster);

  const matches = snapshot?.matches ?? [];
  const [matchId, setMatchId] = useState(snapshot?.program_match_id ?? '');
  const [blueId, setBlueId] = useState('');
  const [orangeId, setOrangeId] = useState('');
  const [bestOf, setBestOf] = useState(5);
  const [blueWins, setBlueWins] = useState(0);
  const [orangeWins, setOrangeWins] = useState(0);

  const [editingId, setEditingId] = useState<string | null>(null);
  const [name, setName] = useState('');
  const [tag, setTag] = useState('');
  const [primary, setPrimary] = useState('#38bdf8');
  const [secondary, setSecondary] = useState('#0c0f1a');
  const [logoUrl, setLogoUrl] = useState('');

  const selectedMatch = matches.find((m) => m.match_id === matchId) ?? matches[0] ?? null;
  const selectedId = selectedMatch?.match_id ?? '';

  useEffect(() => {
    const match = matches.find((m) => m.match_id === matchId) ?? matches[0];
    if (!match) return;
    setBlueId(match.blue.id);
    setOrangeId(match.orange.id);
    setBestOf(match.best_of);
    setBlueWins(match.series_blue_wins);
    setOrangeWins(match.series_orange_wins);
    // Only resync when the operator picks another match or the registry loads.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [matchId, teams.length, matches.length]);

  if (!snapshot) return null;

  const resetForm = () => {
    setEditingId(null);
    setName('');
    setTag('');
    setPrimary('#38bdf8');
    setSecondary('#0c0f1a');
    setLogoUrl('');
  };

  const startEdit = (team: TeamIdentity) => {
    setEditingId(team.id);
    setName(team.name);
    setTag(team.tag);
    setPrimary((team.primary_color || '#38bdf8').toLowerCase());
    setSecondary((team.secondary_color || '#0c0f1a').toLowerCase());
    setLogoUrl(team.logo_url ?? '');
  };

  const handleSaveTeam = async (event: FormEvent) => {
    event.preventDefault();
    const ok = await saveTeam({
      id: editingId ?? `team-${Date.now().toString(36)}`,
      name: name.trim(),
      tag: tag.trim().toUpperCase(),
      primary_color: primary.toUpperCase(),
      secondary_color: secondary.toUpperCase(),
      logo_url: logoUrl.trim() ? logoUrl.trim() : null,
    });
    if (ok) resetForm();
  };

  const teamOptions: TeamIdentity[] = [...teams];
  for (const extra of [selectedMatch?.blue, selectedMatch?.orange]) {
    if (extra && !teamOptions.some((t) => t.id === extra.id)) teamOptions.push(extra);
  }
  const blueTeam = teamOptions.find((t) => t.id === blueId) ?? null;
  const orangeTeam = teamOptions.find((t) => t.id === orangeId) ?? null;
  const needed = winsNeeded(bestOf);
  const maxSeriesWins = needed - 1;
  const sameTeam = !!blueTeam && !!orangeTeam && blueTeam.id === orangeTeam.id;

  const chooseBestOf = (value: number) => {
    setBestOf(value);
    const max = winsNeeded(value) - 1;
    setBlueWins((wins) => clamp(wins, 0, max));
    setOrangeWins((wins) => clamp(wins, 0, max));
  };

  const handleLock = async () => {
    if (!selectedMatch || !blueTeam || !orangeTeam || sameTeam) return;
    const manifest: RosterLockManifest = {
      league_id: 'habiff-league',
      season_id: 'season-01',
      match_id: selectedMatch.match_id,
      blue: { ...blueTeam },
      orange: { ...orangeTeam },
      best_of: bestOf,
      series_blue_wins: blueWins,
      series_orange_wins: orangeWins,
      locked_at_ms: Date.now(),
    };
    await lockRoster(manifest);
  };

  return (
    <div className="grid gap-4 lg:grid-cols-[1.02fr_1fr]">
      <section className="rounded-xl border border-line bg-surface p-4">
        <SectionTitle
          title="TEAM REGISTRY"
          meta={`${teams.length} teams · stored in SQLite roster lock`}
          accent
        />

        <form onSubmit={(e) => void handleSaveTeam(e)} className="mb-4 rounded-xl border border-line bg-elevated p-3.5">
          <div className="mb-3 flex items-center justify-between">
            <span className="font-mono text-[10px] font-bold tracking-widest text-solar">
              {editingId ? `EDIT TEAM · ${editingId}` : 'NEW TEAM'}
            </span>
            {editingId && (
              <button
                type="button"
                onClick={resetForm}
                className="font-mono text-[10px] text-ink-muted underline decoration-dotted hover:text-ink"
              >
                CANCEL EDIT
              </button>
            )}
          </div>
          <div className="grid grid-cols-1 gap-3 sm:grid-cols-[1fr_110px]">
            <label className="block">
              <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
                TEAM NAME
              </span>
              <input
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="Night Owls"
                maxLength={28}
                required
                className={INPUT_CLASS}
              />
            </label>
            <label className="block">
              <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
                TAG (2–4)
              </span>
              <input
                value={tag}
                onChange={(e) => setTag(e.target.value.toUpperCase().replace(/[^A-Z0-9]/g, ''))}
                placeholder="NOW"
                maxLength={4}
                required
                className={`${INPUT_CLASS} font-mono uppercase tracking-widest`}
              />
            </label>
          </div>
          <div className="mt-3 grid grid-cols-1 gap-3 sm:grid-cols-2">
            <div>
              <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
                PRIMARY COLOR
              </span>
              <div className="flex items-center gap-2">
                <input
                  type="color"
                  value={primary}
                  onChange={(e) => setPrimary(e.target.value)}
                  className="h-9 w-11 shrink-0 cursor-pointer rounded-md border border-line-strong bg-transparent p-0.5"
                  aria-label="Primary color picker"
                />
                <input
                  value={primary.toUpperCase()}
                  onChange={(e) => setPrimary(e.target.value)}
                  maxLength={7}
                  className={`${INPUT_CLASS} font-mono uppercase`}
                />
              </div>
            </div>
            <div>
              <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
                SECONDARY COLOR
              </span>
              <div className="flex items-center gap-2">
                <input
                  type="color"
                  value={secondary}
                  onChange={(e) => setSecondary(e.target.value)}
                  className="h-9 w-11 shrink-0 cursor-pointer rounded-md border border-line-strong bg-transparent p-0.5"
                  aria-label="Secondary color picker"
                />
                <input
                  value={secondary.toUpperCase()}
                  onChange={(e) => setSecondary(e.target.value)}
                  maxLength={7}
                  className={`${INPUT_CLASS} font-mono uppercase`}
                />
              </div>
            </div>
          </div>
          <label className="mt-3 block">
            <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
              LOGO URL (OPTIONAL · R2 / LOCAL FILE)
            </span>
            <input
              value={logoUrl}
              onChange={(e) => setLogoUrl(e.target.value)}
              placeholder="https://cdn.habiff.si/logos/team.png"
              className={INPUT_CLASS}
            />
          </label>
          <div className="mt-3 flex items-center justify-end">
            <button
              type="submit"
              className="rounded-lg border border-solar/60 bg-solar/15 px-4 py-2 text-xs font-extrabold tracking-wide text-solar-bright transition hover:bg-solar hover:text-[#09090B]"
            >
              {editingId ? 'UPDATE TEAM' : 'SAVE TEAM'}
            </button>
          </div>
        </form>

        <ul className="max-h-[420px] space-y-2 overflow-y-auto pr-1">
          {teams.map((team) => (
            <li
              key={team.id}
              className="flex items-center gap-2.5 rounded-lg border border-line bg-elevated px-3 py-2"
            >
              <span
                className="h-8 w-1.5 shrink-0 rounded-full"
                style={{ backgroundColor: team.primary_color }}
              />
              <div className="min-w-0 flex-1">
                <div className="truncate text-[13px] font-bold">{team.name}</div>
                <div className="truncate font-mono text-[10px] text-ink-muted">
                  {team.tag} · {team.primary_color.toUpperCase()} / {team.secondary_color.toUpperCase()}
                  {team.logo_url ? ' · LOGO' : ''}
                </div>
              </div>
              <button
                type="button"
                onClick={() => startEdit(team)}
                className={`shrink-0 rounded border px-2 py-1 font-mono text-[10px] font-bold transition ${
                  editingId === team.id
                    ? 'border-solar/60 bg-solar/15 text-solar-bright'
                    : 'border-line-strong bg-surface text-ink-dim hover:border-solar/60 hover:text-solar-bright'
                }`}
              >
                {editingId === team.id ? 'EDITING' : 'EDIT'}
              </button>
            </li>
          ))}
        </ul>
      </section>

      <section className="rounded-xl border border-line bg-surface p-4">
        <SectionTitle
          title="ROSTER LOCK & SERIES MANAGER"
          meta={selectedMatch ? `MATCH ${selectedMatch.match_id}` : 'NO MATCH'}
          accent
        />

        <div className="mb-4 grid grid-cols-1 gap-3 sm:grid-cols-[1fr_auto]">
          <label className="block">
            <span className="mb-1 block font-mono text-[10px] tracking-wider text-ink-muted">
              MATCH
            </span>
            <select
              value={selectedId}
              onChange={(e) => setMatchId(e.target.value)}
              className={INPUT_CLASS}
            >
              {matches.map((match) => (
                <option key={match.match_id} value={match.match_id}>
                  MATCH {match.match_id} · {match.blue.name} vs {match.orange.name}
                </option>
              ))}
            </select>
          </label>
          <div className="flex items-end">
            <span
              className={`inline-flex items-center gap-1.5 rounded-lg border px-3 py-2 font-mono text-[11px] font-bold tracking-wider ${
                selectedMatch?.roster_locked
                  ? 'border-tally-preview/60 bg-tally-preview/15 text-[#86EFAC]'
                  : 'border-heat/60 bg-heat/15 text-[#FCD34D]'
              }`}
            >
              <span
                className={`h-1.5 w-1.5 rounded-full ${
                  selectedMatch?.roster_locked ? 'bg-tally-preview' : 'bg-heat'
                }`}
              />
              {selectedMatch?.roster_locked ? 'ROSTER LOCKED' : 'UNLOCKED'}
            </span>
          </div>
        </div>

        <div className="mb-4 grid grid-cols-1 gap-3 sm:grid-cols-2">
          <label className="block">
            <span className="mb-1 block font-mono text-[10px] tracking-wider text-[#7DD3FC]">
              BLUE SIDE
            </span>
            <select
              value={blueId}
              onChange={(e) => setBlueId(e.target.value)}
              className={`${INPUT_CLASS} border-l-4 border-l-[#38BDF8]`}
            >
              {teamOptions.map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name} ({team.tag})
                </option>
              ))}
            </select>
          </label>
          <label className="block">
            <span className="mb-1 block font-mono text-[10px] tracking-wider text-solar-bright">
              ORANGE SIDE
            </span>
            <select
              value={orangeId}
              onChange={(e) => setOrangeId(e.target.value)}
              className={`${INPUT_CLASS} border-l-4 border-l-[#FF8A3D]`}
            >
              {teamOptions.map((team) => (
                <option key={team.id} value={team.id}>
                  {team.name} ({team.tag})
                </option>
              ))}
            </select>
          </label>
        </div>

        <div className="mb-4">
          <span className="mb-1.5 block font-mono text-[10px] tracking-wider text-ink-muted">
            SERIES FORMAT
          </span>
          <div className="grid grid-cols-4 gap-2">
            {BEST_OF_OPTIONS.map((value) => (
              <button
                key={value}
                type="button"
                onClick={() => chooseBestOf(value)}
                className={`rounded-lg border px-3 py-2 font-mono text-xs font-bold tracking-wider transition ${
                  bestOf === value
                    ? 'border-solar/70 bg-solar/15 text-solar-bright'
                    : 'border-line-strong bg-elevated text-ink-dim hover:border-solar/50 hover:text-ink'
                }`}
              >
                BO{value}
              </button>
            ))}
          </div>
          <div className="mt-1.5 font-mono text-[10px] text-ink-muted">
            FIRST TO {needed} GAME WIN{needed === 1 ? '' : 'S'}
          </div>
        </div>

        <div className="mb-4 grid grid-cols-2 gap-3">
          <Stepper
            label="BLUE SERIES WINS"
            value={blueWins}
            max={maxSeriesWins}
            accent="#38BDF8"
            onChange={setBlueWins}
          />
          <Stepper
            label="ORANGE SERIES WINS"
            value={orangeWins}
            max={maxSeriesWins}
            accent="#FF8A3D"
            onChange={setOrangeWins}
          />
        </div>

        <div className="mb-4 space-y-1.5 rounded-lg border border-line bg-void/60 p-3 font-mono text-[11px] text-ink-dim">
          <div>
            resolve_team_name(blue, &quot;xX_dirty_lobby_Xx&quot;) →{' '}
            <span className="text-solar-bright">
              {selectedMatch?.roster_locked ? selectedMatch.blue.name : 'raw lobby string (unlocked)'}
            </span>
          </div>
          <div>
            resolve_team_name(orange, &quot;lobby_smurf_42&quot;) →{' '}
            <span className="text-solar-bright">
              {selectedMatch?.roster_locked
                ? selectedMatch.orange.name
                : 'raw lobby string (unlocked)'}
            </span>
          </div>
          <div className="pt-1 text-ink-muted">
            Roster Lock is the immutable source of truth. Locked names, tags, colors and logos always
            override in-game strings.
          </div>
        </div>

        {sameTeam && (
          <div className="mb-3 rounded-lg border border-tally-program/50 bg-tally-program/10 px-3 py-2 text-xs text-[#FCA5A5]">
            Blue and Orange must be different teams.
          </div>
        )}

        <button
          type="button"
          onClick={() => void handleLock()}
          disabled={!selectedMatch || !blueTeam || !orangeTeam || sameTeam}
          className="w-full rounded-lg bg-solar px-4 py-3 text-sm font-extrabold tracking-wide text-[#09090B] shadow-[0_0_24px_rgba(255,138,61,0.22)] transition hover:bg-solar-bright disabled:cursor-not-allowed disabled:opacity-40"
        >
          🔒 LOCK ROSTER · {blueTeam?.name ?? '—'} vs {orangeTeam?.name ?? '—'}
        </button>
        <p className="mt-2 text-center font-mono text-[10px] text-ink-muted">
          Writes manifest to SQLite and updates the overlay snapshot immediately.
        </p>
      </section>
    </div>
  );
}
