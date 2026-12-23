# cast-adapters test fixtures

Deterministic JSON fixtures used by unit tests, integration tests, the chaos QA
harness, and `cast-fleet-sim`. All timestamps (`at_ms`) are milliseconds the
test advances manually so the FSMs are fully deterministic.

## Rocket League SOS (`rl_ot_match.jsonl`, `rl_statfeed_stream.jsonl`)

Newline-delimited JSON messages from the BakkesMod SOS observer feed.

| `type` | Fields | Effect |
|---|---|---|
| `match_start` | optional `team_names: { blue, orange }` | Starts the pre-kickoff countdown. Raw names are ignored when Roster Lock is active. |
| `kickoff` | — | Emits a `Kickoff` event. |
| `clock` | `seconds_remaining` (Regulation) or `overtime: true` + `overtime_elapsed_seconds` | Sets the regulation clock or switches to `OVERTIME_COUNTUP`. A tied 0:00 moves to overtime; a lead ends the match. |
| `goal` | `side: "blue"\|"orange"`, optional `player`, `ball_speed_kph`, `score: { blue, orange }` | Updates the score, emits a replay-tagged `Goal` event. An overtime goal emits `Clutch` + `MatchEnd` and moves to `POST_MATCH`. |
| `statfeed` | `event: Goal\|Save\|Assist\|Shot\|Demo`, `side`, `player`, optional `score` | Emits the matching event. A `Goal` also increments the score when no score payload is present. |
| `players` | `players: [{ name, side, boost?, score?, goals?, assists?, saves?, shots?, demos?, is_supersonic? }]` | Replaces the player list (boost meters 0-100). |
| `match_end` | optional `winner` | Moves the clock to `POST_MATCH` and emits `MatchEnd`. |

`rl_roster_lock.json` is the matching Roster Lock manifest (Obsidian vs Apex
Nova). `rl_ot_match.jsonl` is a full regulation tie -> overtime -> overtime
winner game with dirty lobby names and a series match point.

## CS2 Game State Integration (`cs2_gsi_match.json`)

`steps[].payload` are raw Valve CS2 GSI payloads (`map.team_ct`,
`map.team_t`, `map.round`, `map.phase`, `allplayers`). `roster_lock` is the
matching Roster Lock (Kinetic vs Frostbite). The flow is warmup -> live 11-11
-> 12-11 -> 12-12 (overtime) -> 13-12 -> gameover.

## League of Legends Live Client (`lol_liveclient.json`, `lol_game_end.json`)

Raw `allgamedata` payloads from `https://127.0.0.1:2999/liveclientdata/allgamedata`.
Team kills are summed from `allPlayers[].scores.kills` (`ORDER` = blue,
`CHAOS` = orange). `DragonKill` / `BaronKill` events become replay-tagged
`Clutch` events. `GameEnd` moves the match to `POST_MATCH`.

## Universal Manual (`manual_updates.json`)

`commands[]` are `ManualCommand` values (`start_clock`, `pause`, `resume`,
`reset_clock`, `add_score`, `set_score`, `set_clock`, `adjust_clock`,
`start_overtime`, `intermission`, `finish`, `emit_event`).

## Generic Webhook (`webhook_updates.json`)

`updates[].payload` is one canonical JSON update. Allowed keys:
`match_id` (must match), `blue_score`, `orange_score`, `clock_seconds`,
`overtime_seconds`, `phase`, `players[]`, and
`event: { kind, side?, player?, description?, replay_tag? }`.
