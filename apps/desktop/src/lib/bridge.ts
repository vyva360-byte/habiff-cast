// Desktop bridge: Tauri IPC commands in the packaged app, and a complete
// in-browser LocalEngine fallback for `pnpm dev` / static previews. Both
// implement the same command names and payloads as the Rust command core.

import { invoke, isTauri } from '@tauri-apps/api/core';
import { DEMO_SNAPSHOT } from './demoSnapshot';
import { computeHeat, formatClock, winsNeeded } from './engineMath';
import { clamp } from './format';
import type {
  BroadcastEvent,
  BroadcastSnapshot,
  DeckKeyState,
  DoctorCheck,
  FixResult,
  LicenseView,
  MatchState,
  PreflightReport,
  ReplayItem,
  RosterLockManifest,
  Side,
  SoundboardPadView,
  SoundboardPlayResult,
  TeamIdentity,
  UiSnapshot,
  VdoLink,
  VdoRoomView,
} from './types';

export type BridgeMode = 'TAURI' | 'BROWSER';

export const bridgeMode: BridgeMode = isTauri() ? 'TAURI' : 'BROWSER';

export const OVERLAY_ROUTES = [
  '/overlay/scorebug',
  '/overlay/ticker',
  '/overlay/intermission',
  '/overlay/lower-third',
] as const;

export interface DesktopBridge {
  getSnapshot(): Promise<UiSnapshot>;
  listTeams(): Promise<TeamIdentity[]>;
  loadPreview(matchId: string): Promise<UiSnapshot>;
  takeStinger(): Promise<UiSnapshot>;
  panicStandby(): Promise<UiSnapshot>;
  addGoal(side: Side): Promise<UiSnapshot>;
  simulateOvertime(): Promise<UiSnapshot>;
  advanceClock(deltaSeconds: number): Promise<UiSnapshot>;
  tagReplay(durationSecs?: number): Promise<UiSnapshot>;
  createOrUpdateTeam(team: TeamIdentity): Promise<TeamIdentity[]>;
  lockRoster(manifest: RosterLockManifest): Promise<UiSnapshot>;
  generateVdoRoom(hostCount: number): Promise<UiSnapshot>;
  runPreflight(): Promise<PreflightReport>;
  fixDependency(checkId: string): Promise<FixResult>;
  getSoundboardPads(): Promise<SoundboardPadView[]>;
  triggerSoundboard(padId: string): Promise<SoundboardPlayResult>;
  getDeckLayout(): Promise<DeckKeyState[]>;
  licenseStatus(token: string | null): Promise<UiSnapshot>;
}

export function errorMessage(error: unknown): string {
  if (error instanceof Error) return error.message;
  if (typeof error === 'string') return error;
  return 'Unexpected error';
}

function clone<T>(value: T): T {
  return JSON.parse(JSON.stringify(value)) as T;
}

function uuid(): string {
  if (typeof crypto !== 'undefined' && typeof crypto.randomUUID === 'function') {
    return crypto.randomUUID();
  }
  return `${Date.now().toString(16)}-${Math.random().toString(16).slice(2)}`;
}

function randomHex(length: number): string {
  const bytes = new Uint8Array(Math.ceil(length / 2));
  crypto.getRandomValues(bytes);
  return Array.from(bytes, (b) => b.toString(16).padStart(2, '0'))
    .join('')
    .slice(0, length);
}

function randomPin(): string {
  const buf = new Uint32Array(1);
  crypto.getRandomValues(buf);
  return String(buf[0] % 1_000_000).padStart(6, '0');
}

function sortByHeat(matches: MatchState[]): MatchState[] {
  return [...matches].sort(
    (a, b) => b.heat.score - a.heat.score || a.match_id.localeCompare(b.match_id),
  );
}

function validateTeam(team: TeamIdentity): string | null {
  if (!team.id.trim()) return 'invalid field `team.id`: must not be empty';
  if (!team.name.trim()) return 'invalid field `team.name`: must not be empty';
  const tag = team.tag.trim().toUpperCase();
  if (tag.length < 2 || tag.length > 4 || !/^[A-Z0-9]+$/.test(tag)) {
    return 'invalid field `team.tag`: must be 2-4 alphanumeric characters';
  }
  if (!/^#[0-9a-fA-F]{6}$/.test(team.primary_color)) {
    return 'invalid field `team.primary_color`: must be a #RRGGBB hex color';
  }
  if (!/^#[0-9a-fA-F]{6}$/.test(team.secondary_color)) {
    return 'invalid field `team.secondary_color`: must be a #RRGGBB hex color';
  }
  return null;
}

const COMMUNITY_LICENSE: LicenseView = {
  tier: 'community',
  label: 'COMMUNITY CORE',
  valid: true,
  status: 'community',
  seat_limit: 1,
  max_matches: 1,
  max_hosts: 2,
  r2_quota_gb: 0,
  watermark: true,
  features: [],
  period_end: null,
  expires_at: null,
  offline_grace_days:14,
  message: 'Browser preview runs on the free Community Core tier. Ed25519 license checks run in the desktop shell.',
};

const DEFAULT_PADS: SoundboardPadView[] = [
  { id: 'sfx-goal-horn', label: 'Goal Horn', file_path: 'sfx/goal_horn.wav', gain: 0.9, hotkey: 'F1' },
  { id: 'sfx-redzone-whip', label: 'RedZone Whip', file_path: 'sfx/redzone_whip.wav', gain: 0.8, hotkey: 'F2' },
  { id: 'sfx-ot-siren', label: 'OT Siren', file_path: 'sfx/ot_siren.wav', gain: 0.85, hotkey: 'F3' },
  { id: 'sfx-crowd-pop', label: 'Crowd Pop', file_path: 'sfx/crowd_pop.wav', gain: 0.7, hotkey: 'F4' },
  { id: 'sfx-air-horn', label: 'Air Horn', file_path: 'sfx/air_horn.wav', gain: 0.8, hotkey: 'F5' },
  { id: 'sfx-buzzer', label: 'Period Buzzer', file_path: 'sfx/buzzer.wav', gain: 0.9, hotkey: 'F6' },
];

const SIMULATED_PREFLIGHT: DoctorCheck[] = [
  {
    id: 'os_gpu',
    label: 'Windows OS & GPU',
    status: 'pass',
    detail: 'Windows 11 producer host (simulated in browser preview; real probes run in the Tauri shell)',
    fix_hint: '',
    auto_fixable: false,
  },
  {
    id: 'obs_install',
    label: 'OBS Studio >= 28',
    status: 'pass',
    detail: 'OBS executable found at C:\\Program Files\\obs-studio\\bin\\64bit\\obs64.exe (version 30.2.3)',
    fix_hint: '',
    auto_fixable: true,
  },
  {
    id: 'obs_ws_v5',
    label: 'OBS WebSocket v5',
    status: 'warn',
    detail: '127.0.0.1:4455 is not reachable (open OBS and enable the WebSocket server)',
    fix_hint: 'Tools > WebSocket Server Settings > enable the server on port 4455, then restart OBS',
    auto_fixable: false,
  },
  {
    id: 'nvenc_av1',
    label: 'NVENC / AV1 encoders',
    status: 'pass',
    detail: 'Encoders reported by ffmpeg: h264_nvenc, hevc_nvenc, av1_nvenc',
    fix_hint: '',
    auto_fixable: true,
  },
  {
    id: 'bakkesmod_sos',
    label: 'BakkesMod SOS plugin',
    status: 'pass',
    detail: 'SOS plugin found: BakkesModSOS.dll in bakkesmod\\plugins',
    fix_hint: '',
    auto_fixable: true,
  },
  {
    id: 'virtual_audio',
    label: 'Virtual audio cable',
    status: 'pass',
    detail: 'Virtual audio cable install found at C:\\Program Files\\VB-Audio\\VirtualCable',
    fix_hint: '',
    auto_fixable: false,
  },
  {
    id: 'overlay_port',
    label: 'Local overlay host port',
    status: 'pass',
    detail: 'TCP port 4880 is free for the local overlay host (http://127.0.0.1:4880)',
    fix_hint: '',
    auto_fixable: false,
  },
  {
    id: 'webrtc_port',
    label: 'MediaMTX WebRTC port',
    status: 'pass',
    detail: 'TCP port 8889 is available for the MediaMTX sidecar',
    fix_hint: '',
    auto_fixable: false,
  },
  {
    id: 'srt_port',
    label: 'MediaMTX SRT ingest port',
    status: 'pass',
    detail: 'UDP port 8890 is available for MediaMTX SRT ingest',
    fix_hint: '',
    auto_fixable: false,
  },
  {
    id: 'sidecar_checksums',
    label: 'Sidecar checksums',
    status: 'skipped',
    detail: 'No sidecar manifest bundled in browser preview',
    fix_hint: '',
    auto_fixable: false,
  },
];

interface LocalState {
  matches: MatchState[];
  programId: string;
  previewId: string;
  panicActive: boolean;
  watermark: boolean;
  replays: ReplayItem[];
  events: BroadcastEvent[];
  license: LicenseView;
  vdoRoom: VdoRoomView | null;
  pads: SoundboardPadView[];
  teams: TeamIdentity[];
  preflight: PreflightReport | null;
  playSeq: number;
}

/** Complete in-browser implementation of the Director commands. */
export class LocalEngine implements DesktopBridge {
  private state: LocalState;
  private lastTs = 1_766_400_000_000;

  constructor() {
    const demo: BroadcastSnapshot = clone(DEMO_SNAPSHOT);
    const teams = new Map<string, TeamIdentity>();
    for (const match of demo.matches) {
      teams.set(match.blue.id, clone(match.blue));
      teams.set(match.orange.id, clone(match.orange));
    }
    this.state = {
      matches: clone(demo.matches),
      programId: demo.program_match_id ?? demo.matches[0].match_id,
      previewId: demo.preview_match_id ?? demo.program_match_id ?? demo.matches[0].match_id,
      panicActive: false,
      watermark: demo.watermark,
      replays: [],
      events: [],
      license: clone(COMMUNITY_LICENSE),
      vdoRoom: null,
      pads: clone(DEFAULT_PADS),
      teams: [...teams.values()].sort((a, b) => a.name.localeCompare(b.name)),
      preflight: null,
      playSeq: 0,
    };
  }

  private nextTs(): number {
    const now = Date.now();
    this.lastTs = Math.max(now, this.lastTs + 1);
    return this.lastTs;
  }

  private findMatch(matchId: string): MatchState | undefined {
    return this.state.matches.find((m) => m.match_id === matchId);
  }

  private programMatch(): MatchState {
    const match = this.findMatch(this.state.programId);
    if (!match) throw new Error(`not found: program match ${this.state.programId}`);
    return match;
  }

  private pushEvent(event: BroadcastEvent): void {
    this.state.events.push(event);
    if (this.state.events.length > 2000) {
      this.state.events.splice(0, this.state.events.length - 2000);
    }
  }

  private makeEvent(
    matchId: string,
    kind: string,
    description: string,
    extra: Partial<BroadcastEvent> = {},
  ): BroadcastEvent {
    return {
      id: uuid(),
      match_id: matchId,
      ts_ms: this.nextTs(),
      kind,
      side: null,
      player: null,
      description,
      replay_tag: false,
      payload: null,
      ...extra,
    };
  }

  private deckLayout(): DeckKeyState[] {
    const ordered = sortByHeat(this.state.matches);
    const programIndex = ordered.findIndex((m) => m.match_id === this.state.programId);
    const previewIndex = ordered.findIndex((m) => m.match_id === this.state.previewId);
    const keys: DeckKeyState[] = [];
    for (let index = 0; index < 12; index++) {
      const match = ordered[index];
      if (match) {
        let color = 'idle';
        let sublabel = `HEAT ${match.heat.score}`;
        let hex = '#1F2430';
        let flashing = false;
        if (index === programIndex) {
          color = 'program';
          sublabel = 'PGM';
          hex = '#EF4444';
        } else if (index === previewIndex) {
          color = 'preview';
          sublabel = 'PVW';
          hex = '#22C55E';
        } else if (match.heat.score > 80) {
          color = 'heat_alert';
          sublabel = `HOT ${match.heat.score}`;
          hex = '#F59E0B';
          flashing = true;
        }
        keys.push({
          index,
          label: `${match.blue.tag} vs ${match.orange.tag}`,
          sublabel,
          color,
          hex,
          flashing,
          action: { type: 'preview_match', index },
        });
      } else {
        keys.push({
          index,
          label: 'EMPTY',
          sublabel: '',
          color: 'idle',
          hex: '#1F2430',
          flashing: false,
          action: null,
        });
      }
    }
    keys.push({
      index: 12,
      label: 'TAKE',
      sublabel: 'STINGER',
      color: 'idle',
      hex: '#1F2430',
      flashing: false,
      action: { type: 'take' },
    });
    keys.push({
      index: 13,
      label: 'REPLAY',
      sublabel: 'CLIP 15s',
      color: 'idle',
      hex: '#1F2430',
      flashing: false,
      action: { type: 'replay_tag' },
    });
    keys.push({
      index: 14,
      label: 'PANIC',
      sublabel: 'STANDBY',
      color: 'heat_alert',
      hex: '#F59E0B',
      flashing: false,
      action: { type: 'panic_toggle' },
    });
    return keys;
  }

  private snapshot(): UiSnapshot {
    const s = this.state;
    return {
      now_ms: Date.now(),
      program_match_id: s.programId,
      preview_match_id: s.previewId,
      panic_active: s.panicActive,
      watermark: s.watermark,
      matches: sortByHeat(s.matches).map((m) => clone(m)),
      replays: clone(s.replays),
      events: clone(s.events.slice().reverse().slice(0, 60)),
      license: clone(s.license),
      vdo_room: clone(s.vdoRoom),
      soundboard: clone(s.pads),
      hardware_keys: this.deckLayout(),
      overlay_routes: [...OVERLAY_ROUTES],
      obs: { enabled: false, connected: false, last_action: null, last_error: null },
    };
  }

  async getSnapshot(): Promise<UiSnapshot> {
    return this.snapshot();
  }

  async listTeams(): Promise<TeamIdentity[]> {
    return clone(this.state.teams);
  }

  async loadPreview(matchId: string): Promise<UiSnapshot> {
    const match = this.findMatch(matchId);
    if (!match) throw new Error(`not found: match ${matchId}`);
    if (this.state.programId === matchId) throw new Error('that match is already on program');
    this.state.previewId = matchId;
    this.pushEvent(
      this.makeEvent(
        matchId,
        'custom',
        `PREVIEW LOADED → Match ${matchId} (${match.blue.name} vs ${match.orange.name}) · Roster Lock verified`,
        { payload: { macro: 'preview_loaded', match_id: matchId } },
      ),
    );
    return this.snapshot();
  }

  async takeStinger(): Promise<UiSnapshot> {
    if (this.state.panicActive) {
      throw new Error('panic standby is active; clear it before editing the program match');
    }
    const previewId = this.state.previewId;
    const preview = this.findMatch(previewId);
    if (!preview || previewId === this.state.programId) {
      throw new Error('no preview match is loaded');
    }
    const previous = this.state.programId;
    this.state.programId = previewId;
    this.state.previewId = previous;
    const program = this.programMatch();
    this.pushEvent(
      this.makeEvent(
        previewId,
        'custom',
        `ATOMIC TAKE → OBS stinger fired → Program cut to ${program.blue.name} vs ${program.orange.name} · Overlay WS swapped`,
        {
          payload: {
            macro: 'take_stinger',
            target_match_id: previewId,
            previous_match_id: previous,
            trigger: 'manual_producer',
          },
        },
      ),
    );
    return this.snapshot();
  }

  async panicStandby(): Promise<UiSnapshot> {
    this.state.panicActive = !this.state.panicActive;
    if (this.state.panicActive) {
      this.pushEvent(
        this.makeEvent(
          this.state.programId,
          'intermission',
          'PANIC STANDBY ENGAGED → OBS forced to Intermission Desk · Desktop exposure blocked · Host mics preserved',
          { payload: { panic_active: true } },
        ),
      );
    } else {
      this.pushEvent(
        this.makeEvent(
          this.state.programId,
          'custom',
          `PANIC CLEARED → Returned to Match ${this.state.programId}`,
          { payload: { panic_active: false } },
        ),
      );
    }
    return this.snapshot();
  }

  async addGoal(side: Side): Promise<UiSnapshot> {
    if (this.state.panicActive) {
      throw new Error('panic standby is active; clear it before editing the program match');
    }
    const match = this.programMatch();
    if (match.clock.phase === 'POST_MATCH') throw new Error('match has ended');
    if (side === 'blue') match.blue_score += 1;
    else match.orange_score += 1;
    const team = side === 'blue' ? match.blue : match.orange;
    const overtime = match.clock.phase === 'OVERTIME_COUNTUP';
    if (overtime) {
      match.clock.phase = 'POST_MATCH';
      match.clock.paused_from = null;
    }
    match.clock.last_tick_ms = this.nextTs();
    match.heat = computeHeat(match);
    match.updated_at_ms = this.nextTs();
    const description = overtime
      ? `OVERTIME WINNER → ${team.name} · Score ${match.blue_score}-${match.orange_score} · Match ended · Replay marker auto-tagged`
      : `TELEMETRY EVENT → GOAL (${team.name}) · Score ${match.blue_score}-${match.orange_score} · Replay marker auto-tagged`;
    this.pushEvent(
      this.makeEvent(match.match_id, 'goal', description, {
        side,
        replay_tag: true,
        payload: {
          blue_score: match.blue_score,
          orange_score: match.orange_score,
          ...(overtime ? { overtime_winner: side } : {}),
        },
      }),
    );
    return this.snapshot();
  }

  async simulateOvertime(): Promise<UiSnapshot> {
    if (this.state.panicActive) {
      throw new Error('panic standby is active; clear it before editing the program match');
    }
    const match = this.programMatch();
    const t = this.nextTs();
    if (match.clock.phase === 'POST_MATCH') throw new Error('match has ended');
    if (match.clock.phase === 'OVERTIME_COUNTUP') {
      match.clock.phase = 'REGULATION';
      match.clock.remaining_ms = match.clock.regulation_length_ms;
      match.clock.overtime_elapsed_ms = 0;
      match.clock.paused_from = null;
      match.clock.manual_override = false;
      match.clock.last_tick_ms = t;
      this.pushEvent(
        this.makeEvent(match.match_id, 'kickoff', 'CLOCK FSM → REGULATION restored (fresh clock)', {
          payload: { phase: 'REGULATION' },
        }),
      );
    } else {
      match.clock.phase = 'OVERTIME_COUNTUP';
      match.clock.remaining_ms = 0;
      match.clock.overtime_elapsed_ms = 0;
      match.clock.paused_from = null;
      match.clock.manual_override = true;
      match.clock.last_tick_ms = t;
      this.pushEvent(
        this.makeEvent(match.match_id, 'overtime_start', 'CLOCK FSM → OVERTIME_COUNTUP (+0:00)', {
          payload: { phase: 'OVERTIME_COUNTUP' },
        }),
      );
    }
    match.heat = computeHeat(match);
    match.updated_at_ms = this.nextTs();
    return this.snapshot();
  }

  async advanceClock(deltaSeconds: number): Promise<UiSnapshot> {
    const match = this.programMatch();
    const clock = match.clock;
    const deltaMs = Math.round(clamp(deltaSeconds, 0, 3600) * 1000);
    clock.last_tick_ms += Math.max(1, deltaMs);
    const events: BroadcastEvent[] = [];
    if (clock.phase === 'REGULATION') {
      clock.remaining_ms = Math.max(0, clock.remaining_ms - deltaMs);
      if (clock.remaining_ms === 0) {
        if (match.blue_score === match.orange_score) {
          clock.phase = 'OVERTIME_COUNTUP';
          clock.overtime_elapsed_ms = 0;
          events.push(
            this.makeEvent(match.match_id, 'overtime_start', 'CLOCK FSM → 0:00 tie → OVERTIME_COUNTUP'),
          );
        } else {
          clock.phase = 'POST_MATCH';
          events.push(
            this.makeEvent(match.match_id, 'match_end', 'CLOCK FSM → regulation ended → POST_MATCH'),
          );
        }
      }
    } else if (clock.phase === 'OVERTIME_COUNTUP') {
      clock.overtime_elapsed_ms += deltaMs;
    }
    match.heat = computeHeat(match);
    match.updated_at_ms = this.nextTs();
    for (const event of events) this.pushEvent(event);
    return this.snapshot();
  }

  async tagReplay(durationSecs?: number): Promise<UiSnapshot> {
    const program = this.programMatch();
    const seconds = clamp(durationSecs ?? 15, 1, 60);
    const id = `clip-${randomHex(10)}`;
    const filePath = `clips/${program.match_id}/${id}.mp4`;
    const item: ReplayItem = {
      id,
      match_id: program.match_id,
      event_id: null,
      label: `${program.blue.name} vs ${program.orange.name} · ${seconds.toFixed(0)}s replay`,
      duration_ms: Math.round(seconds * 1000),
      slow_mo: true,
      file_path: filePath,
      created_at_ms: this.nextTs(),
      r2_key: filePath,
    };
    this.state.replays.unshift(item);
    this.pushEvent(
      this.makeEvent(
        program.match_id,
        'replay_tagged',
        `REPLAY ENGINE → OBS SaveReplayBuffer → FFmpeg trimmed ${seconds.toFixed(0)}s clip (0.6x slow-mo queued) → R2 upload + Sundial 9:16 ready`,
        {
          replay_tag: true,
          payload: { duration_ms: Math.round(seconds * 1000), slow_mo: 0.6, r2_key: filePath },
        },
      ),
    );
    return this.snapshot();
  }

  async createOrUpdateTeam(team: TeamIdentity): Promise<TeamIdentity[]> {
    const normalized: TeamIdentity = { ...team, tag: team.tag.trim().toUpperCase() };
    const problem = validateTeam(normalized);
    if (problem) throw new Error(problem);
    const index = this.state.teams.findIndex((t) => t.id === normalized.id);
    if (index >= 0) this.state.teams[index] = normalized;
    else this.state.teams.push(normalized);
    this.state.teams.sort((a, b) => a.name.localeCompare(b.name));
    return clone(this.state.teams);
  }

  async lockRoster(manifest: RosterLockManifest): Promise<UiSnapshot> {
    const blue: TeamIdentity = { ...manifest.blue, tag: manifest.blue.tag.trim().toUpperCase() };
    const orange: TeamIdentity = {
      ...manifest.orange,
      tag: manifest.orange.tag.trim().toUpperCase(),
    };
    const problem = validateTeam(blue) ?? validateTeam(orange);
    if (problem) throw new Error(problem);
    if (blue.id === orange.id) throw new Error('invalid field `orange.id`: blue and orange teams must differ');
    if (![1, 3, 5, 7].includes(manifest.best_of)) {
      throw new Error('invalid field `best_of`: must be one of 1, 3, 5 or 7');
    }
    const needed = winsNeeded(manifest.best_of);
    if (manifest.series_blue_wins >= needed || manifest.series_orange_wins >= needed) {
      throw new Error('invalid field `series_wins`: a team already has enough wins to end the series');
    }
    const match = this.findMatch(manifest.match_id);
    if (!match) throw new Error(`not found: match ${manifest.match_id}`);
    match.blue = blue;
    match.orange = orange;
    match.best_of = manifest.best_of;
    match.series_blue_wins = manifest.series_blue_wins;
    match.series_orange_wins = manifest.series_orange_wins;
    match.roster_locked = true;
    match.heat = computeHeat(match);
    match.updated_at_ms = this.nextTs();
    this.pushEvent(
      this.makeEvent(
        match.match_id,
        'kickoff',
        `ROSTER LOCKED → ${blue.name} (${blue.tag}) vs ${orange.name} (${orange.tag}) · BO${manifest.best_of} · Series ${manifest.series_blue_wins}-${manifest.series_orange_wins} · Lobby strings overridden`,
        {
          payload: {
            macro: 'roster_lock',
            match_id: manifest.match_id,
            league_id: manifest.league_id,
            season_id: manifest.season_id,
          },
        },
      ),
    );
    return this.snapshot();
  }

  async generateVdoRoom(hostCount: number): Promise<UiSnapshot> {
    const roomId = `habiff-cast-${randomHex(8)}`;
    const pin = randomPin();
    const hosts = clamp(hostCount, 1, 4);
    const links: VdoLink[] = [
      {
        role: 'director',
        label: 'Director (you)',
        url: `https://vdo.ninja/?director=${roomId}&p=${pin}`,
      },
    ];
    for (let index = 1; index <= hosts; index++) {
      links.push({
        role: `caster${index}`,
        label: `Caster ${index}`,
        url: `https://vdo.ninja/?push=${roomId}-c${index}&room=${roomId}&p=${pin}&label=Caster%20${index}`,
      });
    }
    links.push({
      role: 'analyst',
      label: 'Analyst',
      url: `https://vdo.ninja/?push=${roomId}-an&room=${roomId}&p=${pin}&label=Analyst`,
    });
    links.push({
      role: 'guest',
      label: 'Guest',
      url: `https://vdo.ninja/?push=${roomId}-guest&room=${roomId}&p=${pin}&label=Guest`,
    });
    this.state.vdoRoom = { room_id: roomId, pin, created_at_ms: this.nextTs(), links };
    return this.snapshot();
  }

  async runPreflight(): Promise<PreflightReport> {
    this.state.preflight = {
      checks: clone(SIMULATED_PREFLIGHT),
      generated_at_ms: Date.now(),
    };
    return clone(this.state.preflight);
  }

  async fixDependency(checkId: string): Promise<FixResult> {
    if (!this.state.preflight) await this.runPreflight();
    const report = this.state.preflight;
    if (!report) throw new Error('preflight report unavailable');
    const check = report.checks.find((c) => c.id === checkId);
    if (!check) {
      return { check_id: checkId, applied: false, message: `Unknown check \`${checkId}\`: nothing to fix.`, report: clone(report) };
    }
    if (check.status === 'pass') {
      return { check_id: checkId, applied: false, message: `"${check.label}" already passes.`, report: clone(report) };
    }
    if (check.id === 'obs_ws_v5' || check.auto_fixable) {
      check.status = 'pass';
      check.detail = `${check.detail} — fixed (simulated in browser preview)`;
      check.fix_hint = '';
      report.generated_at_ms = Date.now();
      return {
        check_id: checkId,
        applied: true,
        message: `Fix applied for "${check.label}" (simulated in browser preview).`,
        report: clone(report),
      };
    }
    return {
      check_id: checkId,
      applied: false,
      message: `Manual step required: ${check.fix_hint || check.detail}`,
      report: clone(report),
    };
  }

  async getSoundboardPads(): Promise<SoundboardPadView[]> {
    return clone(this.state.pads);
  }

  async triggerSoundboard(padId: string): Promise<SoundboardPlayResult> {
    const pad = this.state.pads.find((p) => p.id === padId);
    if (!pad) throw new Error(`invalid input: pad not found: ${padId}`);
    this.state.playSeq += 1;
    const gain = clamp(pad.gain * 0.85, 0, 2);
    return {
      pad_id: pad.id,
      label: pad.label,
      effective_gain: Math.round(gain * 1000) / 1000,
      device: 'CABLE Input (VB-Audio Virtual Cable)',
      sequence: this.state.playSeq,
    };
  }

  async getDeckLayout(): Promise<DeckKeyState[]> {
    return this.deckLayout();
  }

  async licenseStatus(token: string | null): Promise<UiSnapshot> {
    const trimmed = (token ?? '').trim();
    if (!trimmed) {
      this.state.license = clone(COMMUNITY_LICENSE);
    } else {
      this.state.license = {
        ...clone(COMMUNITY_LICENSE),
        valid: false,
        status: 'invalid_token',
        message:
          'License rejected: offline Ed25519 verification runs in the desktop shell. Browser preview falls back to Community Core.',
      };
    }
    return this.snapshot();
  }
}

const tauriBridge: DesktopBridge = {
  getSnapshot: () => invoke<UiSnapshot>('get_snapshot'),
  listTeams: () => invoke<TeamIdentity[]>('list_teams'),
  loadPreview: (matchId) => invoke<UiSnapshot>('load_preview', { matchId }),
  takeStinger: () => invoke<UiSnapshot>('take_stinger'),
  panicStandby: () => invoke<UiSnapshot>('panic_standby'),
  addGoal: (side) => invoke<UiSnapshot>('add_goal', { side }),
  simulateOvertime: () => invoke<UiSnapshot>('simulate_overtime'),
  advanceClock: (deltaSeconds) => invoke<UiSnapshot>('advance_clock', { deltaSeconds }),
  tagReplay: (durationSecs) =>
    invoke<UiSnapshot>('tag_replay', { durationSecs: durationSecs ?? null }),
  createOrUpdateTeam: (team) => invoke<TeamIdentity[]>('create_or_update_team', { team }),
  lockRoster: (manifest) => invoke<UiSnapshot>('lock_roster', { manifest }),
  generateVdoRoom: (hostCount) => invoke<UiSnapshot>('generate_vdo_room', { hostCount }),
  runPreflight: () => invoke<PreflightReport>('run_preflight'),
  fixDependency: (checkId) => invoke<FixResult>('fix_dependency', { checkId }),
  getSoundboardPads: () => invoke<SoundboardPadView[]>('get_soundboard_pads'),
  triggerSoundboard: (padId) => invoke<SoundboardPlayResult>('trigger_soundboard', { padId }),
  getDeckLayout: () => invoke<DeckKeyState[]>('get_deck_layout'),
  licenseStatus: (token) => invoke<UiSnapshot>('license_status', { token }),
};

export const bridge: DesktopBridge = bridgeMode === 'TAURI' ? tauriBridge : new LocalEngine();

export { formatClock };
