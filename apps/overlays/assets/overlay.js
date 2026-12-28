// HABIFF CAST — OBS Browser Source overlay renderer (vanilla ES module, zero deps).
// Connects to the local Rust overlay host WebSocket and renders 1920x1080
// transparent broadcast graphics. Falls back to built-in demo data so pages
// always render (open with ?demo=1 to force demo data).

const DEFAULT_WS_URL = 'ws://127.0.0.1:4880/ws/overlay';
const params = new URLSearchParams(window.location.search);
const OVERLAY = document.body.dataset.overlay || 'scorebug';
const FORCE_DEMO = params.get('demo') === '1';
const WS_URL = params.get('ws')
  || (window.location.protocol.startsWith('http')
    ? `${window.location.protocol === 'https:' ? 'wss' : 'ws'}://${window.location.host}/ws/overlay`
    : DEFAULT_WS_URL);

const $ = (id) => document.getElementById(id);

function esc(value) {
  return String(value ?? '')
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;');
}

/* ---------------- Demo data (mirrors cast-server default_demo) ---------------- */

const DEMO_TEAMS = {
  OBS: ['OBSIDIAN', 'OBS', '#38BDF8'],
  APX: ['APEX NOVA', 'APX', '#FF8A3D'],
  VNG: ['VANGUARD', 'VNG', '#38BDF8'],
  SLX: ['SOLAR IX', 'SLX', '#FF8A3D'],
  KIN: ['KINETIC', 'KIN', '#38BDF8'],
  FRB: ['FROSTBITE', 'FRB', '#FF8A3D'],
  D20: ['D20 SQUAD', 'D20', '#38BDF8'],
  CHM: ['CHIMERA', 'CHM', '#FF8A3D'],
};

function demoTeam(id, key, side) {
  const [name, tag, color] = DEMO_TEAMS[key];
  return {
    id,
    name,
    tag,
    primary_color: side === 'blue' ? color : '#FF8A3D',
    secondary_color: side === 'blue' ? '#0C0F1A' : '#1A0F0A',
    logo_url: null,
  };
}

function demoClock(remainingMs, regulationMs) {
  return {
    phase: 'REGULATION',
    regulation_length_ms: regulationMs,
    remaining_ms: remainingMs,
    overtime_elapsed_ms: 0,
    countdown_ms: 0,
    paused_from: null,
    last_tick_ms: 0,
    manual_override: false,
  };
}

function demoMatch(id, game, source, blueKey, orangeKey, bScore, oScore, bestOf, sBlue, sOrange, remainingMs, regMs, players) {
  return {
    match_id: id,
    game,
    source,
    blue: demoTeam(`${id}-blue`, blueKey, 'blue'),
    orange: demoTeam(`${id}-orange`, orangeKey, 'orange'),
    blue_score: bScore,
    orange_score: oScore,
    best_of: bestOf,
    series_blue_wins: sBlue,
    series_orange_wins: sOrange,
    clock: demoClock(remainingMs, regMs),
    heat: { score: 0, level: 'low', reasons: [] },
    players: (players || []).map(([name, side, boost]) => ({
      name, side, score: 0, goals: 0, assists: 0, saves: 0, shots: 0, demos: 0,
      boost, is_supersonic: boost >= 90,
    })),
    roster_locked: true,
    adapter_health: 'healthy',
    last_telemetry_ms: null,
    updated_at_ms: 0,
  };
}

function demoSnapshot() {
  const demoLt = {
    title: 'HABIFF LEAGUE · PLAYOFFS',
    subtitle: 'Quarterfinal · Game 2 — Obsidian vs Apex Nova',
    accent_color: '#FF8A3D',
    visible: true,
  };
  return {
    updated_at_ms: Date.now(),
    program_match_id: 'm1',
    preview_match_id: 'm2',
    panic_active: false,
    watermark: true,
    lower_third: OVERLAY === 'lower-third' ? demoLt : null,
    last_event: null,
    matches: [
      demoMatch('m1', 'rocket_league', 'srt://observer-01', 'OBS', 'APX', 3, 1, 5, 2, 0, 138000, 300000,
        [['Vex', 'blue', 78], ['Kite', 'blue', 42], ['Orbit', 'blue', 96], ['Nyx', 'orange', 61], ['Rook', 'orange', 33], ['Flare', 'orange', 88]]),
      demoMatch('m2', 'rocket_league', 'srt://observer-02', 'VNG', 'SLX', 2, 2, 5, 1, 1, 24000, 300000,
        [['Atlas', 'blue', 64], ['Echo', 'blue', 91], ['Juno', 'blue', 55], ['Sable', 'orange', 72], ['Volt', 'orange', 47], ['Wren', 'orange', 99]]),
      demoMatch('m3', 'cs2', 'srt://observer-03', 'KIN', 'FRB', 11, 11, 3, 1, 1, 42000, 115000, []),
      demoMatch('m4', 'manual', 'srt://observer-04', 'D20', 'CHM', 1, 0, 5, 0, 0, 230000, 300000,
        [['Nova', 'blue', 36], ['Grit', 'blue', 71], ['Zed', 'orange', 58]]),
    ],
  };
}

/* ---------------- Formatting helpers ---------------- */

function fmtClock(clock) {
  if (!clock) return '0:00';
  const fmt = (totalSeconds, prefix = '') => {
    const s = Math.max(0, Math.round(totalSeconds));
    return `${prefix}${Math.floor(s / 60)}:${String(s % 60).padStart(2, '0')}`;
  };
  switch (clock.phase) {
    case 'COUNTDOWN':
      return fmt(Math.ceil((clock.countdown_ms || 0) / 1000));
    case 'OVERTIME_COUNTUP':
      return fmt(Math.floor((clock.overtime_elapsed_ms || 0) / 1000), '+');
    case 'PAUSED':
      if (clock.paused_from === 'OVERTIME_COUNTUP') {
        return fmt(Math.floor((clock.overtime_elapsed_ms || 0) / 1000), '+');
      }
      return fmt(Math.ceil((clock.remaining_ms || 0) / 1000));
    default:
      return fmt(Math.ceil((clock.remaining_ms || 0) / 1000));
  }
}

function phaseLabel(clock) {
  if (!clock) return 'REGULATION';
  if (clock.phase === 'OVERTIME_COUNTUP') return 'OVERTIME';
  return String(clock.phase || '').replaceAll('_', ' ');
}

function gameLabel(game) {
  if (!game) return 'MATCH';
  if (typeof game === 'string') {
    if (game === 'rocket_league') return 'ROCKET LEAGUE';
    if (game === 'manual') return 'MANUAL DECK';
    if (game === 'lol') return 'LEAGUE OF LEGENDS';
    return game.toUpperCase();
  }
  return String(game.other || 'GAME').toUpperCase();
}

function heatLevel(match) {
  const level = match?.heat?.level || 'low';
  return ['high', 'med', 'low'].includes(level) ? level : 'low';
}

function seriesText(match) {
  return `BO${match.best_of} · SERIES ${match.series_blue_wins}-${match.series_orange_wins}`;
}

function setWatermark(snapshot) {
  const wm = $('watermark');
  if (!wm) return;
  wm.classList.toggle('hidden', !snapshot.watermark);
}

function safeNumber(value, fallback = 0) {
  const number = Number(value);
  return Number.isFinite(number) ? number : fallback;
}

function normalizeTeam(team, fallbackName) {
  const source = team && typeof team === 'object' ? team : {};
  const logo = typeof source.logo_url === 'string' && /^(https?:\/\/|data:image\/)/i.test(source.logo_url)
    ? source.logo_url
    : null;
  return {
    ...source,
    name: typeof source.name === 'string' && source.name ? source.name : fallbackName,
    tag: typeof source.tag === 'string' ? source.tag : '',
    primary_color: typeof source.primary_color === 'string' ? source.primary_color : '#FF8A3D',
    secondary_color: typeof source.secondary_color === 'string' ? source.secondary_color : '#0C0F1A',
    logo_url: logo,
  };
}

function normalizeMatch(match) {
  if (!match || typeof match !== 'object' || typeof match.match_id !== 'string') return null;
  const clock = match.clock && typeof match.clock === 'object' ? match.clock : {};
  const heat = match.heat && typeof match.heat === 'object' ? match.heat : {};
  return {
    ...match,
    match_id: match.match_id,
    game: match.game ?? 'manual',
    source: typeof match.source === 'string' ? match.source : '',
    blue: normalizeTeam(match.blue, 'BLUE TEAM'),
    orange: normalizeTeam(match.orange, 'ORANGE TEAM'),
    blue_score: safeNumber(match.blue_score),
    orange_score: safeNumber(match.orange_score),
    best_of: safeNumber(match.best_of, 1),
    series_blue_wins: safeNumber(match.series_blue_wins),
    series_orange_wins: safeNumber(match.series_orange_wins),
    clock: {
      ...clock,
      phase: typeof clock.phase === 'string' ? clock.phase : 'REGULATION',
      regulation_length_ms: safeNumber(clock.regulation_length_ms, 300000),
      remaining_ms: safeNumber(clock.remaining_ms),
      overtime_elapsed_ms: safeNumber(clock.overtime_elapsed_ms),
      countdown_ms: safeNumber(clock.countdown_ms),
      last_tick_ms: safeNumber(clock.last_tick_ms),
      manual_override: Boolean(clock.manual_override),
    },
    heat: {
      ...heat,
      score: safeNumber(heat.score),
      level: ['high', 'med', 'low'].includes(heat.level) ? heat.level : 'low',
    },
    players: Array.isArray(match.players)
      ? match.players.filter((player) => player && typeof player === 'object')
      : [],
    roster_locked: Boolean(match.roster_locked),
  };
}

function normalizeSnapshot(raw) {
  if (!raw || typeof raw !== 'object') return demoSnapshot();
  const lower = raw.lower_third && typeof raw.lower_third === 'object' ? raw.lower_third : null;
  return {
    updated_at_ms: safeNumber(raw.updated_at_ms, Date.now()),
    program_match_id: typeof raw.program_match_id === 'string' ? raw.program_match_id : null,
    preview_match_id: typeof raw.preview_match_id === 'string' ? raw.preview_match_id : null,
    panic_active: Boolean(raw.panic_active),
    watermark: raw.watermark !== false,
    lower_third: lower
      ? {
          title: typeof lower.title === 'string' ? lower.title : '',
          subtitle: typeof lower.subtitle === 'string' ? lower.subtitle : '',
          accent_color: typeof lower.accent_color === 'string' ? lower.accent_color : '#FF8A3D',
          visible: Boolean(lower.visible),
        }
      : null,
    last_event: raw.last_event && typeof raw.last_event === 'object' ? raw.last_event : null,
    matches: Array.isArray(raw.matches) ? raw.matches.map(normalizeMatch).filter(Boolean) : [],
  };
}

/* ---------------- Scorebug ---------------- */

let lastGoalEventId = null;
let goalTimer = null;

function renderBoostRow(match) {
  const row = $('boostRow');
  if (!row) return;
  const withBoost = (match.players || []).filter((p) => typeof p.boost === 'number');
  if (!withBoost.length) {
    row.classList.remove('has-boost');
    row.innerHTML = '';
    return;
  }
  const sideHtml = (side) => {
    const list = withBoost.filter((p) => p.side === side).slice(0, 3);
    return `<div class="boost-side ${side}">${list.map((p) => {
      const boost = Math.max(0, Math.min(100, p.boost));
      const sup = p.is_supersonic ? ' supersonic' : '';
      return `<div class="boost-pill${sup}">
        <div class="boost-name">${esc(p.name)}</div>
        <div class="boost-track"><div class="boost-fill" style="width:${boost}%"></div></div>
        <div class="boost-value">${boost}%${p.is_supersonic ? ' · SUP' : ''}</div>
      </div>`;
    }).join('')}</div>`;
  };
  row.innerHTML = sideHtml('blue') + sideHtml('orange');
  row.classList.add('has-boost');
}

function showGoalBanner(match, event) {
  const banner = $('goalBanner');
  if (!banner) return;
  const side = event.side === 'orange' ? 'orange' : 'blue';
  const team = side === 'orange' ? match.orange : match.blue;
  $('goalPlayer').textContent = event.player ? `${event.player} · ${team.tag}` : team.name;
  $('goalTeam').textContent = 'GOAL';
  banner.classList.remove('show');
  // Force reflow so the animation restarts for back-to-back goals.
  void banner.offsetWidth;
  banner.classList.add('show');
  if (goalTimer) clearTimeout(goalTimer);
  goalTimer = setTimeout(() => banner.classList.remove('show'), 2700);
}

function renderScorebug(snapshot) {
  const app = $('app');
  if (!app) return;
  app.classList.toggle('panic', snapshot.panic_active);

  const match = snapshot.matches.find((m) => m.match_id === snapshot.program_match_id) || snapshot.matches[0];
  app.classList.toggle('empty', !match);
  if (!match) {
    // Never leave the previous match frozen on Program when the snapshot has
    // no usable matches.
    const row = $('boostRow');
    if (row) {
      row.classList.remove('has-boost');
      row.innerHTML = '';
    }
    setWatermark(snapshot);
    return;
  }

  const setTeam = (side, prefix) => {
    const team = match[side];
    const score = side === 'blue' ? match.blue_score : match.orange_score;
    $(`${prefix}Name`).textContent = team.name;
    $(`${prefix}Tag`).textContent = team.tag;
    $(`${prefix}Score`).textContent = String(score);
    const el = $(`${prefix}Team`);
    el.style.setProperty('--team-color', team.primary_color);
    const logo = $(`${prefix}Logo`);
    if (logo && team.logo_url) {
      logo.src = team.logo_url;
      logo.classList.add('has-logo');
      logo.onerror = () => logo.classList.remove('has-logo');
    } else if (logo) {
      logo.classList.remove('has-logo');
      logo.removeAttribute('src');
    }
  };
  setTeam('blue', 'blue');
  setTeam('orange', 'orange');

  const clock = match.clock;
  const clockBox = $('clockBox');
  $('clockText').textContent = fmtClock(clock);
  $('phaseChip').textContent = phaseLabel(clock);
  clockBox.classList.toggle('ot', clock.phase === 'OVERTIME_COUNTUP');

  $('seriesText').textContent = seriesText(match);
  $('sourceText').textContent = String(match.source || '').toUpperCase();
  const lock = $('lockBadge');
  lock.textContent = match.roster_locked ? 'ROSTER LOCKED' : 'ROSTER UNLOCKED';
  lock.classList.toggle('unlocked', !match.roster_locked);

  renderBoostRow(match);

  const ev = snapshot.last_event;
  if (ev && ev.kind === 'goal' && ev.id && ev.id !== lastGoalEventId) {
    lastGoalEventId = ev.id;
    showGoalBanner(match, ev);
  }
}

/* ---------------- RedZone ticker ---------------- */

let lastTickerSignature = '';

function renderTicker(snapshot) {
  const app = $('app');
  if (!app) return;
  app.classList.toggle('panic', snapshot.panic_active);

  const sorted = [...snapshot.matches].sort((a, b) => (b.heat?.score || 0) - (a.heat?.score || 0));
  const signature = JSON.stringify(sorted.map((m) => [
    m.match_id, m.blue_score, m.orange_score, fmtClock(m.clock), heatLevel(m),
  ]));
  if (signature === lastTickerSignature) return;
  lastTickerSignature = signature;

  const track = $('tickerTrack');
  if (!track) return;
  if (!sorted.length) {
    track.innerHTML = '';
    return;
  }
  const items = sorted.map((m) => {
    const level = heatLevel(m);
    const clock = fmtClock(m.clock);
    return `<span class="ticker-item">
      <span class="t-game">${esc(gameLabel(m.game))}</span>
      <span class="t-name">${esc(m.blue.name)}</span>
      <span class="t-score">${esc(m.blue_score)} - ${esc(m.orange_score)}</span>
      <span class="t-name">${esc(m.orange.name)}</span>
      <span class="t-clock">${esc(clock)}</span>
      <span class="heat-pill heat-${level}">${level === 'med' ? 'MED' : level.toUpperCase()}</span>
    </span>`;
  }).join('<span class="t-sep">◆</span>');
  track.innerHTML = items + '<span class="t-sep">◆</span>' + items;
}

/* ---------------- Intermission desk ---------------- */

function renderIntermission(snapshot) {
  setWatermark(snapshot);
  const board = $('seriesBoard');
  if (!board) return;
  const rows = snapshot.matches.map((m) => {
    const clock = fmtClock(m.clock);
    const phase = phaseLabel(m.clock);
    return `<div class="series-row">
      <div class="series-team" style="color:${esc(m.blue.primary_color || '#38BDF8')}">${esc(m.blue.name)}</div>
      <div class="series-score">${esc(m.blue_score)} - ${esc(m.orange_score)}</div>
      <div class="series-team orange" style="color:${esc(m.orange.primary_color || '#FF8A3D')}">${esc(m.orange.name)}</div>
      <div class="series-meta"><span>${esc(seriesText(m))}</span><span>${esc(clock)} · ${esc(phase)}</span></div>
    </div>`;
  }).join('');
  board.innerHTML = rows || '<div class="schedule-row">No live matches in the room</div>';

  const schedule = $('schedule');
  if (schedule) {
    const rows = [
      ['NEXT', 'MATCH 3 · OBSIDIAN vs VANGUARD · BO5'],
      ['THEN', 'MATCH 4 · SOLAR IX vs APEX NOVA · BO5'],
      ['GRAND FINAL', 'SAT 20:00 CT · BO7 · CAST.HABIFF.SI'],
    ];
    schedule.innerHTML = rows.map(([when, what]) => `<div class="schedule-row"><span class="s-when">${esc(when)}</span><span>${esc(what)}</span></div>`).join('');
  }
}

/* ---------------- Lower third ---------------- */

function renderLowerThird(snapshot) {
  setWatermark(snapshot);
  const chyron = $('chyron');
  if (!chyron) return;
  const lt = snapshot.lower_third;
  if (!lt || !lt.visible || snapshot.panic_active) {
    chyron.classList.remove('visible');
    return;
  }
  $('chyronTitle').textContent = lt.title || '';
  $('chyronSubtitle').textContent = lt.subtitle || '';
  chyron.style.setProperty('--accent', lt.accent_color || '#FF8A3D');
  chyron.classList.add('visible');
}

/* ---------------- Snapshot dispatch + WebSocket ---------------- */

let currentSnapshot = demoSnapshot();

function applySnapshot(raw) {
  const snapshot = normalizeSnapshot(raw);
  currentSnapshot = snapshot;
  if (OVERLAY === 'scorebug') {
    setWatermark(snapshot);
    renderScorebug(snapshot);
  } else if (OVERLAY === 'ticker') {
    setWatermark(snapshot);
    renderTicker(snapshot);
  } else if (OVERLAY === 'intermission') {
    renderIntermission(snapshot);
  } else if (OVERLAY === 'lower-third') {
    renderLowerThird(snapshot);
  }
  return snapshot;
}

let reconnectAttempt = 0;
let gotLiveData = false;
let fallbackShown = false;

function showFallback() {
  if (fallbackShown || gotLiveData) return;
  fallbackShown = true;
  applySnapshot(demoSnapshot());
}

function connect() {
  if (FORCE_DEMO) return;
  let socket;
  try {
    socket = new WebSocket(WS_URL);
  } catch {
    showFallback();
    return;
  }
  const fallbackTimer = setTimeout(showFallback, 1200);

  socket.addEventListener('open', () => {
    reconnectAttempt = 0;
  });
  socket.addEventListener('message', (event) => {
    let message;
    try {
      message = JSON.parse(event.data);
    } catch {
      return;
    }
    if (message.type === 'pong' || message.type === 'ack') return;
    gotLiveData = true;
    clearTimeout(fallbackTimer);
    applySnapshot(message);
  });
  socket.addEventListener('close', () => {
    clearTimeout(fallbackTimer);
    if (!gotLiveData) showFallback();
    const delay = Math.min(8000, 1000 * 2 ** Math.min(reconnectAttempt, 3));
    reconnectAttempt += 1;
    setTimeout(connect, delay);
  });
  socket.addEventListener('error', () => {
    try { socket.close(); } catch { /* ignore */ }
  });
}

// Initial paint so OBS never captures an empty scene while the socket connects.
if (FORCE_DEMO) {
  applySnapshot(demoSnapshot());
} else {
  connect();
}

window.__habiffCast = {
  applySnapshot,
  getSnapshot: () => currentSnapshot,
};
