// Shared types mirroring the Rust serde JSON (cast-schema / cast-server /
// cast-bootstrap / habiff-cast-desktop commands).

export type Side = 'blue' | 'orange';

export type ClockPhase =
  | 'PRE_MATCH'
  | 'COUNTDOWN'
  | 'REGULATION'
  | 'OVERTIME_COUNTUP'
  | 'PAUSED'
  | 'INTERMISSION'
  | 'POST_MATCH';

export type HeatLevel = 'low' | 'med' | 'high';

export type GameKind = 'rocket_league' | 'cs2' | 'lol' | 'manual' | { other: string };

export interface TeamIdentity {
  id: string;
  name: string;
  tag: string;
  primary_color: string;
  secondary_color: string;
  logo_url?: string | null;
}

export interface ClockState {
  phase: ClockPhase;
  regulation_length_ms: number;
  remaining_ms: number;
  overtime_elapsed_ms: number;
  countdown_ms: number;
  paused_from: ClockPhase | null;
  last_tick_ms: number;
  manual_override: boolean;
}

export interface RedZoneHeatScore {
  score: number;
  level: HeatLevel;
  reasons: string[];
}

export interface PlayerTelemetry {
  name: string;
  side: Side;
  score: number;
  goals: number;
  assists: number;
  saves: number;
  shots: number;
  demos: number;
  boost: number | null;
  is_supersonic: boolean;
}

export interface MatchState {
  match_id: string;
  game: GameKind;
  source: string;
  blue: TeamIdentity;
  orange: TeamIdentity;
  blue_score: number;
  orange_score: number;
  best_of: number;
  series_blue_wins: number;
  series_orange_wins: number;
  clock: ClockState;
  heat: RedZoneHeatScore;
  players: PlayerTelemetry[];
  roster_locked: boolean;
  adapter_health: string;
  last_telemetry_ms: number | null;
  updated_at_ms: number;
}

export interface RosterLockManifest {
  league_id: string;
  season_id: string;
  match_id: string;
  blue: TeamIdentity;
  orange: TeamIdentity;
  best_of: number;
  series_blue_wins: number;
  series_orange_wins: number;
  locked_at_ms: number;
}

export interface BroadcastEvent {
  id: string;
  match_id: string;
  ts_ms: number;
  kind: string;
  side: Side | null;
  player: string | null;
  description: string;
  replay_tag: boolean;
  payload: unknown;
}

export interface LowerThird {
  title: string;
  subtitle: string;
  accent_color: string;
  visible: boolean;
}

export interface BroadcastSnapshot {
  updated_at_ms: number;
  program_match_id: string | null;
  preview_match_id: string | null;
  panic_active: boolean;
  watermark: boolean;
  lower_third: LowerThird | null;
  last_event: BroadcastEvent | null;
  matches: MatchState[];
}

export interface ReplayItem {
  id: string;
  match_id: string;
  event_id: string | null;
  label: string;
  duration_ms: number;
  slow_mo: boolean;
  file_path: string;
  created_at_ms: number;
  r2_key: string | null;
}

export interface VdoLink {
  role: string;
  label: string;
  url: string;
}

export interface VdoRoomView {
  room_id: string;
  pin: string;
  created_at_ms: number;
  links: VdoLink[];
}

export interface LicenseView {
  tier: string;
  label: string;
  valid: boolean;
  status: string;
  seat_limit: number;
  max_matches: number;
  max_hosts: number;
  r2_quota_gb: number;
  watermark: boolean;
  features: string[];
  period_end: number | null;
  expires_at: number | null;
  offline_grace_days: number;
  message: string;
}

export interface SoundboardPadView {
  id: string;
  label: string;
  file_path: string;
  gain: number;
  hotkey: string | null;
}

export interface SoundboardPlayResult {
  pad_id: string;
  label: string;
  effective_gain: number;
  device: string | null;
  sequence: number;
}

export interface DeckKeyState {
  index: number;
  label: string;
  sublabel: string;
  color: string;
  hex: string;
  flashing: boolean;
  action: unknown;
}

export interface ObsStatus {
  enabled: boolean;
  connected: boolean;
  last_action: string | null;
  last_error: string | null;
}

export interface UiSnapshot {
  now_ms: number;
  program_match_id: string;
  preview_match_id: string;
  panic_active: boolean;
  watermark: boolean;
  matches: MatchState[];
  replays: ReplayItem[];
  events: BroadcastEvent[];
  license: LicenseView;
  vdo_room: VdoRoomView | null;
  soundboard: SoundboardPadView[];
  hardware_keys: DeckKeyState[];
  overlay_routes: string[];
  obs: ObsStatus;
}

export type CheckStatus = 'pass' | 'warn' | 'fail' | 'skipped';

export interface DoctorCheck {
  id: string;
  label: string;
  status: CheckStatus;
  detail: string;
  fix_hint: string;
  auto_fixable: boolean;
}

export interface PreflightReport {
  checks: DoctorCheck[];
  generated_at_ms: number;
}

export interface FixResult {
  check_id: string;
  applied: boolean;
  message: string;
  report: PreflightReport;
}
