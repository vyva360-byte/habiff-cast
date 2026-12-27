import { create } from 'zustand';
import { bridge, bridgeMode, errorMessage } from './lib/bridge';
import type {
  PreflightReport,
  RosterLockManifest,
  Side,
  TeamIdentity,
  UiSnapshot,
} from './lib/types';

export type ViewKey = 'director' | 'roster' | 'vdo' | 'doctor';

interface AppStore {
  snapshot: UiSnapshot | null;
  teams: TeamIdentity[];
  preflight: PreflightReport | null;
  view: ViewKey;
  mode: 'TAURI' | 'BROWSER';
  error: string | null;
  notice: string | null;
  init: () => Promise<void>;
  setView: (view: ViewKey) => void;
  setError: (message: string | null) => void;
  setNotice: (message: string | null) => void;
  loadPreview: (matchId: string) => Promise<void>;
  take: () => Promise<void>;
  panic: () => Promise<void>;
  goal: (side: Side) => Promise<void>;
  overtime: () => Promise<void>;
  advance: (seconds: number) => Promise<void>;
  replay: () => Promise<void>;
  saveTeam: (team: TeamIdentity) => Promise<boolean>;
  lockRoster: (manifest: RosterLockManifest) => Promise<boolean>;
  generateVdo: (hosts: number) => Promise<void>;
  runDoctor: () => Promise<void>;
  fixCheck: (checkId: string) => Promise<void>;
  hitPad: (padId: string) => Promise<void>;
  verifyLicense: (token: string | null) => Promise<void>;
}

let noticeTimer: ReturnType<typeof setTimeout> | undefined;

export const useAppStore = create<AppStore>((set, get) => {
  const flash = (message: string) => {
    set({ notice: message });
    if (noticeTimer) clearTimeout(noticeTimer);
    noticeTimer = setTimeout(() => set({ notice: null }), 3600);
  };

  const guard = async (action: () => Promise<void>) => {
    try {
      await action();
    } catch (error) {
      set({ error: errorMessage(error) });
      // A rejected command can still update server state (for example an OBS
      // rejection during TAKE / PANIC records obs.last_error and a failure
      // event). Refresh the snapshot so the header badge and activity log show it.
      try {
        set({ snapshot: await bridge.getSnapshot() });
      } catch {
        // Keep the previous snapshot when the refresh also fails.
      }
    }
  };

  return {
    snapshot: null,
    teams: [],
    preflight: null,
    view: 'director',
    mode: bridgeMode,
    error: null,
    notice: null,

    init: () =>
      guard(async () => {
        const [snapshot, teams] = await Promise.all([bridge.getSnapshot(), bridge.listTeams()]);
        set({ snapshot, teams, error: null });
      }),

    setView: (view) => set({ view }),
    setError: (error) => set({ error }),
    setNotice: (notice) => set({ notice }),

    loadPreview: (matchId) =>
      guard(async () => {
        const snapshot = await bridge.loadPreview(matchId);
        set({ snapshot, error: null });
      }),

    take: () =>
      guard(async () => {
        const snapshot = await bridge.takeStinger();
        set({ snapshot, error: null });
        const program = snapshot.matches.find((m) => m.match_id === snapshot.program_match_id);
        flash(
          program
            ? `TAKE → Program cut to ${program.blue.name} vs ${program.orange.name}`
            : 'TAKE → Program cut with stinger',
        );
      }),

    panic: () =>
      guard(async () => {
        const snapshot = await bridge.panicStandby();
        set({ snapshot, error: null });
        flash(
          snapshot.panic_active
            ? 'PANIC STANDBY ENGAGED — Program preserved, desktop exposure blocked'
            : 'Panic cleared — returned to program',
        );
      }),

    goal: (side) =>
      guard(async () => {
        const snapshot = await bridge.addGoal(side);
        set({ snapshot, error: null });
      }),

    overtime: () =>
      guard(async () => {
        const snapshot = await bridge.simulateOvertime();
        set({ snapshot, error: null });
        const program = snapshot.matches.find((m) => m.match_id === snapshot.program_match_id);
        flash(
          program?.clock.phase === 'OVERTIME_COUNTUP'
            ? 'CLOCK FSM → OVERTIME_COUNTUP (+0:00)'
            : 'CLOCK FSM → REGULATION restored',
        );
      }),

    advance: (seconds) =>
      guard(async () => {
        const snapshot = await bridge.advanceClock(seconds);
        set({ snapshot, error: null });
        const program = snapshot.matches.find((m) => m.match_id === snapshot.program_match_id);
        flash(
          program
            ? `CLOCK +${seconds}s → ${program.clock.phase} (${program.clock.phase === 'OVERTIME_COUNTUP' ? '+' : ''}${Math.ceil(
                (program.clock.phase === 'OVERTIME_COUNTUP' ? program.clock.overtime_elapsed_ms : program.clock.remaining_ms) / 1000,
              )}s)`
            : `CLOCK +${seconds}s`,
        );
      }),

    replay: () =>
      guard(async () => {
        const snapshot = await bridge.tagReplay(15);
        set({ snapshot, error: null });
        flash('Replay queued — 15s clip, 0.6x slow-mo, R2 + Sundial metadata');
      }),

    saveTeam: async (team) => {
      try {
        const teams = await bridge.createOrUpdateTeam(team);
        set({ teams, error: null });
        flash(`Team saved: ${team.name.trim().toUpperCase()} (${team.tag.trim().toUpperCase()})`);
        return true;
      } catch (error) {
        set({ error: errorMessage(error) });
        return false;
      }
    },

    lockRoster: async (manifest) => {
      try {
        const snapshot = await bridge.lockRoster(manifest);
        set({ snapshot, error: null });
        flash(
          `ROSTER LOCKED → ${manifest.blue.name} vs ${manifest.orange.name} · BO${manifest.best_of}`,
        );
        return true;
      } catch (error) {
        set({ error: errorMessage(error) });
        return false;
      }
    },

    generateVdo: (hosts) =>
      guard(async () => {
        const snapshot = await bridge.generateVdoRoom(hosts);
        set({ snapshot, error: null });
        flash('VDO.Ninja room generated — director link locked');
      }),

    runDoctor: () =>
      guard(async () => {
        const report = await bridge.runPreflight();
        set({ preflight: report, error: null });
      }),

    fixCheck: (checkId) =>
      guard(async () => {
        const result = await bridge.fixDependency(checkId);
        set({ preflight: result.report, error: null });
        flash(result.message);
      }),

    hitPad: (padId) =>
      guard(async () => {
        const result = await bridge.triggerSoundboard(padId);
        flash(
          `SFX: ${result.label} · gain ${result.effective_gain.toFixed(2)} · seq ${result.sequence}`,
        );
      }),

    verifyLicense: (token) =>
      guard(async () => {
        const snapshot = await bridge.licenseStatus(token);
        set({ snapshot, error: null });
        flash(
          snapshot.license.tier === 'community'
            ? snapshot.license.message
            : `License verified: ${snapshot.license.label} (${snapshot.license.status})`,
        );
        if (get().preflight) {
          // keep preflight untouched; license lives on the snapshot
        }
      }),
  };
});
