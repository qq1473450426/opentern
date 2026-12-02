# Notes: the AI Command Deck (game-ified local SAC trader)

The bottom console that turns the local SAC agent into a character with life (HP),
energy (MP), skills, a decision trace and a training centre. It reuses the app's
charts, Pine/built-in studies and an independent paper account; nothing here places a
real order.

## What it is

- **Bottom panel, tab "AI Command Deck".** The normal bottom panel (resizable, and
  maximizable with its own button) gains the tab. It is not a separate window.
- **One chart per console.** The active chart is the one read and traded; the state
  builder gets that chart's recent bars and the equipped skills' plots.
- **HP** is the account equity minus frozen HP (the paper ledger's equity, with the
  frozen budget excluded). **MP** is the number of opening slots left. They are
  separate ledgers: a loss lowers HP through equity and never MP; an opening lowers MP
  only when it fills.
- **Frozen HP** is a budget lock, not a transfer. The default is 10 HP = 1 MP; freezing
  does not move money. Every exchange checks the freeze cap, the money actually
  available, the minimum reserve, and that MP would not pass its maximum.
- **Skills** are the built-in indicators plus the scripts under the scripts folder
  (skills/ or next to the scripts), with an optional manifest.json or SKILL.md
  frontmatter (id, name, version, category, language, outputs, warmup_bars, close_only,
  permissions, script). Up to eight are equipped; only their plots go into the state
  (with none equipped, every visible indicator does, so a fresh console can trade).
- **Agent skills** is a free-text brief persisted with the console. It is shown to the
  user and logged; it is not sent to an LLM (there is no LLM in this version).
- **Trade gate** (ai_console/guard.rs): opening needs HP > 0, MP > 0, and the
  opentern_ai::risk checks (leverage, margin, max drawdown, stop inside the
  liquidation distance). A protective exit runs before the gate; an open position may
  still be closed or stopped when both HP and MP are empty (close-only). A NaN action
  refuses opening.
- **Paper ledger** (opentern_ai::paper): independent $1000 default, market fill at the
  closed bar's close, fees, slippage, funding, leverage, margin, stop/take-profit and
  liquidation. The app's own Paper Trading panel is untouched.
- **Decision log**: INPUT, SKILL, SAC, RISK, EXEC and TRAIN records with bar time,
  action, confidence proxy (not a probability), gate result, execution, latency, reward
  and equity. The latest 500 are in memory and exported as JSON Lines to
  <workspace>/ai/decisions.jsonl; they are loaded back at launch.
- **Training**: the opentern_ai replay buffer and learner. Every transition adds one
  EXP; level = 1 + EXP/100. Every tenth transition is held out of training. Auto-learn
  sends a batch to a background candidate thread (ai_console/trainer.rs) when one is
  ready; the thread returns the candidate's losses and weights. The candidate replaces
  the live model only when its held-out TD loss is at least 2% lower; a losing
  candidate is reset to the live weights after 20 rejections. The Training tab can
  request a round, save the model (<workspace>/ai/model.bin), and clear the replay;
  it shows live/candidate loss and the trainer's updates. Model version bumps on a
  validated swap. Rewards are log equity change minus drawdown/cost/trade/liquidation
  penalties. Validation is a TD loss, not a backtest profit.

## Persistence

Settings, resources (frozen HP/MP), equipped skill ids, the Agent Skills text, EXP,
level, model version, the chart label, the last action/bar, and the whole paper ledger
(balance, realized, peak, fees/funding, open position, trades, wins/losses and
streaks) are saved in the workspace setting ai_console. The model and log are files
under <workspace>/ai/. A restart resumes the account where it was, including an open
position and the decision-thread state; the trainer's in-flight batch is not resumed.

## Limits (read before changing)

- One console/one chart. Multi-agent or per-chart simultaneous traders are not built.
- Market fills at the bar close only; there are no limit orders in this iteration, so
  "an unfilled order does not spend MP" is vacuous here.
- Training is a background candidate thread, but validation is the held-out TD loss,
  not a historical trading simulation; a candidate that lowers TD loss but trades
  worse can still be accepted. The console does not yet run a walk-forward backtest
  before swapping.
- No LLM explainer and no external model; the confidence shown is a UI proxy from the
  action, not a calibrated probability. No promise that the agent makes money.
- Skills provide data; they never send orders. The gate and the paper account are the
  only paths that can change the ledger.
- A skill whose script version changes is not protocol-validated yet; the manifest
  fields are parsed, but version negotiation is future work.
- Restart restores the ledger, open position, trades, resources, model and log, but
  not an in-flight trainer batch or the chart's live tick between saves.
- Everything is local; no telemetry or cloud calls.

## Tests

- ai_console/resource.rs: HP/equity/frozen, MP cost on fill only, exchange math and
  refusals (over cap, over equity, reserve, MP full), empty HP/MP.
- guard.rs: HP/MP block, close-only when empty, drawdown, NaN.
- skills.rs: manifest/SKILL.md parsing, script fallback, eight-skill cap,
  equipped-only snapshot filter.
- decision.rs: counters, export, ring cap.
- mod.rs console tests: the bottom tab draws, one decision per new bar, MP 0 cannot
  open, and every console state (resources, open position, trades, last action/bar,
  brief, model version) survives a save/load through a real Store. Run:
  cargo test -p opentern --bin opentern ai_console
  cargo test -p opentern-ai
- trainer.rs tests the background thread's report and loadable candidate weights.
- The ten checks from the design map to these tests plus the acceptance notes above;
  the restart check is a Store save/load test of the console state, not a full app
  process restart.
