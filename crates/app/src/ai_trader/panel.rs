//! The AI Trader widget: account, decision, chart bindings, trades, learning
//! and settings, in the right-hand widget panel.

use egui::{Align, Layout, RichText, Ui};

use crate::app::App;
use crate::i18n::{tr, trf};
use crate::icons::ph;
use crate::theme::{self, Theme};
use crate::widgets::{self, Kind};

use super::{AiTrader, Tab};

impl App {
    pub(crate) fn ai_trader_widget(&mut self, ui: &mut Ui, t: &Theme) {
        let labels: Vec<String> = {
            let n = self.slots.len().max(1);
            (0..n)
                .map(|i| {
                    self.with_slot(i, |a| format!("{} · {}", a.chart.symbol.id, a.chart.tf.label()))
                        .unwrap_or_default()
                })
                .collect()
        };
        let ai = &mut self.ai;
        ui.horizontal(|ui| {
            ui.label(RichText::new(tr("AI Trader")).font(theme::semibold(14.0)));
            ui.add_space(4.0);
            ui.label(RichText::new("PAPER").font(theme::medium(11.0)).color(t.text2));
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let (icon, label) = if ai.running {
                    (ph::STOP, tr("Stop"))
                } else {
                    (ph::PLAY, tr("Start"))
                };
                if widgets::button(ui, Kind::Primary, true, Some(icon), label).clicked() {
                    ai.running = !ai.running;
                    if ai.running {
                        ai.status = tr("Waiting for a closed bar").to_string();
                    }
                    ai.dirty = true;
                    if !ai.running {
                        ai.save_model();
                    }
                }
            });
        });
        ui.add_space(4.0);
        ui.horizontal(|ui| {
            if labels.len() > 1
                && widgets::tool_button(ui, t, ph::CARET_LEFT, tr("Previous chart"), false, 22.0).clicked()
            {
                ai.chart_slot = (ai.chart_slot + labels.len() - 1) % labels.len();
                ai.last_bar = 0;
                ai.last_seen = 0;
                ai.dirty = true;
            }
            let name = labels.get(ai.chart_slot).cloned().unwrap_or_default();
            ui.label(RichText::new(name).font(theme::regular(12.0)).color(t.text2));
            if labels.len() > 1 && widgets::tool_button(ui, t, ph::CARET_RIGHT, tr("Next chart"), false, 22.0).clicked()
            {
                ai.chart_slot = (ai.chart_slot + 1) % labels.len();
                ai.last_bar = 0;
                ai.last_seen = 0;
                ai.dirty = true;
            }
        });
        ui.add_space(6.0);
        ui.horizontal_wrapped(|ui| {
            for tab in Tab::ALL {
                let label = match tab {
                    Tab::Overview => tr("Overview"),
                    Tab::Decision => tr("Decision"),
                    Tab::Charts => tr("Charts"),
                    Tab::Trades => tr("Trades"),
                    Tab::Learning => tr("Learning"),
                    Tab::Settings => tr("Settings"),
                };
                if widgets::option(ui, ai.tab == tab, label).clicked() {
                    ai.tab = tab;
                    ai.dirty = true;
                }
            }
        });
        ui.add_space(8.0);
        egui::ScrollArea::vertical()
            .id_salt("ai-trader")
            .auto_shrink([false, false])
            .show(ui, |ui| match ai.tab {
                Tab::Overview => overview(ui, t, ai),
                Tab::Decision => decision(ui, t, ai),
                Tab::Charts => charts(ui, t, ai, &labels),
                Tab::Trades => trades(ui, t, ai),
                Tab::Learning => learning(ui, t, ai),
                Tab::Settings => settings(ui, t, ai),
            });
        if ai.dirty {
            ai.save(&mut self.store);
            ai.dirty = false;
        }
    }
}

fn stat(ui: &mut Ui, t: &Theme, label: &str, value: String) {
    ui.label(RichText::new(label).font(theme::regular(12.0)).color(t.text3));
    ui.label(RichText::new(value).font(theme::semibold(16.0)).color(t.text));
    ui.add_space(4.0);
}

fn side_text(ai: &AiTrader, t: &Theme) -> (String, egui::Color32, &'static str) {
    match ai.last_decision.as_ref().and_then(|d| d.side) {
        Some(super::Side::Long) => (tr("LONG").to_string(), t.pos, ph::TREND_UP),
        Some(super::Side::Short) => (tr("SHORT").to_string(), t.neg, ph::TREND_DOWN),
        None => (tr("HOLD").to_string(), t.text2, ph::MINUS),
    }
}

/// The account's equity after each decision, with the initial balance as a
/// baseline. Small, plain, no axes: the shape is what matters.
fn equity_curve(ui: &mut Ui, t: &Theme, ai: &AiTrader) {
    let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 90.0), egui::Sense::hover());
    ui.painter().rect_filled(rect, 6.0, t.card);
    let vals = &ai.equity_curve;
    if vals.len() < 2 {
        ui.painter().text(
            rect.center(),
            egui::Align2::CENTER_CENTER,
            tr("The equity curve starts with the first decision"),
            theme::regular(11.0),
            t.text3,
        );
        return;
    }
    let initial = ai.paper_cfg.initial_balance as f32;
    let mut lo = vals.iter().copied().fold(f32::INFINITY, f32::min).min(initial);
    let mut hi = vals.iter().copied().fold(f32::NEG_INFINITY, f32::max).max(initial);
    if hi - lo < 1e-6 {
        lo -= 1.0;
        hi += 1.0;
    }
    let pad = (hi - lo) * 0.08;
    let (lo, hi) = (lo - pad, hi + pad);
    let r = rect.shrink2(egui::vec2(6.0, 8.0));
    let x = |i: usize| r.left() + r.width() * i as f32 / (vals.len() - 1).max(1) as f32;
    let y = |v: f32| r.bottom() - r.height() * ((v - lo) / (hi - lo)).clamp(0.0, 1.0);
    let base = y(initial);
    let dash = egui::Stroke::new(1.0, t.text3.gamma_multiply(0.6));
    let mut px = r.left();
    while px < r.right() {
        ui.painter().line_segment(
            [egui::pos2(px, base), egui::pos2((px + 5.0).min(r.right()), base)],
            dash,
        );
        px += 10.0;
    }
    let points: Vec<egui::Pos2> = vals.iter().enumerate().map(|(i, v)| egui::pos2(x(i), y(*v))).collect();
    ui.painter()
        .add(egui::Shape::line(points, egui::Stroke::new(1.5, t.accent)));
    let last = *vals.last().unwrap();
    let pnl = last - initial;
    let color = if pnl >= 0.0 { t.pos } else { t.neg };
    ui.painter().text(
        egui::pos2(r.right(), r.top() + 8.0),
        egui::Align2::RIGHT_TOP,
        format!("{:+.2}", pnl),
        theme::semibold(12.0),
        color,
    );
}

fn overview(ui: &mut Ui, t: &Theme, ai: &AiTrader) {
    let equity = ai.paper.balance;
    let pnl = equity - ai.paper_cfg.initial_balance;
    let pnl_color = if pnl >= 0.0 { t.pos } else { t.neg };
    stat(ui, t, tr("Account equity"), format!("${equity:.2}"));
    ui.label(
        RichText::new(if pnl >= 0.0 {
            format!("+${pnl:.2}")
        } else {
            format!("-${:.2}", -pnl)
        })
        .font(theme::semibold(15.0))
        .color(pnl_color),
    );
    ui.add_space(10.0);
    let (side, color, icon) = side_text(ai, t);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon).color(color));
        ui.label(RichText::new(side).font(theme::semibold(20.0)).color(color));
    });
    if let Some(d) = &ai.last_decision {
        ui.label(
            RichText::new(trf!(
                "Margin {}% · {}x · SL {}% · TP {}%",
                (d.margin * 100.0).round(),
                d.leverage,
                (d.stop * 100.0).round(),
                (d.take_profit * 100.0).round()
            ))
            .font(theme::regular(12.0))
            .color(t.text2),
        );
    }
    ui.add_space(10.0);
    ui.label(
        RichText::new(trf!(
            "Trades {} · wins {} · losses {}",
            ai.paper.trades.len(),
            ai.paper.wins,
            ai.paper.losses
        ))
        .font(theme::regular(12.0))
        .color(t.text2),
    );
    ui.add_space(8.0);
    if let Some(p) = &ai.pending_limit {
        ui.label(
            RichText::new(trf!("Limit order at {:.2}", p.price))
                .font(theme::regular(12.0))
                .color(t.text2),
        );
    }
    ui.add_space(8.0);
    equity_curve(ui, t, ai);
    if !ai.status.is_empty() {
        ui.add_space(8.0);
        ui.label(RichText::new(&ai.status).font(theme::regular(12.0)).color(t.text3));
    }
}

fn decision(ui: &mut Ui, t: &Theme, ai: &AiTrader) {
    match &ai.last_decision {
        None => crate::widgets::empty_state(ui, t, ph::ROBOT, tr("No decision yet")),
        Some(d) => {
            let (side, color, icon) = side_text(ai, t);
            ui.horizontal(|ui| {
                ui.label(RichText::new(icon).color(color));
                ui.label(RichText::new(side).font(theme::semibold(20.0)).color(color));
            });
            if let Some(p) = &ai.pending_limit {
                ui.label(
                    RichText::new(trf!("Limit order waiting at {:.2}", p.price))
                        .font(theme::regular(12.0))
                        .color(t.text2),
                );
            }
            ui.add_space(8.0);
            let bars = [
                (tr("Direction"), d.action[0]),
                (tr("Position"), d.action[1]),
                (tr("Leverage"), d.action[2]),
                (tr("Stop"), d.action[3]),
                (tr("Take profit"), d.action[4]),
            ];
            for (name, v) in bars {
                ui.horizontal(|ui| {
                    ui.label(RichText::new(name).font(theme::regular(12.0)).color(t.text3));
                    ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                        ui.label(
                            RichText::new(format!("{v:+.2}"))
                                .font(theme::regular(12.0))
                                .color(t.text2),
                        );
                    });
                });
                let (rect, _) = ui.allocate_exact_size(egui::vec2(ui.available_width(), 3.0), egui::Sense::hover());
                let mid = rect.center().x;
                let w = rect.width() / 2.0;
                ui.painter().rect_filled(
                    egui::Rect::from_min_max(
                        egui::pos2(mid.min(mid + v * w), rect.top()),
                        egui::pos2(mid.max(mid + v * w), rect.bottom()),
                    ),
                    2.0,
                    t.accent,
                );
                ui.painter().vline(mid, rect.y_range(), egui::Stroke::new(1.0, t.text3));
            }
            ui.add_space(8.0);
            let when = jiff::Timestamp::from_millisecond(d.time)
                .map(|ts| {
                    ts.to_zoned(jiff::tz::TimeZone::system())
                        .strftime("%m-%d %H:%M")
                        .to_string()
                })
                .unwrap_or_default();
            ui.label(RichText::new(when).font(theme::regular(11.0)).color(t.text3));
            ui.label(
                RichText::new(trf!("Equity ${:.2} · reward {:+.3}", d.equity, d.reward))
                    .font(theme::regular(12.0))
                    .color(t.text2),
            );
            if !ai.status.is_empty() {
                ui.label(RichText::new(&ai.status).font(theme::regular(12.0)).color(t.text3));
            }
        }
    }
}

fn charts(ui: &mut Ui, t: &Theme, ai: &mut AiTrader, labels: &[String]) {
    ui.label(
        RichText::new(tr("The chart this AI trader watches and trades"))
            .font(theme::medium(12.0))
            .color(t.text3),
    );
    for (i, label) in labels.iter().enumerate() {
        if widgets::option(ui, ai.chart_slot == i, label.as_str()).clicked() {
            ai.chart_slot = i;
            ai.last_bar = 0;
            ai.last_seen = 0;
            ai.dirty = true;
        }
    }
    ui.add_space(8.0);
    ui.label(
        RichText::new(tr(
            "One chart per AI trader: its bars, its studies and its signals feed the state.",
        ))
        .font(theme::regular(11.0))
        .color(t.text3),
    );
}

fn trades(ui: &mut Ui, t: &Theme, ai: &AiTrader) {
    if ai.paper.trades.is_empty() {
        crate::widgets::empty_state(ui, t, ph::LIST_BULLETS, tr("No trades yet"));
        return;
    }
    for trade in ai.paper.trades.iter().rev().take(30) {
        let color = if trade.pnl >= 0.0 { t.pos } else { t.neg };
        ui.horizontal(|ui| {
            let side = match trade.side {
                super::Side::Long => tr("Long"),
                super::Side::Short => tr("Short"),
            };
            ui.label(RichText::new(side).font(theme::medium(12.0)).color(t.text));
            ui.label(
                RichText::new(format!("{:?}", trade.reason))
                    .font(theme::regular(11.0))
                    .color(t.text3),
            );
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                ui.label(
                    RichText::new(format!("{:+.2}", trade.pnl))
                        .font(theme::medium(12.0))
                        .color(color),
                );
            });
        });
    }
}

fn learning(ui: &mut Ui, t: &Theme, ai: &mut AiTrader) {
    ui.horizontal(|ui| {
        stat(
            ui,
            t,
            tr("Replay buffer"),
            format!("{} / {}", ai.learner.replay.len(), ai.learner.replay.capacity()),
        );
        ui.add_space(12.0);
        stat(ui, t, tr("Model"), format!("v{}", ai.model_version));
    });
    let updates = ai.trainer.as_ref().map_or(0, |t| t.updates);
    stat(ui, t, tr("Updates"), format!("{updates}"));
    stat(ui, t, tr("Entropy alpha"), format!("{:.3}", ai.learner.agent.alpha()));
    if ai.live_loss.is_finite() || ai.candidate_loss.is_finite() {
        let live = if ai.live_loss.is_finite() { ai.live_loss } else { 0.0 };
        let cand = if ai.candidate_loss.is_finite() {
            ai.candidate_loss
        } else {
            0.0
        };
        ui.label(
            RichText::new(trf!("Live loss {:.4} · candidate {:.4}", live, cand))
                .font(theme::regular(12.0))
                .color(t.text2),
        );
    }
    if let Some(s) = &ai.last_stats {
        ui.label(
            RichText::new(trf!(
                "Critic loss {:.4} · actor loss {:.4}",
                s.critic_loss,
                s.actor_loss
            ))
            .font(theme::regular(12.0))
            .color(t.text2),
        );
    }
    if ai.training {
        ui.label(RichText::new(tr("Training…")).font(theme::regular(11.0)).color(t.text3));
    }
    ui.add_space(8.0);
    let mut auto = ai.auto_learn;
    if widgets::checkbox(ui, &mut auto, tr("Learn while trading")).changed() {
        ai.auto_learn = auto;
        ai.dirty = true;
    }
    ui.add_space(8.0);
    ui.horizontal_wrapped(|ui| {
        if widgets::button(ui, Kind::Secondary, true, Some(ph::FLOPPY_DISK), tr("Save model")).clicked() {
            ai.save_model();
            ai.status = tr("Model saved").to_string();
        }
        if widgets::button(ui, Kind::Secondary, true, Some(ph::TRASH), tr("Clear replay")).clicked() {
            ai.clear_replay();
        }
        if widgets::button(ui, Kind::Secondary, true, Some(ph::EXPORT), tr("Export experience")).clicked() {
            match ai.export_experience() {
                Ok(n) => ai.status = trf!("Exported {} experiences", n),
                Err(e) => ai.status = trf!("Couldn't export experience: {e}"),
            }
        }
    });
    ui.add_space(10.0);
    ui.label(
        RichText::new(tr("Training runs a batch after each closed bar, in the background; a candidate replaces the model only when its validation loss is lower."))
            .font(theme::regular(11.0))
            .color(t.text3),
    );
}

fn settings(ui: &mut Ui, t: &Theme, ai: &mut AiTrader) {
    ui.label(RichText::new(tr("Account")).font(theme::medium(12.0)).color(t.text3));
    let mut initial = ai.paper_cfg.initial_balance;
    if widgets::number(
        ui,
        egui::Id::new("ai-initial"),
        &mut initial,
        10.0,
        10.0,
        1_000_000.0,
        2,
    ) {
        ai.paper_cfg.initial_balance = initial;
        ai.dirty = true;
    }
    if widgets::button(
        ui,
        Kind::Secondary,
        true,
        Some(ph::ARROWS_CLOCKWISE),
        tr("Reset account"),
    )
    .clicked()
    {
        ai.reset_account();
    }
    ui.add_space(10.0);
    ui.label(RichText::new(tr("Costs")).font(theme::medium(12.0)).color(t.text3));
    let mut fee = ai.paper_cfg.fee_rate;
    if widgets::number(ui, egui::Id::new("ai-fee"), &mut fee, 0.0001, 0.0, 0.01, 4) {
        ai.paper_cfg.fee_rate = fee;
        ai.dirty = true;
    }
    ui.add_space(10.0);
    ui.label(RichText::new(tr("Risk")).font(theme::medium(12.0)).color(t.text3));
    let mut max_lev = ai.limits.max_leverage as f64;
    if widgets::number(ui, egui::Id::new("ai-max-lev"), &mut max_lev, 1.0, 1.0, 50.0, 0) {
        ai.limits.max_leverage = max_lev as f32;
        ai.limits.action.max_leverage = max_lev as f32;
        ai.dirty = true;
    }
    let mut max_dd = ai.limits.max_drawdown as f64;
    if widgets::number(ui, egui::Id::new("ai-max-dd"), &mut max_dd, 0.01, 0.05, 0.9, 2) {
        ai.limits.max_drawdown = max_dd as f32;
        ai.dirty = true;
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new(tr("The risk guard always caps leverage, margin and a stop-out's cost."))
            .font(theme::regular(11.0))
            .color(t.text3),
    );
    ui.add_space(10.0);
    ui.label(RichText::new(tr("Execution")).font(theme::medium(12.0)).color(t.text3));
    ui.horizontal(|ui| {
        if widgets::option(ui, ai.execution == super::ExecutionMode::BarClose, tr("At bar close")).clicked() {
            ai.execution = super::ExecutionMode::BarClose;
            ai.dirty = true;
        }
        if widgets::option(ui, ai.execution == super::ExecutionMode::Limit, tr("Limit order")).clicked() {
            ai.execution = super::ExecutionMode::Limit;
            ai.dirty = true;
        }
    });
    if ai.execution == super::ExecutionMode::Limit {
        let mut offset = ai.limit_offset as f64 * 100.0;
        if widgets::number(ui, egui::Id::new("ai-limit-offset"), &mut offset, 0.05, 0.02, 2.0, 2) {
            ai.limit_offset = (offset / 100.0) as f32;
            ai.dirty = true;
        }
        ui.label(
            RichText::new(trf!("Offset {}% below a long / above a short", offset))
                .font(theme::regular(11.0))
                .color(t.text3),
        );
        let mut expiry = ai.limit_expiry as f64;
        if widgets::number(ui, egui::Id::new("ai-limit-expiry"), &mut expiry, 1.0, 1.0, 20.0, 0) {
            ai.limit_expiry = expiry as u32;
            ai.dirty = true;
        }
        ui.label(
            RichText::new(trf!("Cancel after {} bars", expiry))
                .font(theme::regular(11.0))
                .color(t.text3),
        );
    }
}
