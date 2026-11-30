# Notes: the AI Trader (local SAC)

Moved out of AGENTS.md so the briefing stays short. Keep it current: update it in the same commit as the code.

## What it is (30 Nov 2026, first version)

One **Soft Actor-Critic** agent, local only: no other model, no cloud API. It reads the
active charts' recent bars and the outputs of the studies on them, and decides direction,
position size, leverage, stop and take profit. A separate hard risk guard bounds the
action, and an independent paper account (default $100, fees, slippage, funding, leverage)
executes it. Nothing touches the user's existing Paper trading account or a live broker.

The right rail has an AI Trader widget (robot icon): Overview, Decision, Charts, Trades,
Learning and Settings. Start/Stop lives in its header. Settings (config, risk limits, paper
costs, chart bindings, auto-learn) persist in the workspace settings; the model is saved
under `<workspace>/ai/model.bin`.

## Layout

- `crates/ai` (opentern-ai): no ML runtime dependency. `nn.rs` is a dense layer with
  hand-written gradients and Adam; `sac/` has the squashed-Gaussian actor (128x128 ReLU by
  default), twin critics and Polyak targets, the adaptive entropy temperature, the replay
  buffer and OPAI1 checkpoints. `state.rs` builds the fixed 246-value state (8 charts x
  (12 market + 16 indicator) + 12 account + 10 behaviour); market features are returns,
  ranges, volume, ATR and high/low position, and each indicator plot is a z-score against
  its own recent history so RSI and an EMA share a scale. `action.rs` maps the five
  continuous outputs (hold band at +/-0.35), `risk.rs` clamps leverage/margin/drawdown and
  keeps the stop inside the liquidation distance, `paper.rs` is the independent account and
  its stop/TP/liquidation exits, `reward.rs` is the log-equity reward and `learning.rs` the
  replay-backed learner with best-only checkpoints.
- `crates/app/src/ai_trader/`: `snapshot()` turns a Chart (bars plus visible studies' plots)
  into a ChartSnapshot; `AiTrader::step()` makes one decision per new bar, runs the risk
  guard and paper account, records the transition and trains one batch when auto-learn is on;
  `panel.rs` draws the widget. The app calls `App::poll_ai()` once a frame before the shell.

## Decisions and limits (read before changing)

- Training runs on a background candidate thread (`ai_trader/trainer.rs`), one batch per
  closed bar, never in the frame. The thread owns a candidate `Agent` copied from the live
  model; the app sends a training batch and a held-out validation batch. Every tenth
  experience is held out of training. The candidate replaces the live model only when its
  mean-squared TD loss on the held-out batch is at least 2% lower; otherwise the candidate is
  reset to the live weights after 20 rejections. `Agent::td_loss` is the validation score.
- The Learning tab shows the model version, the live and candidate losses, trainer updates,
  and can clear or export the replay buffer (JSON lines under `<workspace>/ai/`). Do not
  describe the validation as trading profit: it is a TD loss, not a backtest.
- The account is in memory: a restart resets balance/position/trades (settings and the model
  persist). Do not claim otherwise in the UI.
- Charts feed the state in slot order; the first enabled chart is the decision clock and the
  price source. Up to eight charts; each contributes every visible study's plots, capped at
  16 indicator features in total.
- The agent is not financial advice and makes no promise to become profitable; it is an
  experiment in local learning, not a signal product.
- `Config`/`SavedState` are serde; changing the state or action size invalidates old
  checkpoints (Agent::from_bytes returns None).

## Tests

- `cargo test -p opentern-ai`: layers, critic loss decrease, TD loss decrease, action/risk
  mapping, paper P&L and exits, reward signs, checkpoint round-trip, buffer/filling.
- `cargo test -p opentern --bin opentern ai_trader`: snapshot from a chart, one decision per
  new bar with replay growth, a training round reporting back, and the widget drawing across
  tabs. `trainer.rs` tests the thread's report and loadable weights.
- I18n: run `UPDATE_POT=1 cargo test -p opentern i18n` after adding text, then translate the
  new zh-Hans entries. New Chinese characters are checked against the bundled fonts.