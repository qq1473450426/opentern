//! AI Command Deck: the bottom console's state and decision loop.
//!
//! Pine studies stay Pine: the console snapshots the chart's study outputs and
//! the equipped skills' plots, builds the fixed state, asks the local SAC agent
//! for an action, lets the HP/MP + risk gate decide, and executes the result in
//! an independent paper account. Every step is traced in the decision log.

use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::time::Instant;

use opentern_ai::action::{Action, Side};
use opentern_ai::config::Config;
use opentern_ai::learning::Learner;
use opentern_ai::paper::{PaperAccount, PaperConfig, Position, Trade};
use opentern_ai::reward::{RewardConfig, StepOutcome, reward};
use opentern_ai::sac::{Agent, Transition};
use opentern_ai::snapshot::ChartSnapshot;
use opentern_ai::state::{AccountView, BehaviorView, StateBuilder};
use serde::{Deserialize, Serialize};

use crate::chart::Chart;

use self::decision::{DecisionLog, DecisionRecord, LogFilter, LogKind, Outcome};
use self::features::Setup;
use self::guard::{Gate, Rejection};
use self::resource::{ExchangeError, ResourceConfig, Resources};
use self::skills::SkillRegistry;
use self::trainer::Trainer;

pub mod decision;
pub mod features;
pub mod guard;
mod panel;
pub mod resource;
pub mod skills;
mod trainer;

pub const KEY: &str = "ai_console";

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum ConsoleTab {
    #[default]
    Deck,
    Skills,
    Log,
    Training,
    Settings,
}

impl ConsoleTab {
    pub const ALL: [ConsoleTab; 5] = [
        ConsoleTab::Deck,
        ConsoleTab::Skills,
        ConsoleTab::Log,
        ConsoleTab::Training,
        ConsoleTab::Settings,
    ];
}

/// One symbol's paper ledger, restored with the symbol.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct Ledger {
    balance: f64,
    realized: f64,
    peak: f64,
    drawdown: f32,
    position: Option<Position>,
    trades: Vec<Trade>,
    wins: u32,
    losses: u32,
    consecutive_losses: u32,
    last_result: f32,
    fees_paid: f64,
    funding_paid: f64,
}

impl Ledger {
    fn of(paper: &PaperAccount) -> Ledger {
        Ledger {
            balance: paper.balance,
            realized: paper.realized,
            peak: paper.peak,
            drawdown: paper.drawdown,
            position: paper.position.clone(),
            trades: paper.trades.clone(),
            wins: paper.wins,
            losses: paper.losses,
            consecutive_losses: paper.consecutive_losses,
            last_result: paper.last_result,
            fees_paid: paper.fees_paid,
            funding_paid: paper.funding_paid,
        }
    }

    fn apply(&self, paper: &mut PaperAccount) {
        paper.balance = self.balance;
        paper.realized = self.realized;
        paper.peak = self.peak.max(paper.balance);
        paper.drawdown = self.drawdown;
        paper.position = self.position.clone();
        paper.trades = self.trades.clone();
        paper.wins = self.wins;
        paper.losses = self.losses;
        paper.consecutive_losses = self.consecutive_losses;
        paper.last_result = self.last_result;
        paper.fees_paid = self.fees_paid;
        paper.funding_paid = self.funding_paid;
    }
}

/// Everything that belongs to one symbol: its model's progress, paper account,
/// resources and indicator setup. A switch stores one and restores the other.
#[derive(Clone, Debug, Serialize, Deserialize)]
struct Slot {
    resources: Resources,
    setup: Setup,
    exp: u64,
    level: u32,
    model_version: u32,
    last_action: Option<Action>,
    last_bar: i64,
    chart_label: String,
    ledger: Ledger,
}

impl Default for Slot {
    fn default() -> Self {
        Slot {
            resources: Resources::new(ResourceConfig::default()),
            setup: Setup::default(),
            exp: 0,
            level: 1,
            model_version: 1,
            last_action: None,
            last_bar: 0,
            chart_label: String::new(),
            ledger: Ledger::default(),
        }
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
struct Saved {
    version: u32,
    resources: Resources,
    equipped: Vec<String>,
    agent_skills: String,
    exp: u64,
    level: u32,
    model_version: u32,
    tab: ConsoleTab,
    paper: PaperConfig,
    auto_train: bool,
    /// The paper ledger's balance/realized/peak, so a restart keeps HP; the
    /// open position itself is not restored.
    #[serde(default)]
    paper_balance: Option<f64>,
    #[serde(default)]
    paper_realized: Option<f64>,
    #[serde(default)]
    paper_peak: Option<f64>,
    /// The open position and trade history, so the console resumes where it was.
    #[serde(default)]
    position: Option<Position>,
    #[serde(default)]
    trades: Vec<Trade>,
    #[serde(default)]
    wins: u32,
    #[serde(default)]
    losses: u32,
    #[serde(default)]
    consecutive_losses: u32,
    #[serde(default)]
    last_result: f32,
    #[serde(default)]
    fees_paid: f64,
    #[serde(default)]
    funding_paid: f64,
    #[serde(default)]
    drawdown: f32,
    #[serde(default)]
    last_action: Option<Action>,
    #[serde(default)]
    last_bar: i64,
    #[serde(default)]
    chart_label: String,
    #[serde(default = "default_exchange_hp")]
    exchange_hp: f64,
    /// The console's own timeframe and indicators (not the chart's studies).
    #[serde(default)]
    setup: Setup,
    /// Every other symbol's saved slot, keyed by symbol id.
    #[serde(default)]
    symbols: HashMap<String, Slot>,
    /// The symbol whose slot is in the top-level fields above.
    #[serde(default)]
    current_symbol: String,
    #[serde(default)]
    log_filter: LogFilter,
}

fn default_exchange_hp() -> f64 {
    100.0
}

impl Default for Saved {
    fn default() -> Self {
        Saved {
            version: 1,
            resources: Resources::new(ResourceConfig::default()),
            equipped: Vec::new(),
            agent_skills: DEFAULT_AGENT_SKILLS.to_string(),
            exp: 0,
            level: 1,
            model_version: 1,
            tab: ConsoleTab::Deck,
            paper: PaperConfig::default(),
            auto_train: true,
            paper_balance: None,
            paper_realized: None,
            paper_peak: None,
            position: None,
            trades: Vec::new(),
            wins: 0,
            losses: 0,
            consecutive_losses: 0,
            last_result: 0.0,
            fees_paid: 0.0,
            funding_paid: 0.0,
            drawdown: 0.0,
            last_action: None,
            last_bar: 0,
            chart_label: String::new(),
            exchange_hp: 100.0,
            setup: Setup::default(),
            symbols: HashMap::new(),
            current_symbol: String::new(),
            log_filter: LogFilter::All,
        }
    }
}

pub const DEFAULT_AGENT_SKILLS: &str = "You are the Opentern AI trading agent.\n\
Use only the equipped skills. Check the trend, then the entry, then the risk.\n\
Never bypass the HP / MP gate. Output LONG, SHORT or HOLD.";

pub struct AiConsole {
    pub resources: Resources,
    pub skills: SkillRegistry,
    pub equipped: Vec<String>,
    pub agent_skills: String,
    pub running: bool,
    pub tab: ConsoleTab,
    pub gate: Gate,
    pub paper_cfg: PaperConfig,
    pub paper: PaperAccount,
    pub learner: Learner,
    pub log: DecisionLog,
    pub auto_train: bool,
    /// Background candidate trainer (started on the first round).
    pub trainer: Option<Trainer>,
    pub training: bool,
    validation: VecDeque<Transition>,
    pending_validation: Vec<Transition>,
    seen_transitions: u64,
    rejections: u32,
    pub live_loss: f32,
    pub candidate_loss: f32,
    pub model_path: PathBuf,
    pub log_path: PathBuf,
    pub exp: u64,
    pub level: u32,
    pub model_version: u32,
    pub last_bar: i64,
    pub last_decision: Option<DecisionRecord>,
    pub last_state_summary: String,
    pub last_action: Option<Action>,
    pub last_train: Option<opentern_ai::sac::UpdateStats>,
    pub status: String,
    pub dirty: bool,
    /// HP the Deck's exchange box holds before the button is pressed.
    pub exchange_hp: f64,
    /// The chart the console last traded (symbol · timeframe), for the UI.
    pub chart_label: String,
    /// Console-owned timeframe + indicator selection and notes.
    pub setup: Setup,
    /// Per-symbol model/account slots saved in this console.
    symbols: HashMap<String, Slot>,
    /// The symbol in the current fields.
    pub symbol: String,
    /// In-session learners and replays per symbol (the model files hold the weights).
    learners: HashMap<String, Learner>,
    pub models_dir: PathBuf,
    pub logs_dir: PathBuf,
    pub log_filter: LogFilter,
}

fn symbol_slug(symbol: &str) -> String {
    symbol
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl AiConsole {
    fn current_slot(&self) -> Slot {
        Slot {
            resources: self.resources.clone(),
            setup: self.setup.clone(),
            exp: self.exp,
            level: self.level,
            model_version: self.model_version,
            last_action: self.last_action.clone(),
            last_bar: self.last_bar,
            chart_label: self.chart_label.clone(),
            ledger: Ledger::of(&self.paper),
        }
    }

    fn apply_slot(&mut self, slot: Slot) {
        self.resources = slot.resources;
        self.setup = slot.setup;
        self.exp = slot.exp;
        self.level = slot.level.max(1);
        self.model_version = slot.model_version.max(1);
        self.last_action = slot.last_action;
        self.last_bar = slot.last_bar;
        self.chart_label = slot.chart_label;
        slot.ledger.apply(&mut self.paper);
    }

    fn reset_slot(&mut self) {
        self.resources = Resources::new(ResourceConfig::default());
        self.setup = Setup::default();
        self.exp = 0;
        self.level = 1;
        self.model_version = 1;
        self.last_action = None;
        self.last_bar = 0;
        self.chart_label = String::new();
        self.paper = PaperAccount::new(self.paper_cfg.clone());
    }

    /// Switch the console to the active chart's symbol. Each symbol keeps its
    /// own model, study setup, paper ledger, HP/MP and log; only the live
    /// symbol trains in the background at a time.
    pub fn switch_symbol(&mut self, symbol: &str) {
        if self.symbol == symbol {
            return;
        }
        let old = self.symbol.clone();
        let first = old.is_empty();
        if !old.is_empty() {
            let slot = self.current_slot();
            self.symbols.insert(old.clone(), slot);
            self.save_model();
            let _ = self.log.export(&self.log_path);
            let old_learner = std::mem::replace(&mut self.learner, Learner::new(Config::default()));
            self.learners.insert(old, old_learner);
        }
        self.symbol = symbol.to_string();
        self.model_path = self.models_dir.join(format!("{}.bin", symbol_slug(symbol)));
        self.log_path = self.logs_dir.join(format!("{}.jsonl", symbol_slug(symbol)));
        if first {
            // First bind (or a legacy single-model save): the current fields
            // belong to this first symbol. Load its per-symbol model if one
            // was already stored, otherwise keep the legacy model.
            if self.model_path.exists() {
                self.learner.load(&self.model_path);
            }
            self.log = DecisionLog::default();
        } else {
            match self.symbols.remove(symbol) {
                Some(slot) => self.apply_slot(slot),
                None => self.reset_slot(),
            }
            let mut learner = self
                .learners
                .remove(symbol)
                .unwrap_or_else(|| Learner::new(Config::default()));
            if self.model_path.exists() {
                learner.load(&self.model_path);
            }
            self.learner = learner;
            self.log = DecisionLog::default();
        }
        self.log.load(&self.log_path);
        self.last_decision = self.log.records.back().cloned();
        self.last_bar = self.last_bar.max(self.last_decision.as_ref().map_or(0, |r| r.bar_time));
        self.trainer = None;
        self.training = false;
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
        self.live_loss = f32::NAN;
        self.candidate_loss = f32::NAN;
        self.status = "Ready".into();
        self.dirty = true;
    }
}

impl AiConsole {
    pub fn load(store: &opentern_core::Store, scripts_dir: &std::path::Path) -> AiConsole {
        let saved = store
            .value(KEY)
            .and_then(|s| serde_json::from_str::<Saved>(&s).ok())
            .unwrap_or_default();
        let skills = SkillRegistry::load(scripts_dir);
        let equipped: Vec<String> = saved
            .equipped
            .into_iter()
            .filter(|id| skills.get(id).is_some())
            .collect();
        let dir = store.dir().join("ai");
        let models_dir = dir.join("models");
        let logs_dir = dir.join("logs");
        let _ = std::fs::create_dir_all(&models_dir);
        let _ = std::fs::create_dir_all(&logs_dir);
        let current = saved.current_symbol.clone();
        let model_path = if current.is_empty() {
            dir.join("model.bin")
        } else {
            models_dir.join(format!("{}.bin", symbol_slug(&current)))
        };
        let log_path = if current.is_empty() {
            dir.join("decisions.jsonl")
        } else {
            logs_dir.join(format!("{}.jsonl", symbol_slug(&current)))
        };
        let mut learner = Learner::new(Config::default());
        if model_path.exists() {
            learner.load(&model_path);
        } else if dir.join("model.bin").exists() && current.is_empty() {
            learner.load(&dir.join("model.bin"));
        }
        // HP starts as the account's life, so the paper account's opening
        // balance follows the resource setting (1000 by default).
        let mut paper_cfg = saved.paper.clone();
        paper_cfg.initial_balance = saved.resources.cfg.initial_hp;
        let mut paper = PaperAccount::new(paper_cfg.clone());
        if let Some(b) = saved.paper_balance {
            paper.balance = b;
        }
        if let Some(r) = saved.paper_realized {
            paper.realized = r;
        }
        if let Some(p) = saved.paper_peak {
            paper.peak = p.max(paper.balance);
            paper.drawdown = (((paper.peak - paper.balance) / paper.peak.max(1e-9)).clamp(0.0, 1.0)) as f32;
        }
        paper.position = saved.position.clone();
        paper.trades = saved.trades.clone();
        paper.wins = saved.wins;
        paper.losses = saved.losses;
        paper.consecutive_losses = saved.consecutive_losses;
        paper.last_result = saved.last_result;
        paper.fees_paid = saved.fees_paid;
        paper.funding_paid = saved.funding_paid;
        if saved.drawdown > 0.0 {
            paper.drawdown = saved.drawdown;
        }
        let mut log = DecisionLog::default();
        log.load(&log_path);
        let last_decision = log.records.back().cloned();
        AiConsole {
            exchange_hp: saved.exchange_hp,
            chart_label: saved.chart_label.clone(),
            setup: saved.setup.clone(),
            symbols: saved.symbols.clone(),
            symbol: current,
            learners: HashMap::new(),
            models_dir,
            logs_dir,
            log_filter: saved.log_filter,
            gate: Gate::default(),
            resources: saved.resources,
            skills,
            equipped,
            agent_skills: saved.agent_skills,
            running: false,
            tab: saved.tab,
            paper_cfg,
            paper,
            learner,
            log,
            auto_train: saved.auto_train,
            trainer: None,
            training: false,
            validation: VecDeque::new(),
            pending_validation: Vec::new(),
            seen_transitions: 0,
            rejections: 0,
            live_loss: f32::NAN,
            candidate_loss: f32::NAN,
            model_path,
            log_path,
            exp: saved.exp,
            level: saved.level.max(1),
            model_version: saved.model_version.max(1),
            last_bar: saved.last_bar.max(last_decision.as_ref().map_or(0, |r| r.bar_time)),
            last_decision,
            last_state_summary: String::new(),
            last_action: saved.last_action,
            last_train: None,
            status: String::new(),
            dirty: false,
        }
    }

    pub fn save(&mut self, store: &mut opentern_core::Store) {
        let saved = Saved {
            version: 1,
            resources: self.resources.clone(),
            equipped: self.equipped.clone(),
            agent_skills: self.agent_skills.clone(),
            exp: self.exp,
            level: self.level,
            model_version: self.model_version,
            tab: self.tab,
            paper: self.paper_cfg.clone(),
            auto_train: self.auto_train,
            paper_balance: Some(self.paper.balance),
            paper_realized: Some(self.paper.realized),
            paper_peak: Some(self.paper.peak),
            position: self.paper.position.clone(),
            trades: self.paper.trades.clone(),
            wins: self.paper.wins,
            losses: self.paper.losses,
            consecutive_losses: self.paper.consecutive_losses,
            last_result: self.paper.last_result,
            fees_paid: self.paper.fees_paid,
            funding_paid: self.paper.funding_paid,
            drawdown: self.paper.drawdown,
            last_action: self.last_action.clone(),
            last_bar: self.last_bar,
            chart_label: self.chart_label.clone(),
            exchange_hp: self.exchange_hp,
            setup: self.setup.clone(),
            symbols: self.symbols.clone(),
            current_symbol: self.symbol.clone(),
            log_filter: self.log_filter,
        };
        match serde_json::to_string(&saved) {
            Ok(json) => {
                if let Err(e) = store.set_value(KEY, &json) {
                    crate::diag::crumb(format!("couldn't save the AI console: {e}"));
                }
            }
            Err(e) => crate::diag::crumb(format!("couldn't encode the AI console: {e}")),
        }
        let _ = self.log.export(&self.log_path);
        self.dirty = false;
    }

    pub fn save_model(&mut self) {
        if let Err(e) = self.learner.save(&self.model_path) {
            crate::diag::crumb(format!("couldn't save the AI model: {e}"));
        }
    }

    pub fn exchange(&mut self, hp: f64) -> Result<(), ExchangeError> {
        let equity = self.paper.equity(0.0).max(self.resources.cfg.initial_hp);
        let receipt = self.resources.exchange(hp, equity)?;
        self.status = format!("Froze {:.0} HP for {:.0} MP", receipt.hp_frozen, receipt.mp_gained);
        self.dirty = true;
        Ok(())
    }

    /// The automatic exchange, when the configured MP threshold is crossed.
    fn maybe_auto_exchange(&mut self, price: f64) {
        let equity = self.paper.equity(price).max(0.0);
        if let Some(hp) = self.resources.auto_exchange_amount(equity)
            && let Ok(receipt) = self.resources.exchange(hp, equity)
        {
            self.status = format!(
                "Auto exchange: {:.0} HP for {:.0} MP",
                receipt.hp_frozen, receipt.mp_gained
            );
            self.dirty = true;
        }
    }

    pub fn reset_account(&mut self) {
        self.paper = PaperAccount::new(self.paper_cfg.clone());
        self.resources.reset();
        self.log = DecisionLog::default();
        self.last_bar = 0;
        self.last_decision = None;
        self.last_action = None;
        self.exp = 0;
        self.level = 1;
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
        self.trainer = None;
        self.training = false;
        self.status = "Account reset".into();
        self.dirty = true;
    }

    pub fn account_view(&self, price: f64) -> AccountView {
        let mut view = self.paper.account_view(price);
        let equity = view.equity.max(0.0);
        view.available_hp = self.resources.available_hp(equity as f64) as f32;
        view.initial_hp = self.resources.cfg.initial_hp as f32;
        view.mp = self.resources.mp as f32;
        view.mp_max = self.resources.cfg.mp_max as f32;
        view
    }

    /// One decision on a new closed bar of the active chart.
    pub fn step(&mut self, chart: &ChartSnapshot) {
        if !self.running || chart.timestamp == 0 || chart.timestamp == self.last_bar || !chart.bar_closed {
            return;
        }
        let Some(bar) = chart.bars.last().copied() else {
            return;
        };
        self.last_bar = chart.timestamp;
        let started = Instant::now();
        let price = bar[3] as f64;
        let (high, low) = (bar[1] as f64, bar[2] as f64);
        let before_fees = self.paper.fees_paid + self.paper.funding_paid;
        let before_eq = self.paper.equity(price);
        let before_side = self.paper.position.as_ref().map(|p| p.side);
        let before_trades = self.paper.trades.len();
        let before_position = self.paper.position.clone();
        let mut traded = false;
        let mut liquidated = false;

        if self.paper.position.is_some()
            && let Some(reason) = self.paper.protective_exit(high, low, chart.timestamp)
        {
            traded = true;
            liquidated = reason == opentern_ai::action::CloseReason::Liquidation;
            self.log.push(DecisionRecord::new(
                LogKind::Exec,
                chart.timestamp,
                format!(
                    "Protective exit: {}",
                    match reason {
                        opentern_ai::action::CloseReason::Stop => "stop",
                        opentern_ai::action::CloseReason::TakeProfit => "take profit",
                        opentern_ai::action::CloseReason::Liquidation => "liquidation",
                        _ => "close",
                    }
                ),
            ));
        }
        self.paper.accrue_funding(price);
        self.paper.mark(price);
        self.maybe_auto_exchange(price);
        let account = self.account_view(price);
        let filtered = skills::filter_snapshot(chart.clone(), &self.skills, &self.equipped);
        let behavior = self.behavior();
        let state = StateBuilder::build(std::slice::from_ref(&filtered), &account, &behavior);
        let skill_names: Vec<String> = self.skills.equipped_names(&self.equipped);
        self.log.push({
            let mut r = DecisionRecord::new(
                LogKind::Input,
                chart.timestamp,
                format!("{} · {} · {} features", chart.symbol, chart.timeframe, state.len()),
            );
            r.detail = format!(
                "HP {:.0} · MP {:.0} · skills: {}",
                account.available_hp,
                account.mp,
                if skill_names.is_empty() {
                    "all visible".to_string()
                } else {
                    skill_names.join(", ")
                }
            );
            r
        });

        let (action_vec, sampled) = if self.auto_train {
            let s = self.learner.agent.sample(&state);
            (s.action, true)
        } else {
            (self.learner.act(&state), false)
        };
        let action = Action::from_slice(&action_vec);
        self.last_action = Some(Action::from_slice(&action_vec));
        let mut record = DecisionRecord::new(LogKind::Sac, chart.timestamp, "");
        record.model_version = self.model_version;
        record.action = if action.direction > 0.35 {
            "LONG".into()
        } else if action.direction < -0.35 {
            "SHORT".into()
        } else {
            "HOLD".into()
        };
        record.confidence = (0.5 + 0.5 * action.direction.abs()).clamp(0.0, 1.0);
        record.message = format!("SAC {}", record.action);
        record.detail = format!(
            "direction {:+.2} · position {:+.2} · leverage {:+.2} · stop {:+.2} · tp {:+.2}",
            action.direction, action.position, action.leverage, action.stop, action.take_profit
        );
        self.log.push(record.clone());

        let nan = action_vec.iter().any(|v| !v.is_finite());
        let mapped = action.map(&self.gate.limits.action);
        let mut execution = "hold";
        let mut reject = None;
        if nan {
            reject = Some(Rejection::NotANumber.text().to_string());
            execution = "rejected";
        } else {
            match self.gate.check(
                &self.resources,
                self.paper.equity(price),
                self.paper.drawdown,
                before_side,
                &mapped,
            ) {
                Err(why) => {
                    reject = Some(why.text().to_string());
                    execution = "rejected";
                    if matches!(why, Rejection::NoLife | Rejection::NoEnergy)
                        && self.paper.position.is_some()
                        && mapped.side.is_some_and(|s| Some(s) != before_side)
                    {
                        // Exits stay allowed when resources are empty.
                        self.paper
                            .close(price, chart.timestamp, opentern_ai::action::CloseReason::Manual);
                        traded = true;
                        execution = "closed";
                    }
                }
                Ok(outcome) if outcome.close_only => {
                    self.paper
                        .close(price, chart.timestamp, opentern_ai::action::CloseReason::Manual);
                    traded = true;
                    execution = "closed";
                    reject = Some("resources empty; close only".into());
                }
                Ok(outcome) => {
                    if let Some(a) = outcome.approved {
                        self.paper.apply(Some(a), price, chart.timestamp);
                        let opened = match before_side {
                            None => self.paper.position.is_some(),
                            Some(s) => self.paper.position.as_ref().is_some_and(|p| p.side != s),
                        };
                        if opened {
                            self.resources.consume_open();
                            execution = "opened";
                            traded = true;
                        } else if self.paper.position.is_some() {
                            execution = "hold";
                        } else {
                            execution = "closed";
                            traded = true;
                        }
                    }
                }
            }
        }
        self.paper.mark(price);
        let after_eq = self.paper.equity(price);
        let after = self.account_view(price);
        let next_state = StateBuilder::build(std::slice::from_ref(&filtered), &after, &self.behavior());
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
            &RewardConfig::default(),
        );
        let transition = Transition {
            state,
            action: action_vec,
            reward,
            next_state,
            done: false,
        };
        // Every tenth experience is held out for candidate validation.
        self.seen_transitions += 1;
        if self.seen_transitions.is_multiple_of(10) {
            self.validation.push_back(transition);
            while self.validation.len() > 256 {
                self.validation.pop_front();
            }
        } else {
            self.learner.observe(transition);
        }
        self.exp += 1;
        self.level = 1 + (self.exp / 100) as u32;
        if self.auto_train {
            self.request_training();
        }
        let mut exec_record = DecisionRecord::new(LogKind::Exec, chart.timestamp, "");
        exec_record.execution = execution.to_string();
        exec_record.action = if let Some(s) = self.paper.position.as_ref().map(|p| p.side) {
            if s == Side::Long { "LONG".into() } else { "SHORT".into() }
        } else {
            "FLAT".into()
        };
        exec_record.outcome = if reject.is_some() {
            Outcome::Reject
        } else if execution == "opened" {
            Outcome::Open
        } else if execution == "closed" {
            Outcome::Close
        } else {
            Outcome::Hold
        };
        exec_record.risk = if reject.is_some() {
            "blocked".into()
        } else {
            "allowed".into()
        };
        exec_record.reject_reason = reject.clone();
        exec_record.execution = execution.into();
        exec_record.detail = format!(
            "equity {:.2} · HP {:.0} · MP {:.0} · latency {:.2} ms",
            after_eq,
            after.available_hp,
            after.mp,
            started.elapsed().as_secs_f64() * 1000.0
        );
        exec_record.latency_ms = started.elapsed().as_secs_f32() * 1000.0;
        exec_record.reward = reward;
        exec_record.equity = after_eq as f32;
        self.last_decision = Some(exec_record.clone());
        self.log.decision(exec_record);
        self.last_state_summary = format!(
            "equity {:.2} · HP {:.0}/{:.0} · MP {:.0}",
            after_eq, after.available_hp, after.initial_hp, after.mp
        );
        self.status = if sampled { "Learning".into() } else { String::new() };
        self.chart_label = format!("{} · {}", chart.symbol, chart.timeframe);
        let position_moved = match (&before_position, &self.paper.position) {
            (None, None) => false,
            (Some(a), Some(b)) => a.side != b.side || a.qty != b.qty || a.entry != b.entry || a.margin != b.margin,
            _ => true,
        };
        if position_moved || self.paper.trades.len() != before_trades || self.exp.is_multiple_of(20) {
            self.dirty = true;
        }
    }

    fn behavior(&self) -> BehaviorView {
        let last = self.last_action.as_ref();
        BehaviorView {
            previous_direction: last.map_or(0.0, |a| a.direction),
            previous_position: last.map_or(0.0, |a| a.position),
            previous_leverage: last.map_or(0.0, |a| a.leverage),
            previous_stop: last.map_or(0.0, |a| a.stop),
            previous_take_profit: last.map_or(0.0, |a| a.take_profit),
            last_trade_result: self.paper.last_result,
            holding_bars: if self.paper.position.is_some() { 1.0 } else { 0.0 },
            trade_frequency: (self.paper.trades.len() as f32 / 100.0).clamp(0.0, 1.0),
            last_stop_distance: self.last_decision.as_ref().map_or(0.0, |_| 0.0),
            last_take_profit_distance: 0.0,
        }
    }

    /// Queue one background candidate update when there is a batch and a
    /// validation set. Never blocks the frame.
    pub fn request_training(&mut self) -> bool {
        if self.training {
            return false;
        }
        if self.learner.replay.len() < self.learner.cfg.batch_size || self.validation.len() < 8 {
            return false;
        }
        let batch = self.learner.replay.sample(self.learner.cfg.batch_size);
        let validation: Vec<Transition> = self.validation.iter().rev().take(32).rev().cloned().collect();
        self.pending_validation = validation.clone();
        if self.trainer.is_none() {
            let live = self.learner.agent.to_bytes();
            self.trainer = Some(Trainer::spawn(&self.learner.cfg, &live));
        }
        let Some(trainer) = self.trainer.as_mut() else {
            return false;
        };
        if trainer.train(batch, validation) {
            self.training = true;
            true
        } else {
            false
        }
    }

    /// Collect a finished candidate and swap it in only when its held-out TD
    /// loss is lower than the live model's. Called every frame.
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
        self.last_train = Some(report.stats);
        let better = report.candidate_loss.is_finite()
            && self.live_loss.is_finite()
            && report.candidate_loss < self.live_loss * 0.98;
        if better {
            if let Some(agent) = Agent::from_bytes(self.learner.cfg.clone(), &report.weights) {
                self.learner.agent = agent;
                self.model_version += 1;
                self.rejections = 0;
                self.dirty = true;
                self.save_model();
                self.status = format!("Candidate accepted (v{})", self.model_version);
            }
        } else {
            self.rejections += 1;
            if self.rejections >= 20 {
                let live = self.learner.agent.to_bytes();
                if let Some(trainer) = self.trainer.as_mut() {
                    trainer.adopt(live);
                }
                self.rejections = 0;
            }
        }
    }

    pub fn clear_replay_data(&mut self) {
        self.learner.replay.clear();
        self.validation.clear();
        self.pending_validation.clear();
        self.seen_transitions = 0;
        self.rejections = 0;
        self.training = false;
        self.dirty = true;
    }

    pub fn train_now(&mut self) -> bool {
        self.request_training()
    }

    pub fn export_log(&mut self) -> std::io::Result<usize> {
        self.log.export(&self.log_path)
    }

    pub fn clear_log(&mut self) {
        self.log = DecisionLog::default();
        self.last_decision = None;
        self.dirty = true;
    }

    /// Build the console's own market snapshot: its timeframe and the selected
    /// indicators, computed from the chart's bars. Chart studies are ignored.
    pub fn snapshot(&self, chart: &Chart) -> Result<ChartSnapshot, String> {
        features::snapshot(&chart.symbol.id, chart.tf, &chart.bars, chart.complete, &self.setup)
    }
}

impl crate::app::App {
    /// Called once a frame: one decision on a new closed bar of the active
    /// chart, then the console's own persistence when it changed.
    pub(crate) fn poll_ai_console(&mut self) {
        let symbol = self.chart.symbol.id.clone();
        self.ai_console.switch_symbol(&symbol);
        self.ai_console.poll_training();
        if self.ai_console.running {
            match self.ai_console.snapshot(&self.chart) {
                Ok(snap) => self.ai_console.step(&snap),
                Err(why) => self.ai_console.status = why,
            }
        }
        if self.ai_console.dirty {
            let console = &mut self.ai_console;
            console.save(&mut self.store);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_console_tab_draws() {
        let mut d = crate::drive::Driver::new("ai-deck");
        d.app.layout.tab = Some(crate::shell::Tab::Ai);
        d.frame(vec![]);
        d.app.ai_console.tab = ConsoleTab::Skills;
        d.frame(vec![]);
        d.app.ai_console.tab = ConsoleTab::Log;
        d.frame(vec![]);
        d.app.ai_console.tab = ConsoleTab::Training;
        d.frame(vec![]);
        d.app.ai_console.tab = ConsoleTab::Settings;
        d.frame(vec![]);
        assert_eq!(d.app.panics, 0);
    }

    #[test]
    fn the_same_bar_never_decides_twice() {
        let mut d = crate::drive::Driver::new("ai-deck-once");
        d.frame(vec![]);
        let snap = d.app.ai_console.snapshot(&d.app.chart).unwrap();
        if snap.timestamp == 0 {
            return;
        }
        d.app.ai_console.running = true;
        d.app.ai_console.step(&snap);
        let first = d.app.ai_console.log.decisions;
        d.app.ai_console.step(&snap);
        assert_eq!(d.app.ai_console.log.decisions, first, "one decision per bar");
    }

    #[test]
    fn console_state_survives_a_reload() {
        use opentern_ai::action::{Action, CloseReason, Side};
        use opentern_ai::paper::{Position, Trade};
        let dir = std::env::temp_dir().join(format!("opentern-console-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = opentern_core::Store::open(&dir).unwrap();
        let scripts = dir.join("scripts");
        let mut c = AiConsole::load(&store, &scripts);
        c.resources.frozen_hp = 200.0;
        c.resources.mp = 50.0;
        c.paper.balance = 1050.0;
        c.paper.peak = 1100.0;
        c.paper.position = Some(Position {
            side: Side::Short,
            qty: 0.5,
            entry: 100.0,
            leverage: 5.0,
            margin: 10.0,
            stop: 102.0,
            take_profit: 96.0,
            opened_at: 42,
        });
        c.paper.trades.push(Trade {
            side: Side::Long,
            qty: 1.0,
            entry: 90.0,
            exit: 91.0,
            pnl: 1.0,
            fees: 0.1,
            reason: CloseReason::TakeProfit,
            opened_at: 1,
            closed_at: 2,
        });
        c.paper.wins = 1;
        c.last_action = Some(Action {
            direction: 0.8,
            position: 0.2,
            leverage: 0.5,
            stop: 0.1,
            take_profit: 0.2,
        });
        c.last_bar = 123;
        c.chart_label = "BTCUSDT · 5m".into();
        c.model_version = 4;
        c.exp = 150;
        c.level = 2;
        c.agent_skills = "my brief".into();
        c.save(&mut store);
        let reloaded = AiConsole::load(&store, &scripts);
        assert_eq!(reloaded.resources.frozen_hp, 200.0);
        assert_eq!(reloaded.resources.mp, 50.0);
        assert_eq!(reloaded.paper.balance, 1050.0);
        let p = reloaded.paper.position.expect("position restored");
        assert_eq!(p.side, Side::Short);
        assert_eq!(p.opened_at, 42);
        assert_eq!(reloaded.paper.trades.len(), 1);
        assert_eq!(reloaded.last_action.unwrap().direction, 0.8);
        assert_eq!(reloaded.last_bar, 123);
        assert_eq!(reloaded.model_version, 4);
        assert_eq!(reloaded.exp, 150);
        assert_eq!(reloaded.agent_skills, "my brief");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn each_symbol_keeps_its_own_model_ledger_and_inputs() {
        let dir = std::env::temp_dir().join(format!("opentern-symbol-store-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let mut store = opentern_core::Store::open(&dir).unwrap();
        let scripts = dir.join("scripts");
        let mut c = AiConsole::load(&store, &scripts);
        c.switch_symbol("BTCUSDT");
        c.resources.frozen_hp = 100.0;
        c.exp = 42;
        c.level = 2;
        c.setup.timeframe = Some(opentern_core::Timeframe::new(1, opentern_core::Unit::Hour));
        c.paper.balance = 1200.0;
        c.save(&mut store);
        c.switch_symbol("ETHUSDT");
        assert_eq!(c.exp, 0, "another symbol starts with its own model");
        assert_eq!(c.paper.balance, 1000.0, "and its own paper account");
        c.exp = 7;
        c.save(&mut store);
        // A reload keeps each symbol's slot, and switching back restores it.
        let mut restored = AiConsole::load(&store, &scripts);
        restored.switch_symbol("ETHUSDT");
        assert_eq!(restored.exp, 7);
        restored.switch_symbol("BTCUSDT");
        assert_eq!(restored.exp, 42);
        assert_eq!(restored.resources.frozen_hp, 100.0);
        assert_eq!(restored.paper.balance, 1200.0);
        assert_eq!(
            restored.setup.timeframe,
            Some(opentern_core::Timeframe::new(1, opentern_core::Unit::Hour))
        );
        assert_ne!(
            restored.model_path,
            restored.models_dir.join("ETHUSDT.bin").with_extension("tmp")
        );
        assert!(restored.models_dir.join("BTCUSDT.bin").exists() || restored.model_path.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_energy_blocks_a_new_position() {
        let mut d = crate::drive::Driver::new("ai-deck-mp");
        d.frame(vec![]);
        let snap = d.app.ai_console.snapshot(&d.app.chart).unwrap();
        if snap.timestamp == 0 {
            return;
        }
        let c = &mut d.app.ai_console;
        c.running = true;
        c.resources.mp = 0.0;
        c.resources.frozen_hp = 0.0;
        c.gate.limits.action.direction_threshold = -1.0;
        c.step(&snap);
        assert!(c.paper.position.is_none(), "MP 0 must not open");
    }
}
