//! The bottom AI Command Deck: life/energy, skills, decision log, training and
//! resource settings, in the app's existing bottom panel.

use egui::{Align, Layout, RichText, Ui};

use crate::app::App;
use crate::i18n::{tr, trf};
use crate::icons::ph;
use crate::theme::{self, Theme};
use crate::widgets::{self, Kind};

use super::{AiConsole, ConsoleTab};

impl App {
    pub(crate) fn ai_console_tab(&mut self, ui: &mut Ui, t: &Theme) {
        let symbol = self.chart.symbol.id.clone();
        let timeframe = self.chart.tf.label();
        let c = &mut self.ai_console;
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
        ui.horizontal(|ui| {
            for tab in ConsoleTab::ALL {
                let title = match tab {
                    ConsoleTab::Deck => tr("Deck"),
                    ConsoleTab::Skills => tr("Skills"),
                    ConsoleTab::Log => tr("Log"),
                    ConsoleTab::Training => tr("Training"),
                    ConsoleTab::Settings => tr("Settings"),
                };
                if crate::shell::small_button(ui, t, title, c.tab == tab).clicked() {
                    c.tab = tab;
                    c.dirty = true;
                }
            }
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
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(trf!("Equipped {} / {}", c.equipped.len(), super::skills::MAX_EQUIPPED))
                .font(theme::semibold(12.0))
                .color(t.text),
        );
    });
    ui.label(
        RichText::new(tr("Only the equipped skills' plots feed the state. Scripts stay Pine/TS/JS/Python and run in the normal engines."))
            .font(theme::regular(11.0))
            .color(t.text3),
    );
    ui.add_space(4.0);
    let mut changed = false;
    for skill in &c.skills.skills {
        let on = c.equipped.iter().any(|e| e == &skill.id);
        ui.horizontal(|ui| {
            let mut checked = on;
            if widgets::checkbox(ui, &mut checked, "").changed()
                && super::skills::toggle_equipped(&mut c.equipped, &skill.id)
            {
                changed = true;
            }
            ui.label(RichText::new(&skill.name).font(theme::medium(12.0)).color(t.text));
            ui.label(RichText::new(&skill.category).font(theme::regular(10.0)).color(t.text3));
            if skill.close_only {
                ui.label(RichText::new("close only").font(theme::regular(10.0)).color(t.text3));
            }
        });
        if !skill.description.is_empty() {
            ui.label(
                RichText::new(&skill.description)
                    .font(theme::regular(10.0))
                    .color(t.text3),
            );
        }
    }
    if changed {
        c.dirty = true;
    }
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
            .hint_text(tr("Describe how the agent should use the equipped skills")),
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
    for r in c.log.records.iter().rev().take(120) {
        let color = match r.kind {
            super::decision::LogKind::Sac => t.accent,
            super::decision::LogKind::Risk => t.warn,
            super::decision::LogKind::Exec => t.pos,
            _ => t.text3,
        };
        ui.horizontal(|ui| {
            ui.label(RichText::new(r.kind.label()).font(theme::medium(10.0)).color(color));
            ui.label(RichText::new(&r.message).font(theme::regular(11.0)).color(t.text));
            if let Some(reason) = &r.reject_reason {
                ui.label(RichText::new(reason).font(theme::regular(10.0)).color(t.neg));
            }
        });
        if !r.detail.is_empty() {
            ui.label(RichText::new(&r.detail).font(theme::regular(10.0)).color(t.text3));
        }
    }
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
    ui.label(RichText::new(tr("Resources")).font(theme::medium(12.0)).color(t.text3));
    let mut initial = c.resources.cfg.initial_hp;
    if widgets::number(
        ui,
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
    if widgets::number(
        ui,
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
    if widgets::number(ui, egui::Id::new("ai-ratio"), &mut ratio, 1.0, 1.0, 100.0, 1) {
        c.resources.cfg.exchange_ratio = ratio;
        c.dirty = true;
    }
    let mut mp_max = c.resources.cfg.mp_max;
    if widgets::number(ui, egui::Id::new("ai-mp-max"), &mut mp_max, 5.0, 1.0, 10_000.0, 0) {
        c.resources.cfg.mp_max = mp_max;
        c.dirty = true;
    }
    let mut cost = c.resources.cfg.mp_cost;
    if widgets::number(ui, egui::Id::new("ai-mp-cost"), &mut cost, 1.0, 0.0, 100.0, 0) {
        c.resources.cfg.mp_cost = cost;
        c.dirty = true;
    }
    let mut auto_below = c.resources.cfg.auto_exchange_below;
    if widgets::number(
        ui,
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
    ui.add_space(6.0);
    ui.label(RichText::new(tr("Risk")).font(theme::medium(12.0)).color(t.text3));
    let mut max_dd = c.gate.limits.max_drawdown as f64;
    if widgets::number(ui, egui::Id::new("ai-max-dd"), &mut max_dd, 0.01, 0.05, 0.9, 2) {
        c.gate.limits.max_drawdown = max_dd as f32;
        c.dirty = true;
    }
    let mut max_lev = c.gate.limits.max_leverage as f64;
    if widgets::number(ui, egui::Id::new("ai-max-lev"), &mut max_lev, 1.0, 1.0, 50.0, 0) {
        c.gate.limits.max_leverage = max_lev as f32;
        c.gate.limits.action.max_leverage = max_lev as f32;
        c.dirty = true;
    }
    ui.add_space(6.0);
    ui.label(
        RichText::new(tr("HP is the account equity minus frozen HP. MP only falls when an opening fills; losses never restore MP. Exchanging does not move money, it only locks HP."))
            .font(theme::regular(11.0))
            .color(t.text3),
    );
}
