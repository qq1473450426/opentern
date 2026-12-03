//! The bottom AI Command Deck: life/energy, skills, decision log, training and
//! resource settings, in the app's existing bottom panel.

use egui::{Align, Layout, RichText, Ui};

use crate::app::App;
use crate::i18n::{tr, trf};
use crate::icons::ph;
use crate::theme::{self, Theme};
use crate::widgets::{self, Kind};

use super::decision::{LogKind, Outcome};
use super::{AiConsole, ConsoleTab};

impl App {
    pub(crate) fn ai_console_tab(&mut self, ui: &mut Ui, t: &Theme) {
        let chart_symbol = self.chart.symbol.id.clone();
        let chart_tf = self.chart.tf.label();
        let c = &mut self.ai_console;
        let symbol = if c.symbol.is_empty() {
            chart_symbol
        } else {
            c.symbol.clone()
        };
        let timeframe = c.setup.timeframe.map_or(chart_tf, |tf| tf.label());
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("AI Command Deck")).font(theme::semibold(14.0)));
            ui.add_space(6.0);
            ui.label(
                RichText::new(format!("{symbol} · {timeframe}"))
                    .font(theme::regular(12.0))
                    .color(t.text2),
            );
            ui.add_space(8.0);
            let (dot, color) = if c.running { ("●", t.pos) } else { ("○", t.text3) };
            ui.label(RichText::new(dot).color(color));
            ui.label(
                RichText::new(if c.running { tr("Online") } else { tr("Paused") })
                    .font(theme::medium(11.0))
                    .color(t.text2),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (icon, label) = if c.running {
                    (ph::PAUSE, tr("Pause AI"))
                } else {
                    (ph::PLAY, tr("Start AI"))
                };
                if widgets::button(ui, Kind::Primary, true, Some(icon), label).clicked() {
                    c.running = !c.running;
                    if c.running {
                        c.last_bar = 0;
                        c.status = tr("Waiting for a closed bar").to_string();
                    }
                    c.dirty = true;
                }
                if widgets::tool_button(ui, t, ph::ARROWS_CLOCKWISE, tr("Reset account"), false, 24.0).clicked() {
                    c.reset_account();
                }
            });
        });
        ui.add_space(4.0);
        let room = ui.available_width();
        widgets::tab_scroll(ui, "ai-console-tabs", c.tab, room, |ui, _| {
            ui.horizontal(|ui| {
                for tab in ConsoleTab::ALL {
                    // Keep the console's strip short in every language (long
                    // translated tabs used to run past a narrow panel).
                    let title = match tab {
                        ConsoleTab::Deck => "Deck",
                        ConsoleTab::Skills => "Inputs",
                        ConsoleTab::Log => "Log",
                        ConsoleTab::Training => "Train",
                        ConsoleTab::Settings => "Setup",
                    };
                    if crate::shell::small_button(ui, t, title, c.tab == tab).clicked() {
                        c.tab = tab;
                        c.dirty = true;
                    }
                }
            });
        });

        ui.add_space(6.0);
        egui::ScrollArea::vertical()
            .id_salt("ai-command-deck")
            .auto_shrink([false, false])
            .show(ui, |ui| match c.tab {
                ConsoleTab::Deck => deck(ui, t, c),
                ConsoleTab::Skills => skills(ui, t, c),
                ConsoleTab::Log => log(ui, t, c),
                ConsoleTab::Training => training(ui, t, c),
                ConsoleTab::Settings => settings(ui, t, c),
            });
        if c.dirty {
            let console = &mut self.ai_console;
            console.save(&mut self.store);
        }
    }
}

fn bar(ui: &mut Ui, t: &Theme, label: &str, value: f32, max: f32, color: egui::Color32, suffix: &str) {
    let frac = if max > 0.0 { (value / max).clamp(0.0, 1.0) } else { 0.0 };
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).font(theme::medium(11.0)).color(t.text3));
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            ui.label(
                RichText::new(format!("{:.0} / {:.0} {suffix}", value, max))
                    .font(theme::medium(12.0))
                    .color(t.text),
            );
        });
    });
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 8.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 4.0, t.elevated);
    let fill = egui::Rect::from_min_size(rect.min, egui::vec2(rect.width() * frac, rect.height()));
    ui.painter().rect_filled(fill, 4.0, color);
}

fn deck(ui: &mut Ui, t: &Theme, c: &mut AiConsole) {
    let price = c
        .paper
        .position
        .as_ref()
        .map_or(c.resources.cfg.initial_hp, |p| p.entry);
    let equity = c.paper.equity(price);
    let available = c.resources.available_hp(equity);
    ui.columns(2, |cols| {
        let ui = &mut cols[0];
        ui.label(
            RichText::new(tr("Trading life"))
                .font(theme::semibold(12.0))
                .color(t.text3),
        );
        bar(
            ui,
            t,
            tr("HP"),
            available as f32,
            c.resources.cfg.initial_hp as f32,
            t.pos,
            "USDT",
        );
        ui.label(
            RichText::new(trf!(
                "Frozen {:.0} · exchange {:.0} HP = 1 MP",
                c.resources.frozen_hp,
                c.resources.mp_price()
            ))
            .font(theme::regular(11.0))
            .color(t.text3),
        );
        ui.add_space(6.0);
        bar(
            ui,
            t,
            tr("MP"),
            c.resources.mp as f32,
            c.resources.cfg.mp_max as f32,
            t.accent,
            "",
        );
        ui.label(
            RichText::new(trf!("Each opening costs {:.0} MP", c.resources.cfg.mp_cost))
                .font(theme::regular(11.0))
                .color(t.text3),
        );
        ui.add_space(8.0);
        ui.horizontal(|ui| {
            widgets::number(
                ui,
                egui::Id::new("ai-exchange-hp"),
                &mut c.exchange_hp,
                10.0,
                1.0,
                c.resources.cfg.freeze_cap.max(1.0),
                0,
            );
            if widgets::button(ui, Kind::Secondary, true, None, tr("Freeze HP")).clicked() {
                match c.exchange(c.exchange_hp) {
                    Ok(()) => {}
                    Err(e) => c.status = format!("{e:?}"),
                }
            }
        });
        ui.label(
            RichText::new(trf!("+{:.0} MP", (c.exchange_hp / c.resources.mp_price()).floor()))
                .font(theme::regular(11.0))
                .color(t.text3),
        );
        ui.add_space(8.0);
        ui.label(
            RichText::new(trf!("Level {} · {} EXP", c.level, c.exp))
                .font(theme::medium(12.0))
                .color(t.text),
        );

        let ui = &mut cols[1];
        ui.label(
            RichText::new(tr("Last decision"))
                .font(theme::semibold(12.0))
                .color(t.text3),
        );
        match &c.last_decision {
            None => {
                ui.label(
                    RichText::new(tr("Waiting for a closed bar"))
                        .font(theme::regular(12.0))
                        .color(t.text3),
                );
            }
            Some(d) => {
                let color = if d.action == "LONG" {
                    t.pos
                } else if d.action == "SHORT" {
                    t.neg
                } else {
                    t.text2
                };
                ui.horizontal(|ui| {
                    ui.label(RichText::new(&d.action).font(theme::semibold(18.0)).color(color));
                    ui.label(
                        RichText::new(format!("{:.0}%", d.confidence * 100.0))
                            .font(theme::regular(11.0))
                            .color(t.text3),
                    );
                });
                ui.label(RichText::new(&d.risk).font(theme::regular(11.0)).color(t.text2));
                if let Some(r) = &d.reject_reason {
                    ui.label(RichText::new(r).font(theme::regular(11.0)).color(t.warn));
                }
                ui.label(
                    RichText::new(trf!("Equity {:.2} · reward {:+.3}", d.equity, d.reward))
                        .font(theme::regular(11.0))
                        .color(t.text2),
                );
            }
        }
        ui.add_space(8.0);
        ui.label(RichText::new(tr("Account")).font(theme::semibold(12.0)).color(t.text3));
        ui.label(
            RichText::new(trf!("Equity {:.2} USDT", equity))
                .font(theme::medium(14.0))
                .color(t.text),
        );
        if let Some(p) = &c.paper.position {
            let side = if p.side == opentern_ai::action::Side::Long {
                tr("Long")
            } else {
                tr("Short")
            };
            ui.label(
                RichText::new(trf!("{} · {:.4} @ {:.2}", side, p.qty, p.entry))
                    .font(theme::regular(12.0))
                    .color(t.text2),
            );
        } else {
            ui.label(RichText::new(tr("Flat")).font(theme::regular(12.0)).color(t.text3));
        }
        if !c.status.is_empty() {
            ui.add_space(6.0);
            ui.label(RichText::new(&c.status).font(theme::regular(11.0)).color(t.text3));
        }
    });
}

fn skills(ui: &mut Ui, t: &Theme, c: &mut AiConsole) {
    ui.label(RichText::new(tr("Inputs")).font(theme::semibold(12.0)).color(t.text3));
    ui.horizontal(|ui| {
        ui.label(RichText::new(tr("Timeframe")).font(theme::regular(12.0)).color(t.text))
            .on_hover_text(tr("The console resamples the chart's bars to this timeframe. Chart = follow the chart. A lower timeframe than the chart's cannot be built from it."));
        let shown = c
            .setup
            .timeframe
            .map_or_else(|| tr("Chart").to_string(), |tf| tf.label().to_string());
        widgets::combo(("ai-console-tf", &c.symbol))
            .width(110.0)
            .selected_text(shown)
            .show_ui(ui, |ui| {
                if widgets::option(ui, c.setup.timeframe.is_none(), tr("Chart")).clicked() {
                    c.setup.timeframe = None;
                    c.dirty = true;
                    ui.close();
                }
                for tf in opentern_core::Timeframe::STANDARD {
                    if widgets::option(ui, c.setup.timeframe == Some(*tf), tf.label()).clicked() {
                        c.setup.timeframe = Some(*tf);
                        c.dirty = true;
                        ui.close();
                    }
                }
            });
    });
    ui.label(
        RichText::new(tr("Only this timeframe's bars and the indicators below are fed to the model; the chart's own studies are ignored."))
            .font(theme::regular(10.0))
            .color(t.text3),
    );
    ui.add_space(6.0);
    ui.label(RichText::new(tr("Indicators")).font(theme::regular(12.0)).color(t.text))
        .on_hover_text(tr("Values are computed by the console from OHLCV, not read from the chart. At most 16 plots are used; a note is guidance and is written into the decision trace."));
    let mut slots = 0;
    for kind in super::features::Kind::ALL {
        let Some(choice) = c.setup.choice_mut(kind) else {
            continue;
        };
        ui.horizontal(|ui| {
            let mut on = choice.on;
            if widgets::checkbox(ui, &mut on, "").changed() {
                choice.on = on;
                c.dirty = true;
            }
            ui.label(RichText::new(kind.name()).font(theme::regular(12.0)).color(t.text))
                .on_hover_text(kind.note());
            ui.label(
                RichText::new(trf!("{} plot(s)", kind.plots()))
                    .font(theme::regular(9.0))
                    .color(t.text3),
            );
            if on {
                slots += kind.plots();
            }
        });
        if choice.on {
            let r = ui.add(
                egui::TextEdit::singleline(&mut choice.note)
                    .desired_width(f32::INFINITY)
                    .hint_text(tr("How the model should read this indicator")),
            );
            if r.changed() {
                c.dirty = true;
            }
        }
    }
    ui.label(
        RichText::new(trf!(
            "{} of 16 plots used. The note is kept with the setup and the symbol's model.",
            slots.min(16)
        ))
        .font(theme::regular(10.0))
        .color(t.text3),
    );
    ui.add_space(8.0);
    ui.label(
        RichText::new(tr("Agent skills"))
            .font(theme::semibold(12.0))
            .color(t.text3),
    );
    let editor = ui.add(
        egui::TextEdit::multiline(&mut c.agent_skills)
            .desired_rows(4)
            .desired_width(f32::INFINITY)
            .hint_text(tr("Describe how the agent should use the indicators")),
    );
    if editor.changed() {
        c.dirty = true;
    }
}

fn log(ui: &mut Ui, t: &Theme, c: &mut AiConsole) {
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(trf!(
                "{} decisions · {} opens · {} holds · {} rejected",
                c.log.decisions,
                c.log.opens,
                c.log.holds,
                c.log.rejects
            ))
            .font(theme::medium(11.0))
            .color(t.text2),
        );
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            if widgets::button(ui, Kind::Secondary, true, Some(ph::EXPORT), tr("Export")).clicked() {
                match c.export_log() {
                    Ok(n) => c.status = trf!("Exported {} records", n),
                    Err(e) => c.status = trf!("Couldn't export: {e}"),
                }
            }
            if widgets::tool_button(ui, t, ph::TRASH, tr("Clear log"), false, 22.0).clicked() {
                c.clear_log();
            }
        });
    });
    ui.horizontal(|ui| {
        for filter in super::decision::LogFilter::ALL {
            let label = match filter {
                super::decision::LogFilter::All => tr("Decisions"),
                super::decision::LogFilter::Open => tr("Opened"),
                super::decision::LogFilter::Hold => tr("Held"),
                super::decision::LogFilter::Reject => tr("Rejected"),
            };
            if crate::shell::small_button(ui, t, label, c.log_filter == filter).clicked() {
                c.log_filter = filter;
                c.dirty = true;
            }
        }
    });
    ui.add_space(4.0);
    // Group the flat trace by bar (one decision) and show the outcome first.
    let mut groups: std::collections::BTreeMap<i64, Vec<&super::decision::DecisionRecord>> =
        std::collections::BTreeMap::new();
    for r in &c.log.records {
        groups.entry(r.bar_time).or_default().push(r);
    }
    let mut shown = 0;
    for recs in groups.values().rev() {
        let exec = recs.iter().find(|r| r.kind == LogKind::Exec);
        let outcome = exec.map_or(Outcome::Decision, |r| r.outcome);
        if !c.log_filter.accepts(outcome) {
            continue;
        }
        if shown >= 80 {
            break;
        }
        shown += 1;
        let exec = exec.copied();
        let action = exec.map_or("—", |r| r.action.as_str());
        let (label, color) = match outcome {
            Outcome::Open => ("OPEN", t.pos),
            Outcome::Close => ("CLOSE", t.text2),
            Outcome::Reject => ("REJECT", t.neg),
            Outcome::Hold => ("HOLD", t.text3),
            Outcome::Decision => ("DECISION", t.accent),
        };
        let time = time_label(exec.map_or(recs[0].at_ms, |r| r.at_ms));
        ui.horizontal(|ui| {
            ui.label(RichText::new(time).font(theme::regular(10.0)).color(t.text3));
            ui.label(RichText::new(label).font(theme::semibold(10.0)).color(color));
            ui.label(RichText::new(action).font(theme::medium(12.0)).color(color));
            if let Some(exec) = exec {
                if let Some(reason) = &exec.reject_reason {
                    ui.label(RichText::new(reason).font(theme::regular(10.0)).color(t.neg));
                } else if !exec.risk.is_empty() {
                    ui.label(RichText::new(&exec.risk).font(theme::regular(10.0)).color(t.text3));
                }
            }
        });
        for r in recs.iter().filter(|r| r.kind != LogKind::Exec).take(6) {
            ui.horizontal(|ui| {
                ui.add_space(12.0);
                ui.label(RichText::new(r.kind.label()).font(theme::regular(9.0)).color(t.text3));
                ui.label(RichText::new(&r.message).font(theme::regular(10.0)).color(t.text2));
                if !r.detail.is_empty() {
                    ui.label(RichText::new(&r.detail).font(theme::regular(9.0)).color(t.text3));
                }
            });
        }
    }
    if shown == 0 {
        ui.label(
            RichText::new(tr("No decisions yet"))
                .font(theme::regular(11.0))
                .color(t.text3),
        );
    }
}

fn time_label(ms: i64) -> String {
    jiff::Timestamp::from_millisecond(ms)
        .map(|ts| {
            ts.to_zoned(jiff::tz::TimeZone::system())
                .strftime("%m-%d %H:%M:%S")
                .to_string()
        })
        .unwrap_or_default()
}
fn training(ui: &mut Ui, t: &Theme, c: &mut AiConsole) {
    let updates = c.trainer.as_ref().map_or(0, |t| t.updates);
    ui.horizontal(|ui| {
        stat(ui, t, tr("Replay"), format!("{}", c.learner.replay.len()));
        ui.add_space(12.0);
        stat(ui, t, tr("Updates"), format!("{updates}"));
        ui.add_space(12.0);
        stat(ui, t, tr("Level"), format!("{}", c.level));
        ui.add_space(12.0);
        stat(ui, t, tr("Model"), format!("v{}", c.model_version));
    });
    if c.live_loss.is_finite() || c.candidate_loss.is_finite() {
        let live = if c.live_loss.is_finite() { c.live_loss } else { 0.0 };
        let cand = if c.candidate_loss.is_finite() {
            c.candidate_loss
        } else {
            0.0
        };
        ui.label(
            RichText::new(trf!("Live loss {:.4} · candidate {:.4}", live, cand))
                .font(theme::regular(11.0))
                .color(t.text2),
        );
    }
    if let Some(s) = &c.last_train {
        ui.label(
            RichText::new(trf!(
                "Critic {:.4} · actor {:.4} · alpha {:.3}",
                s.critic_loss,
                s.actor_loss,
                s.alpha
            ))
            .font(theme::regular(11.0))
            .color(t.text2),
        );
    }
    if c.training {
        ui.label(
            RichText::new(tr("Training in the background"))
                .font(theme::regular(11.0))
                .color(t.text3),
        );
    }
    ui.add_space(6.0);
    let mut auto = c.auto_train;
    if widgets::checkbox(ui, &mut auto, tr("Learn while trading")).changed() {
        c.auto_train = auto;
        c.dirty = true;
    }
    ui.horizontal(|ui| {
        if widgets::button(ui, Kind::Primary, !c.training, Some(ph::PLAY), tr("Train now")).clicked() && !c.train_now()
        {
            c.status = tr("Waiting for a batch").into();
        }
        if widgets::button(ui, Kind::Secondary, true, Some(ph::FLOPPY_DISK), tr("Save model")).clicked() {
            c.save_model();
            c.status = tr("Model saved").into();
        }
        if widgets::button(ui, Kind::Secondary, true, Some(ph::TRASH), tr("Clear replay")).clicked() {
            c.clear_replay_data();
            c.status = tr("Replay cleared").into();
        }
    });
    ui.add_space(6.0);
    ui.label(
        RichText::new(tr("Training runs a candidate on a background thread; it replaces the live model only when its validation loss is lower."))
            .font(theme::regular(11.0))
            .color(t.text3),
    );
}
fn stat(ui: &mut Ui, t: &Theme, label: &str, value: String) {
    ui.vertical(|ui| {
        ui.label(RichText::new(label).font(theme::regular(10.0)).color(t.text3));
        ui.label(RichText::new(value).font(theme::semibold(14.0)).color(t.text));
    });
}

fn settings(ui: &mut Ui, t: &Theme, c: &mut AiConsole) {
    ui.label(
        RichText::new(trf!(
            "{} has its own model, paper account, HP/MP and log. Switch the chart's symbol to train another.",
            if c.symbol.is_empty() {
                "This symbol"
            } else {
                c.symbol.as_str()
            }
        ))
        .font(theme::regular(11.0))
        .color(t.text3),
    );
    ui.add_space(6.0);
    ui.label(RichText::new(tr("Resources")).font(theme::medium(12.0)).color(t.text3));
    let mut initial = c.resources.cfg.initial_hp;
    if num_row(
        ui,
        t,
        "Initial HP",
        "Starting account life. The paper balance and the HP bar start here; reset the account to apply a change.",
        egui::Id::new("ai-initial-hp"),
        &mut initial,
        10.0,
        10.0,
        10_000_000.0,
        0,
    ) {
        c.resources.cfg.initial_hp = initial;
        c.paper_cfg.initial_balance = initial;
        c.dirty = true;
    }
    let mut frozen_cap = c.resources.cfg.freeze_cap;
    if num_row(
        ui,
        t,
        "Freeze cap",
        "The most HP this symbol may ever lock for MP. 0 disables exchanging.",
        egui::Id::new("ai-freeze-cap"),
        &mut frozen_cap,
        10.0,
        0.0,
        100_000.0,
        0,
    ) {
        c.resources.cfg.freeze_cap = frozen_cap;
        c.dirty = true;
    }
    let mut ratio = c.resources.cfg.exchange_ratio;
    if num_row(
        ui,
        t,
        "HP per MP",
        "HP locked for one MP. 10 means every 10 HP buys one opening slot.",
        egui::Id::new("ai-ratio"),
        &mut ratio,
        1.0,
        1.0,
        100.0,
        1,
    ) {
        c.resources.cfg.exchange_ratio = ratio;
        c.dirty = true;
    }
    let mut mp_max = c.resources.cfg.mp_max;
    if num_row(
        ui,
        t,
        "MP cap",
        "The most opening slots this symbol can hold. MP is not restored by a loss.",
        egui::Id::new("ai-mp-max"),
        &mut mp_max,
        5.0,
        1.0,
        10_000.0,
        0,
    ) {
        c.resources.cfg.mp_max = mp_max;
        c.dirty = true;
    }
    let mut cost = c.resources.cfg.mp_cost;
    if num_row(
        ui,
        t,
        "MP per opening",
        "MP spent only when a new opening fills. Closing, stops and cancels cost no MP.",
        egui::Id::new("ai-mp-cost"),
        &mut cost,
        1.0,
        0.0,
        100.0,
        0,
    ) {
        c.resources.cfg.mp_cost = cost;
        c.dirty = true;
    }
    let mut auto_below = c.resources.cfg.auto_exchange_below;
    if num_row(
        ui,
        t,
        "Auto-exchange below",
        "Freeze HP to refill MP on its own when MP falls below this. 0 turns auto-exchange off.",
        egui::Id::new("ai-auto-below"),
        &mut auto_below,
        1.0,
        0.0,
        1_000.0,
        0,
    ) {
        c.resources.cfg.auto_exchange_below = auto_below;
        c.dirty = true;
    }
    let mut reserve = c.resources.cfg.hp_min_reserve;
    if num_row(
        ui,
        t,
        "HP reserve",
        "HP that must stay available after an exchange; it cannot be frozen.",
        egui::Id::new("ai-reserve"),
        &mut reserve,
        10.0,
        0.0,
        100_000.0,
        0,
    ) {
        c.resources.cfg.hp_min_reserve = reserve;
        c.dirty = true;
    }
    ui.add_space(6.0);

    ui.label(RichText::new(tr("Risk")).font(theme::medium(12.0)).color(t.text3));
    let mut max_dd = c.gate.limits.max_drawdown as f64;
    if num_row(
        ui,
        t,
        "Max drawdown",
        "A new opening is refused after the paper account has fallen this far from its peak.",
        egui::Id::new("ai-max-dd"),
        &mut max_dd,
        0.01,
        0.05,
        0.9,
        2,
    ) {
        c.gate.limits.max_drawdown = max_dd as f32;
        c.dirty = true;
    }
    let mut max_lev = c.gate.limits.max_leverage as f64;
    if num_row(
        ui,
        t,
        "Max leverage",
        "The most leverage the SAC action may ask for; the risk guard also keeps the stop inside the liquidation distance.",
        egui::Id::new("ai-max-lev"),
        &mut max_lev,
        1.0,
        1.0,
        50.0,
        0,
    ) {
        c.gate.limits.max_leverage = max_lev as f32;
        c.gate.limits.action.max_leverage = max_lev as f32;
        c.dirty = true;
    }
    ui.add_space(6.0);

    ui.label(
        RichText::new(tr("Paper fills"))
            .font(theme::medium(12.0))
            .color(t.text3),
    );
    let mut fee = c.paper_cfg.fee_rate;
    if num_row(
        ui,
        t,
        "Fee",
        "Fee rate on each fill, as a fraction of notional (0.0005 = 5 bps).",
        egui::Id::new("ai-fee"),
        &mut fee,
        0.0001,
        0.0,
        0.05,
        4,
    ) {
        c.paper_cfg.fee_rate = fee;
        c.dirty = true;
    }
    let mut slip = c.paper_cfg.slippage;
    if num_row(
        ui,
        t,
        "Slippage",
        "Price penalty on each fill, as a fraction (0.0002 = 2 bps).",
        egui::Id::new("ai-slip"),
        &mut slip,
        0.0001,
        0.0,
        0.05,
        4,
    ) {
        c.paper_cfg.slippage = slip;
        c.dirty = true;
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new(tr("HP is the account equity minus frozen HP. MP only falls when an opening fills; losses never restore MP. Exchanging does not move money, it only locks HP."))
            .font(theme::regular(11.0))
            .color(t.text3),
    );
}

#[allow(clippy::too_many_arguments)]
fn num_row(
    ui: &mut Ui,
    t: &Theme,
    label: &str,
    help: &str,
    id: egui::Id,
    value: &mut f64,
    step: f64,
    min: f64,
    max: f64,
    decimals: usize,
) -> bool {
    let mut changed = false;
    ui.horizontal(|ui| {
        ui.label(RichText::new(label).font(theme::regular(12.0)).color(t.text))
            .on_hover_text(help);
        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
            changed = widgets::number(ui, id, value, step, min, max, decimals);
        });
    });
    ui.label(RichText::new(help).font(theme::regular(9.5)).color(t.text3));
    changed
}
