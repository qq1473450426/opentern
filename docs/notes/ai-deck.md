# Notes: the AI Command Deck (game-ified local SAC trader)

The bottom console that turns the local SAC agent into a character with life (HP),
energy (MP), a console-owned indicator setup, a decision trace and a training centre.
It reuses the app's chart only for raw OHLCV bars and an independent paper account;
nothing here places a real order.

## What it is

- **Bottom panel, tab "AI Command Deck".** The normal bottom panel (resizable, and
  maximizable with its own button) gains the tab. It is not a separate window.
- **One active symbol, its own everything.** The console follows the active chart's
  symbol. Each symbol keeps its own model weights (<workspace>/ai/models/<symbol>.bin),
  paper ledger, HP/MP, timeframe/indicator setup, EXP/level, last action/bar and log
  (<workspace>/ai/logs/<symbol>.jsonl). Switching the chart's symbol switches the slot.
- **Console indicators, not chart studies.** The Inputs tab chooses a console timeframe
  (Chart = follow the chart, or a standard interval) and the indicators to compute from
  OHLCV: SMA, EMA, RSI, ATR, MACD, Bollinger, Stochastic, relative volume and ROC. Each
  has a usage note saved with the symbol's setup. Only the selected indicators' plots
  feed the model (at most 16 plots); chart studies are ignored. The console resamples
  the chart's bars up to its timeframe; a timeframe below the chart's cannot be built
  from that data and the console says so instead of trading.
- **HP** is the account equity minus frozen HP (the paper ledger's equity, with the
  frozen budget excluded). **MP** is the number of opening slots left. They are
  separate ledgers: a loss lowers HP through equity and never MP; an opening lowers MP
  only when it fills.
- **Frozen HP** is a budget lock, not a transfer. The default is 10 HP = 1 MP; freezing
  does not move money. Every exchange checks the freeze cap, the money actually
  available, the minimum reserve, and that MP would not pass its maximum.
- **Notes are guidance, not model text.** SAC is a numeric policy; it cannot read a
  sentence. An indicator's note is shown in the tab, saved with the setup and written
  into the decision trace, while the model learns from that indicator's numeric values.
  A future LLM layer could read the notes, but none runs in this build.
- **Agent skills** is still a free-text brief persisted with the console and shown in
  the trace; it is not sent to an LLM.
- **Trade gate** (ai_console/guard.rs): opening needs HP > 0, MP > 0, and the
  opentern_ai::risk checks (leverage, margin, max drawdown, stop inside the
  liquidation distance). A protective exit runs before the gate; an open position may
  still be closed or stopped when both HP and MP are empty (close-only). A NaN action
  refuses opening.
- **Paper ledger** (opentern_ai::paper): independent $1000 default, market fill at the
  closed bar's close, fees, slippage, funding, leverage, margin, stop/take-profit and
  liquidation. The app's own Paper Trading panel is untouched.
- **Decision log**: INPUT, SKILL, SAC, RISK, EXEC and TRAIN records with wall time,
  bar time, action, confidence proxy (not a probability), gate result, execution,
  latency, reward and equity. The Log tab groups one bar's trace under a timed header
  and filters Decisions / Opened / Held / Rejected. The latest 500 are in memory and
  exported as JSON Lines per symbol; they are loaded back at launch.
- **Training**: the opentern_ai replay buffer and learner, per symbol. Every transition
  adds one EXP; level = 1 + EXP/100. Every tenth transition is held out. Auto-learn
  sends a batch to a background candidate thread (ai_console/trainer.rs); it returns
  the candidate's losses and weights. The candidate replaces that symbol's live model
  only when its held-out TD loss is at least 2% lower; a losing candidate is reset to
  the live weights after 20 rejections. The Training tab requests a round, saves the
  current symbol's model, and clears the current symbol's replay; it shows live and
  candidate loss. Model version bumps on a validated swap. Validation is a TD loss,
  not a backtest profit. A symbol switch stops the in-flight candidate for the old
  symbol; its saved weights stay, and its replay is kept in memory for this session.

## Persistence

The ai_console setting holds the global settings and the current symbol's slot, plus a
map of every other symbol's slot: resources (frozen HP/MP), setup (timeframe and
indicator notes), EXP, level, model version, last action/bar, chart label and the whole
paper ledger (balance, realized, peak, fees/funding, open position, trades,
wins/losses/streaks). Models and logs are files under <workspace>/ai/models/ and
<workspace>/ai/logs/. A restart restores each symbol's model, account, resources and
log; the trainer's in-flight batch is not resumed. Older single-model saves migrate to
the first symbol the console sees.

## Limits (read before changing)

- One active symbol at a time. Several symbols have separate models/accounts, but only
  the active one makes decisions or trains in the background; multi-agent or
  simultaneous per-chart traders are not built.
- Market fills at the bar close only; there are no limit orders in this iteration, so
  "an unfilled order does not spend MP" is vacuous here.
- The console tf can be equal to or higher than the chart tf; asking for a lower one
  needs lower-timeframe data the console does not fetch, so it refuses with a message.
- Indicator notes/Agent Skills are not learned as text (SAC is numeric); a future LLM
  explainer could use them.
- Training validation is the held-out TD loss, not a historical trading simulation; a
  candidate that lowers TD loss but trades worse can still be accepted. Walk-forward
  validation is future work.
- No LLM explainer and no external model; the confidence shown is a UI proxy from the
  action, not a calibrated probability. No promise that the agent makes money.
- Restart restores the ledgers, positions, resources, models and logs, but not the
  in-session replay buffers, an in-flight trainer batch, or the chart's live tick.
- Everything is local; no telemetry or cloud calls.

## Tests

- ai_console/features.rs: the snapshot uses the console's timeframe/indicators, caps
  the plots at 16, refuses a lower timeframe with a message, and checks RSI/EMA/ATR
  warmups and ranges.
- ai_console/resource.rs: HP/equity/frozen, MP cost on fill only, exchange math and
  refusals (over cap, over equity, reserve, MP full), empty HP/MP.
- guard.rs: HP/MP block, close-only when empty, drawdown, NaN.
- decision.rs: counters, export, ring cap and outcome/filter grouping.
- mod.rs console tests: the bottom tab draws, one decision per new bar, MP 0 cannot
  open, a save/load through a real Store restores the whole slot, and each symbol
  keeps its own model progress, ledger, resources and inputs across switches/reloads.
- trainer.rs tests the background thread's report and loadable candidate weights.
- Run:
  cargo test -p opentern --bin opentern ai_console
  cargo test -p opentern-ai
