//! The AI Trader: a local SAC agent reading the chart's studies.
//!
//! The collector turns the chart's recent bars and study outputs into a
//! fixed-size state (see opentern_ai::state); the agent samples an action; the
//! hard risk guard bounds it; the independent paper account executes it; the
//! result becomes reward and a replay transition. Training happens a batch at a
//! time after a decision, never inside the chart's frame.

use std::collections::VecDeque;
use std::path::PathBuf;

use opentern_ai::action::{Action, CloseReason, Side};
use opentern_ai::config::Config;
use opentern_ai::learning::Learner;
use opentern_ai::paper::{PaperAccount, PaperConfig};
use opentern_ai::reward::{RewardConfig, StepOutcome, reward};
use opentern_ai::risk::{Approved, RiskAccount, RiskGuard, RiskLimits};
use opentern_ai::sac::{Agent, Transition};

use opentern_ai::snapshot::{ChartSnapshot, IndicatorSnapshot, PlotSnapshot};
use opentern_ai::state::{BehaviorView, StateBuilder};
use serde::{Deserialize, Serialize};
use trainer::Trainer;

mod panel;
mod trainer;

const KEY: &str = "ai_trader";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum Tab {
    #[default]
    Overview,
    Decision,
    Charts,
    Trades,
    Learning,
    Settings,
}

impl Tab {
    pub const ALL: [Tab; 6] = [
        Tab::Overview,
        Tab::Decision,
        Tab::Charts,
        Tab::Trades,
        Tab::Learning,
        Tab::Settings,
    ];
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct SavedState {
    version: u32,
    cfg: Config,
    limits: RiskLimits,
    paper: PaperConfig,
    /// The chart slot this AI trader watches and trades.
    #[serde(default)]
    chart_slot: usize,
    #[serde(default)]
    execution: ExecutionMode,
    #[serde(default = "default_limit_offset")]
    limit_offset: f32,
    #[serde(default = "default_limit_expiry")]
    limit_expiry: u32,
    auto_learn: bool,
    tab: Tab,
    /// Bumped when a validated candidate replaces the live model.
    #[serde(default = "one")]
    model_version: u32,
}

fn one() -> u32 {
    1
}

fn default_limit_offset() -> f32 {
    0.002
}

fn default_limit_expiry() -> u32 {
    3
}

/// How a decided order reaches the paper account.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum ExecutionMode {
    /// Market at the closed bar's close.
    #[default]
    BarClose,
    /// A resting limit order near the close, filled by a later bar.
    Limit,
}

/// A resting limit order: what to open if the price touches `price`.
#[derive(Clone, Debug)]
pub struct PendingLimit {
    pub approved: Approved,
    pub price: f64,
    pub bars_left: u32,
}

impl Default for SavedState {
    fn default() -> Self {
        SavedState {
            version: 1,
            cfg: Config::default(),
            limits: RiskLimits::default(),
            paper: PaperConfig::default(),
            chart_slot: 0,
            execution: ExecutionMode::default(),
            limit_offset: default_limit_offset(),
            limit_expiry: default_limit_expiry(),
            auto_learn: true,
            tab: Tab::Overview,
            model_version: 1,
        }
    }
}

#[derive(Clone, Debug)]
pub struct DecisionView {
    pub time: i64,
    pub side: Option<Side>,
    pub action: [f32; 5],
    pub margin: f32,
    pub leverage: f32,
    pub stop: f32,
    pub take_profit: f32,
    pub equity: f32,
    pub reward: f32,
}

pub struct AiTrader {
    pub cfg: Config,
    pub limits: RiskLimits,
    pub paper_cfg: PaperConfig,
    pub reward_cfg: RewardConfig,
    pub learner: Learner,
    pub paper: PaperAccount,
    pub running: bool,
    pub auto_learn: bool,
    pub tab: Tab,
    /// The one chart slot this trader watches, its state and its trading.
    pub chart_slot: usize,
    pub execution: ExecutionMode,
    pub limit_offset: f32,
    pub limit_expiry: u32,
    /// Resting limit order waiting for a later bar, if any.
    pub pending_limit: Option<PendingLimit>,
    pub decisions: VecDeque<DecisionView>,
    pub last_decision: Option<DecisionView>,
    pub last_bar: i64,
    /// The newest bar time seen across the charts; frames that beat it are
    /// skipped before the (cloning) snapshot collection.
    pub last_seen: i64,
    pub status: String,
    pub dirty: bool,
    pub model_path: PathBuf,
    pub last_stats: Option<opentern_ai::sac::UpdateStats>,
    pub equity_curve: Vec<f32>,
    /// Validated model version (1 = the first model).
    pub model_version: u32,
    /// The candidate trainer, started on the first training round.
    pub trainer: Option<Trainer>,
    /// A batch is with the trainer; wait for its report.
    pub training: bool,
    /// The held-out transitions last sent with a training batch.
    pending_validation: Vec<Transition>,
    /// Every tenth transition is held out here for validation.
    validation: VecDeque<Transition>,
    seen_transitions: u64,
    rejections: u32,
    pub live_loss: f32,
    pub candidate_loss: f32,
}

impl AiTrader {
    pub fn load(store: &opentern_core::Store) -> AiTrader {
        let saved = store
            .value(KEY)
            .and_then(|s| serde_json::from_str::<SavedState>(&s).ok())
            .unwrap_or_default();
        let model_path = store.dir().join("ai").join("model.bin");
        let mut learner = Learner::new(saved.cfg.clone());
        if model_path.exists() {
            learner.load(&model_path);
        }
        let paper = PaperAccount::new(saved.paper.clone());
        AiTrader {
            cfg: saved.cfg,
            limits: saved.limits,
            paper_cfg: saved.paper,
            reward_cfg: RewardConfig::default(),
            learner,
            paper,
            running: false,
            auto_learn: saved.auto_learn,
            tab: saved.tab,
            chart_slot: saved.chart_slot,
            execution: saved.execution,
            limit_offset: saved.limit_offset.clamp(0.0002, 0.02),
            limit_expiry: saved.limit_expiry.clamp(1, 20),
            pending_limit: None,
            decisions: VecDeque::new(),
            last_decision: None,
            last_bar: 0,
            last_seen: 0,
            status: String::new(),
            dirty: false,
            model_path,
            last_stats: None,
            equity_curve: Vec::new(),
            model_version: saved.model_version.max(1),
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
        }
    }

    pub fn save(&self, store: &mut opentern_core::Store) {
        let saved = SavedState {
            version: 1,
            cfg: self.cfg.clone(),
            limits: self.limits.clone(),
            paper: self.paper_cfg.clone(),
            chart_slot: self.chart_slot,
            execution: self.execution,
            limit_offset: self.limit_offset,
            limit_expiry: self.limit_expiry,
            auto_learn: self.auto_learn,
            tab: self.tab,
            model_version: self.model_version,
        };
        match serde_json::to_string(&saved) {
            Ok(json) => {
                if let Err(e) = store.set_value(KEY, &json) {
                    crate::diag::crumb(format!("couldn't save the AI Trader settings: {e}"));
                }
            }
            Err(e) => crate::diag::crumb(format!("couldn't encode the AI Trader settings: {e}")),
        }
        self.save_model();
    }

    pub fn save_model(&self) {
        if let Err(e) = self.learner.save(&self.model_path) {
            crate::diag::crumb(format!("couldn't save the AI model: {e}"));
        }
    }

    /// Queue one background update when there is a batch and a validation
    /// set. Never blocks the frame: the trainer reports back later.
    fn request_training(&mut self) {
        if !self.auto_learn || self.training {
            return;
        }
        if self.learner.replay.len() < self.cfg.batch_size || self.validation.len() < 8 {
            return;
        }
        let batch = self.learner.replay.sample(self.cfg.batch_size);
        let validation: Vec<Transition> = self.validation.iter().rev().take(32).rev().cloned().collect();
        self.pending_validation = validation.clone();
        if self.trainer.is_none() {
            let cfg = self.cfg.clone();
            let live = self.learner.agent.to_bytes();
            self.trainer = Some(Trainer::spawn(&cfg, &live));
        }
        if let Some(trainer) = self.trainer.as_mut()
            && trainer.train(batch, validation)
        {
            self.training = true;
        }
    }

    /// Collect a finished candidate update and decide whether it replaces the
    /// live model. Called every frame; the model update itself is not a frame
    /// cost.
    pub fn poll_training(&mut self) {
        let report = {
            let Some(trainer) = self.trainer.as_mut() else {
                return;
            };
            let Some(report) = trainer.poll() else {
                return;
            };
            report
        };
        self.training = false;
        self.candidate_loss = report.candidate_loss;
        self.live_loss = self.learner.agent.td_loss(&self.pending_validation);
        self.last_stats = Some(report.stats);
        let better = report.candidate_loss.is_finite()
            && self.live_loss.is_finite()
            && report.candidate_loss < self.live_loss * 0.98;
        if better {
            if let Some(agent) = Agent::from_bytes(self.cfg.clone(), &report.weights) {
                self.learner.agent = agent;
                self.model_version += 1;
                self.rejections = 0;
                self.dirty = true;
                self.save_model();
                self.status = crate::i18n::trf!("Model {} accepted", self.model_version);
            }
        } else {
            self.rejections += 1;
            // A candidate that keeps losing never drifts too far from the model
            // that actually trades.
            if self.rejections >= 20 {
                let live = self.learner.agent.to_bytes();
                if let Some(trainer) = self.trainer.as_mut() {
                    trainer.adopt(live);
                }
                self.rejections = 0;
            }
        }
    }

    /// Write every training experience as JSON lines under the workspace's ai
    /// folder. The app never uploads it.
    pub fn export_experience(&self) -> std::io::Result<usize> {
        let dir = self.model_path.parent().unwrap_or_else(|| std::path::Path::new("."));
        std::fs::create_dir_all(dir)?;
        let path = dir.join("experience.jsonl");
        let mut out = String::new();
        let mut n = 0;
        for t in self.learner.replay.iter() {
            out.push_str(&format!(
                "{{\"state\":{},\"action\":{},\"reward\":{},\"next_state\":{},\"done\":{}}}\n",
                json_vec(&t.state),
                json_vec(&t.action),
                t.reward,
                json_vec(&t.next_state),
                t.done
            ));
            n += 1;
        }
        std::fs::write(path, out)?;
        Ok(n)
    }

    pub fn clear_replay(&mut self) {
        self.learner.replay.clear();
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
        self.status = crate::i18n::tr("Replay cleared").to_string();
    }

    pub fn reset_account(&mut self) {
        self.paper = PaperAccount::new(self.paper_cfg.clone());
        self.decisions.clear();
        self.last_decision = None;
        self.equity_curve.clear();
        self.last_bar = 0;
        self.last_seen = 0;
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
        self.status = crate::i18n::tr("Account reset").to_string();
        self.dirty = true;
    }

    fn behavior(&self) -> BehaviorView {
        let last = self.last_decision.as_ref();
        BehaviorView {
            previous_direction: last.map_or(0.0, |d| d.action[0]),
            previous_position: last.map_or(0.0, |d| d.action[1]),
            previous_leverage: last.map_or(0.0, |d| d.action[2]),
            previous_stop: last.map_or(0.0, |d| d.action[3]),
            previous_take_profit: last.map_or(0.0, |d| d.action[4]),
            last_trade_result: self.paper.last_result,
            holding_bars: if self.paper.position.is_some() { 1.0 } else { 0.0 },
            trade_frequency: (self.paper.trades.len() as f32 / 100.0).clamp(0.0, 1.0),
            last_stop_distance: last.map_or(0.0, |d| d.stop),
            last_take_profit_distance: last.map_or(0.0, |d| d.take_profit),
        }
    }

    /// One decision for this trader's chart, on a new closed bar. The state
    /// comes from that chart's bars and indicators only.
    pub fn step(&mut self, chart: &ChartSnapshot) {
        if !self.running {
            return;
        }
        if chart.timestamp == 0 || chart.timestamp == self.last_bar {
            return;
        }
        let Some(bar) = chart.bars.last().copied() else {
            return;
        };
        self.last_bar = chart.timestamp;
        let ts = chart.timestamp;
        let price = bar[3] as f64;
        let (high, low) = (bar[1] as f64, bar[2] as f64);
        let one = std::slice::from_ref(chart);
        let before_fees = self.paper.fees_paid + self.paper.funding_paid;
        let before_eq = self.paper.equity(price);
        let mut traded = false;
        let mut liquidated = false;

        // Protective exits for an open position run before anything new.
        if self.paper.position.is_some()
            && let Some(reason) = self.paper.protective_exit(high, low, ts)
        {
            traded = true;
            liquidated = reason == CloseReason::Liquidation;
        }

        // A resting limit order fills on this bar, or expires after its bars.
        if let Some(mut pending) = self.pending_limit.take() {
            let touched = match pending.approved.side {
                Side::Long => low <= pending.price,
                Side::Short => high >= pending.price,
            };
            if touched {
                // A gap through the limit fills at the open, which is better.
                let fill = match pending.approved.side {
                    Side::Long => pending.price.min(bar[0] as f64),
                    Side::Short => pending.price.max(bar[0] as f64),
                };
                if self.paper.apply(Some(pending.approved), fill, ts) {
                    traded = true;
                }
                self.status = crate::i18n::tr("Limit filled").to_string();
            } else {
                pending.bars_left = pending.bars_left.saturating_sub(1);
                if pending.bars_left > 0 {
                    self.pending_limit = Some(pending);
                } else {
                    self.status = crate::i18n::tr("Limit expired").to_string();
                }
            }
        }

        self.paper.accrue_funding(price);
        self.paper.mark(price);
        let account = self.paper.account_view(price);
        let state = StateBuilder::build(one, &account, &self.behavior());
        let (action_vec, sampled) = if self.auto_learn {
            let s = self.learner.agent.sample(&state);
            (s.action, true)
        } else {
            (self.learner.act(&state), false)
        };
        let action = Action::from_slice(&action_vec);
        let mapped = action.map(&self.limits.action);
        let liq_dist = self
            .paper
            .liquidation_price()
            .map(|l| ((price - l).abs() / price.max(1e-9)) as f32)
            .unwrap_or(1.0 / mapped.leverage.max(1.0));
        let risk_account = RiskAccount {
            equity: self.paper.equity(price),
            drawdown: self.paper.drawdown,
            liquidation_distance_pct: liq_dist,
        };
        let approved = match RiskGuard::approve(&mapped, &self.limits, &risk_account) {
            Ok(a) => a,
            Err(why) => {
                self.status = format!("{why:?}");
                None
            }
        };

        let mut limit_price = None;
        // A limit only waits when flat; with a position open, an opposite or
        // closing decision is executed at the bar close as usual.
        if self.pending_limit.is_none()
            && let Some(a) = approved
        {
            if self.execution == ExecutionMode::Limit && self.paper.position.is_none() {
                let offset = self.limit_offset.clamp(0.0002, 0.02) as f64;
                let p = match a.side {
                    Side::Long => price * (1.0 - offset),
                    Side::Short => price * (1.0 + offset),
                };
                limit_price = Some(p);
                self.pending_limit = Some(PendingLimit {
                    approved: a,
                    price: p,
                    bars_left: self.limit_expiry.clamp(1, 20),
                });
                self.status = crate::i18n::tr("Limit placed").to_string();
            } else if self.paper.apply(Some(a), price, ts) {
                traded = true;
            }
        }
        self.paper.mark(price);
        let after_eq = self.paper.equity(price);
        let after = self.paper.account_view(price);
        let next_state = StateBuilder::build(one, &after, &self.behavior());
        let costs = (self.paper.fees_paid + self.paper.funding_paid - before_fees).max(0.0);
        let reward = reward(
            before_eq,
            after_eq,
            self.paper.drawdown,
            StepOutcome {
                traded,
                liquidated,
                costs,
            },
            &self.reward_cfg,
        );
        let transition = Transition {
            state,
            action: action_vec.clone(),
            reward,
            next_state,
            done: false,
        };
        // Every tenth experience is held out of training, for the validation
        // that decides whether a candidate may replace the live model.
        self.seen_transitions += 1;
        if self.seen_transitions.is_multiple_of(10) {
            self.validation.push_back(transition);
            while self.validation.len() > 256 {
                self.validation.pop_front();
            }
        } else {
            self.learner.observe(transition);
        }
        self.request_training();
        let view = DecisionView {
            time: ts,
            side: approved.map(|a| a.side),
            action: [
                action.direction,
                action.position,
                action.leverage,
                action.stop,
                action.take_profit,
            ],
            margin: approved.map_or(0.0, |a| a.margin_ratio),
            leverage: approved.map_or(0.0, |a| a.leverage),
            stop: approved.map_or(0.0, |a| a.stop_pct),
            take_profit: approved.map_or(0.0, |a| a.take_profit_pct),
            equity: after_eq as f32,
            reward,
        };
        self.decisions.push_back(view.clone());
        while self.decisions.len() > 200 {
            self.decisions.pop_front();
        }
        self.equity_curve.push(after_eq as f32);
        if self.equity_curve.len() > 2000 {
            self.equity_curve.remove(0);
        }
        if sampled && self.pending_limit.is_none() && limit_price.is_none() {
            self.status = crate::i18n::tr("Learning").to_string();
        }
        self.last_decision = Some(view);
        let _ = liquidated;
    }
}

fn json_vec(v: &[f32]) -> String {
    let body: Vec<String> = v.iter().map(|x| format!("{x}")).collect();
    format!("[{}]", body.join(","))
}

/// What the app hands the agent for one chart: recent bars and each visible
/// study's plots, oldest first.
pub fn snapshot(chart: &crate::chart::Chart) -> ChartSnapshot {
    let bars: Vec<[f32; 5]> = chart
        .bars
        .iter()
        .rev()
        .take(80)
        .rev()
        .map(|b| {
            [
                b.open as f32,
                b.high as f32,
                b.low as f32,
                b.close as f32,
                b.volume as f32,
            ]
        })
        .collect();
    let mut indicators = Vec::new();
    for s in &chart.studies {
        if !s.visible {
            continue;
        }
        let meta = s.meta();
        let mut plots = Vec::new();
        for (i, spec) in meta.plots.iter().enumerate() {
            let Some(values) = s.inst.out.plots.get(i) else {
                continue;
            };
            let recent: Vec<f32> = values.iter().rev().take(64).rev().map(|v| *v as f32).collect();
            plots.push(PlotSnapshot {
                name: spec.title.to_string(),
                values: recent,
            });
        }
        if !plots.is_empty() {
            indicators.push(IndicatorSnapshot {
                study_id: s.uid,
                name: meta.short.to_string(),
                plots,
            });
        }
    }
    ChartSnapshot {
        chart_id: chart.id,
        symbol: chart.symbol.id.clone(),
        timeframe: chart.tf.label(),
        timestamp: chart.bars.last().map_or(0, |b| b.time),
        bar_closed: chart.complete,
        bars,
        indicators,
    }
}

impl crate::app::App {
    /// Called once a frame by the app: collects the charts' snapshots and lets
    /// the agent make one decision per new closed bar.
    pub(crate) fn poll_ai(&mut self) {
        self.ai.poll_training();
        if !self.ai.running {
            return;
        }
        let n = self.slots.len().max(1);
        let slot = self.ai.chart_slot.min(n - 1);
        self.ai.chart_slot = slot;
        let mut newest = 0i64;
        self.with_slot(slot, |app| {
            if let Some(b) = app.chart.bars.last() {
                newest = b.time;
            }
        });
        if newest <= self.ai.last_seen {
            return;
        }
        self.ai.last_seen = newest;
        let mut snap = None;
        self.with_slot(slot, |app| snap = Some(snapshot(&app.chart)));
        if let Some(snap) = snap {
            self.ai.step(&snap);
        }
        if self.ai.dirty {
            let ai = &self.ai;
            ai.save(&mut self.store);
            self.ai.dirty = false;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use opentern_core::{Bar, Symbol, Timeframe};

    fn chart_with_bars() -> crate::chart::Chart {
        let sym = Symbol::bare("BTCUSDT");
        let mut c = crate::chart::Chart::new(1, sym, Timeframe::parse("5m").unwrap());
        c.bars = (0..50)
            .map(|i| Bar {
                time: i as i64 * 300_000,
                open: 100.0 + i as f64,
                high: 101.0 + i as f64,
                low: 99.0 + i as f64,
                close: 100.5 + i as f64,
                volume: 10.0,
            })
            .collect();
        c.complete = true;
        c
    }

    #[test]
    fn a_chart_becomes_bars_and_indicator_plots() {
        let mut c = chart_with_bars();
        if let Some(rsi) = opentern_series::builtins::by_id("rsi") {
            c.add_study(rsi, &rsi.default_inputs(), crate::chart::StudyLook::defaults(rsi), None);
        }
        let s = snapshot(&c);
        assert_eq!(s.bars.len(), 50);
        assert_eq!(s.symbol, "BTCUSDT");
        assert!(s.indicators.iter().any(|i| i.name == "RSI"));
        assert!(s.indicators[0].plots[0].values.len() <= 64);
    }

    #[test]
    fn a_decision_trades_and_fills_the_replay_buffer() {
        let mut ai = AiTrader {
            cfg: Config {
                hidden: 16,
                batch_size: 8,
                buffer_capacity: 32,
                ..Config::default()
            },
            limits: RiskLimits::default(),
            paper_cfg: PaperConfig::default(),
            reward_cfg: RewardConfig::default(),
            learner: Learner::new(Config {
                hidden: 16,
                batch_size: 8,
                buffer_capacity: 32,
                ..Config::default()
            }),
            paper: PaperAccount::new(PaperConfig::default()),
            running: true,
            auto_learn: true,
            tab: Tab::Overview,
            chart_slot: 0,
            execution: ExecutionMode::BarClose,
            limit_offset: default_limit_offset(),
            limit_expiry: default_limit_expiry(),
            pending_limit: None,
            decisions: VecDeque::new(),
            last_decision: None,
            last_bar: 0,
            last_seen: 0,
            status: String::new(),
            dirty: false,
            model_path: std::env::temp_dir().join("opentern-ai-app-test.bin"),
            last_stats: None,
            equity_curve: Vec::new(),
            model_version: 1,
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
        };
        let c = chart_with_bars();
        let s = snapshot(&c);
        ai.step(&s);
        assert!(ai.paper.trades.len() + usize::from(ai.paper.position.is_some()) <= 2);
        assert!(!ai.learner.replay.is_empty());
        // The same bar never decides twice; a new one does.
        let n = ai.learner.replay.len();
        ai.step(&s);
        assert_eq!(ai.learner.replay.len(), n);
        let mut c2 = c;
        let last = c2.bars.last_mut().unwrap();
        last.time += 300_000;
        let s2 = snapshot(&c2);
        ai.step(&s2);
        assert_eq!(ai.learner.replay.len(), n + 1);
    }

    #[test]
    fn a_limit_order_waits_for_its_price() {
        let mut c = chart_with_bars();
        let s = snapshot(&c);
        let mut ai = AiTrader {
            cfg: Config {
                hidden: 16,
                batch_size: 8,
                buffer_capacity: 32,
                ..Config::default()
            },
            limits: RiskLimits {
                action: opentern_ai::action::ActionLimits {
                    direction_threshold: -0.99,
                    ..Default::default()
                },
                ..RiskLimits::default()
            },
            paper_cfg: PaperConfig::default(),
            reward_cfg: RewardConfig::default(),
            learner: Learner::new(Config {
                hidden: 16,
                batch_size: 8,
                buffer_capacity: 32,
                ..Config::default()
            }),
            paper: PaperAccount::new(PaperConfig::default()),
            running: true,
            auto_learn: false,
            tab: Tab::Overview,
            chart_slot: 0,
            execution: ExecutionMode::Limit,
            limit_offset: 0.002,
            limit_expiry: 3,
            pending_limit: None,
            decisions: VecDeque::new(),
            last_decision: None,
            last_bar: 0,
            last_seen: 0,
            status: String::new(),
            dirty: false,
            model_path: std::env::temp_dir().join("opentern-ai-limit-test.bin"),
            last_stats: None,
            equity_curve: Vec::new(),
            model_version: 1,
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
        };
        ai.step(&s);
        let pending = ai.pending_limit.as_ref().expect("a resting limit after the first bar");
        assert!(pending.price < s.bars.last().unwrap()[3] as f64);
        assert!(ai.paper.position.is_none(), "nothing fills on the bar that placed it");
        // The next bar trades through the limit: the order fills.
        c.bars.push(opentern_core::Bar {
            time: c.bars.last().unwrap().time + 300_000,
            open: 145.0,
            high: 150.0,
            low: 140.0,
            close: 146.0,
            volume: 10.0,
        });
        let s2 = snapshot(&c);
        ai.step(&s2);
        assert!(ai.pending_limit.is_none());
        assert!(ai.paper.position.is_some(), "the limit filled");
    }

    #[test]
    fn a_training_round_reports_back_without_blocking() {
        let cfg = Config {
            hidden: 16,
            batch_size: 8,
            buffer_capacity: 64,
            ..Config::default()
        };
        let mut ai = AiTrader {
            cfg: cfg.clone(),
            limits: RiskLimits::default(),
            paper_cfg: PaperConfig::default(),
            reward_cfg: RewardConfig::default(),
            learner: Learner::new(cfg.clone()),
            paper: PaperAccount::new(PaperConfig::default()),
            running: true,
            auto_learn: true,
            tab: Tab::Learning,
            chart_slot: 0,
            execution: ExecutionMode::BarClose,
            limit_offset: default_limit_offset(),
            limit_expiry: default_limit_expiry(),
            pending_limit: None,
            decisions: VecDeque::new(),
            last_decision: None,
            last_bar: 0,
            last_seen: 0,
            status: String::new(),
            dirty: false,
            model_path: std::env::temp_dir().join("opentern-ai-trainer-test.bin"),
            last_stats: None,
            equity_curve: Vec::new(),
            model_version: 1,
            trainer: None,
            training: false,
            pending_validation: Vec::new(),
            validation: VecDeque::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
        };
        let state = vec![0.1; 246];
        for i in 0..cfg.batch_size * 2 {
            ai.learner.observe(Transition {
                state: state.clone(),
                action: vec![0.1, 0.2, 0.0, 0.0, 0.0],
                reward: if i % 2 == 0 { 0.1 } else { -0.05 },
                next_state: state.clone(),
                done: false,
            });
        }
        for _ in 0..8 {
            ai.validation.push_back(Transition {
                state: state.clone(),
                action: vec![0.1, 0.2, 0.0, 0.0, 0.0],
                reward: 0.05,
                next_state: state.clone(),
                done: true,
            });
        }
        ai.request_training();
        assert!(ai.training, "a round is with the trainer");
        for _ in 0..500 {
            ai.poll_training();
            if !ai.training {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        assert!(!ai.training, "the round came back");
        assert!(ai.last_stats.is_some());
        assert!(ai.live_loss.is_finite());
    }

    #[test]
    fn the_panel_draws() {
        let mut d = crate::drive::Driver::new("ai-panel");
        d.app.layout.widget = Some(crate::shell::Widget::AiTrader);
        d.frame(vec![]);
        d.app.ai.running = true;
        d.frame(vec![]);
        d.app.ai.tab = Tab::Learning;
        d.frame(vec![]);
        d.app.ai.tab = Tab::Settings;
        d.frame(vec![]);
        assert_eq!(d.app.panics, 0);
    }
}
