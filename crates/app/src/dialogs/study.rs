//! An indicator's settings, as on TradingView: Inputs, Style and
//! Visibility tabs, a Defaults menu, and changes previewed live on the
//! chart (Cancel puts things back).

use super::color::color_button;
use super::{Done, form_row, frame, section};
use crate::app::App;
use crate::chart::StudyLook;
use crate::chart::style::UNIT_NAMES;
use crate::i18n::{nt, of_study, tr, trf};
use crate::icons::ph;
use crate::theme::Theme;
use egui::{Align, Layout, Ui};
use opentern_pine::study_source_key;
use opentern_series::study::{InputKind, Inputs, LineStyle, PlotStyle, Source, Value};

#[derive(Clone, Copy, PartialEq)]
enum Tab {
    Inputs,
    Style,
    Visibility,
}

pub struct StudySettings {
    uid: u64,
    tab: Tab,
    orig: (Inputs, StudyLook),
    inputs: Inputs,
    look: StudyLook,
}

/// The other studies' plots an `input.source` can pick: their key (see
/// `opentern_pine::study_source_key`) and how to name them.
pub(crate) fn source_choices(chart: &crate::chart::Chart, me: u64) -> Vec<(String, String)> {
    chart
        .studies
        .iter()
        // A study that already (directly or through others) reads this one
        // would close a loop: two indicators waiting for each other never run.
        .filter(|s| s.uid != me && !chart.reaches(s.uid, me))
        .flat_map(|s| {
            let meta = s.meta();
            meta.plots.iter().enumerate().map(move |(i, p)| {
                (
                    study_source_key(s.uid, i),
                    format!("{} - {}", meta.short, of_study(meta, p.title)),
                )
            })
        })
        .collect()
}

pub fn line_style_name(s: LineStyle) -> &'static str {
    match s {
        LineStyle::Solid => nt!("Solid"),
        LineStyle::Dashed => nt!("Dashed"),
        LineStyle::Dotted => nt!("Dotted"),
    }
}

impl StudySettings {
    pub fn new(app: &App, uid: u64) -> Option<StudySettings> {
        let s = app.chart.studies.iter().find(|s| s.uid == uid)?;
        Some(StudySettings {
            uid,
            tab: if s.meta().inputs.is_empty() {
                Tab::Style
            } else {
                Tab::Inputs
            },
            orig: (s.inst.inputs.clone(), s.look.clone()),
            inputs: s.inst.inputs.clone(),
            look: s.look.clone(),
        })
    }

    pub fn cancel(&self, app: &mut App) {
        app.chart.set_inputs(self.uid, &self.orig.0);
        if let Some(s) = app.chart.study_mut(self.uid) {
            s.look = self.orig.1.clone();
        }
    }

    pub fn show(&mut self, ui: &mut Ui, app: &mut App, t: &Theme) -> Done {
        let Some(meta) = app.chart.studies.iter().find(|s| s.uid == self.uid).map(|s| s.meta()) else {
            return Done::Close;
        };
        // The other indicators on the chart: input.source can pick one of
        // their plots, as on TradingView (how two scripts link signals).
        let others = source_choices(&app.chart, self.uid);
        let mut done = Done::Keep;
        let mut inputs_changed = false;
        let mut look_changed = false;
        let closed = frame(ui, t, of_study(meta, meta.name), 480.0, |ui| {
            let mut tabs = vec![
                (Tab::Inputs, tr("Inputs")),
                (Tab::Style, tr("Style")),
                (Tab::Visibility, tr("Visibility")),
            ];
            if meta.inputs.is_empty() {
                tabs.remove(0);
            }
            crate::widgets::segmented(ui, t, &mut self.tab, &tabs);
            ui.add_space(4.0);
            ui.separator();
            egui::ScrollArea::vertical().max_height(420.0).show(ui, |ui| {
                ui.set_width(480.0 - 12.0);
                match self.tab {
                    Tab::Inputs => inputs_changed = self.inputs_tab(ui, t, meta, &others),
                    Tab::Style => look_changed = self.style_tab(ui, t, meta),
                    Tab::Visibility => {
                        section(ui, t, tr("Show on intervals"));
                        for (i, name) in UNIT_NAMES.iter().enumerate() {
                            look_changed |= crate::widgets::checkbox(ui, &mut self.look.intervals[i], *name).changed();
                        }
                    }
                }
            });
            ui.separator();
            ui.horizontal(|ui| {
                let resp = crate::widgets::button(
                    ui,
                    crate::widgets::Kind::Secondary,
                    true,
                    None,
                    &trf!("Defaults  {}", ph::CARET_DOWN),
                );
                egui::Popup::menu(&resp).show(|ui| {
                    ui.set_width(230.0);
                    let saved = app.store.indicator_default(meta.id).is_some();
                    if crate::widgets::menu_item(
                        ui,
                        t,
                        Some(ph::ARROW_COUNTER_CLOCKWISE),
                        tr("Reset settings"),
                        "",
                        false,
                    )
                    .clicked()
                    {
                        (self.inputs, self.look) = app.study_defaults(meta);
                        inputs_changed = true;
                        look_changed = true;
                        ui.close();
                    }
                    if crate::widgets::menu_item(ui, t, Some(ph::FLOPPY_DISK), tr("Save as default"), "", false)
                        .clicked()
                    {
                        app.save_study_default(meta, &self.inputs, &self.look);
                        ui.close();
                    }
                    if crate::widgets::menu_row(
                        ui,
                        t,
                        Some(ph::FACTORY),
                        tr("Restore factory defaults"),
                        "",
                        false,
                        saved,
                    )
                    .clicked()
                    {
                        app.clear_study_default(meta);
                        self.inputs = meta.default_inputs();
                        self.look = StudyLook::defaults(meta);
                        inputs_changed = true;
                        look_changed = true;
                        ui.close();
                    }
                });
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if crate::widgets::primary(ui, tr("Ok")).clicked() {
                        done = Done::Close;
                    }
                    if crate::widgets::secondary(ui, tr("Cancel")).clicked() {
                        self.cancel(app);
                        done = Done::Close;
                    }
                });
            });
        });
        if inputs_changed {
            app.chart.set_inputs(self.uid, &self.inputs);
            // The study normalises its inputs; keep the dialog in step.
            if let Some(s) = app.chart.studies.iter().find(|s| s.uid == self.uid) {
                self.inputs = s.inst.inputs.clone();
            }
        }
        if look_changed && let Some(s) = app.chart.study_mut(self.uid) {
            s.look = self.look.clone();
            app.chart.touch();
        }
        if closed {
            self.cancel(app);
            done = Done::Close;
        }
        done
    }

    fn inputs_tab(
        &mut self,
        ui: &mut Ui,
        t: &Theme,
        meta: &opentern_series::Meta,
        others: &[(String, String)],
    ) -> bool {
        let mut changed = false;
        let mut group: Option<&str> = None;
        for spec in &meta.inputs {
            if spec.group != group {
                group = spec.group;
                if let Some(g) = group {
                    section(ui, t, of_study(meta, g));
                }
            }
            let mut value = self.inputs.values.get(spec.id).cloned().unwrap_or(spec.default.clone());
            form_row(ui, t, of_study(meta, spec.title), |ui| match (&spec.kind, &mut value) {
                (InputKind::Int { min, max }, Value::Int(v)) => {
                    changed |= ui.add(egui::DragValue::new(v).range(*min..=*max).speed(0.2)).changed();
                }
                (InputKind::Float { min, max, step }, Value::Float(v)) => {
                    changed |= ui
                        .add(
                            egui::DragValue::new(v)
                                .range(*min..=*max)
                                .speed(*step * 0.2)
                                .max_decimals(4),
                        )
                        .changed();
                }
                (InputKind::Bool, Value::Bool(v)) => {
                    changed |= crate::widgets::checkbox(ui, v, "").changed();
                }
                (InputKind::Source, Value::Text(v)) => {
                    let shown = others
                        .iter()
                        .find(|(key, _)| key == v)
                        .map_or_else(|| tr(v).to_string(), |(_, label)| label.clone());
                    crate::widgets::combo(spec.id).selected_text(shown).show_ui(ui, |ui| {
                        for s in Source::ALL {
                            changed |=
                                crate::widgets::option_value(ui, v, s.name().to_string(), tr(s.name())).changed();
                        }
                        for (key, label) in others {
                            changed |= crate::widgets::option_value(ui, v, key.clone(), label.clone()).changed();
                        }
                    });
                }
                (InputKind::Text, Value::Text(v)) => {
                    changed |= ui.add(crate::widgets::field(v).desired_width(180.0)).changed();
                }
                (InputKind::Color, Value::Text(v)) => {
                    let mut c = crate::scripting::parse_color(v);
                    if color_button(ui, t, &mut c) {
                        *v = format!("#{:08X}", c.0);
                        changed = true;
                    }
                }
                (InputKind::Choice(opts), Value::Text(v)) => {
                    crate::widgets::combo(spec.id)
                        .width(180.0)
                        .selected_text(of_study(meta, v))
                        .show_ui(ui, |ui| {
                            for o in opts.iter() {
                                changed |=
                                    crate::widgets::option_value(ui, v, o.to_string(), of_study(meta, o)).changed();
                            }
                        });
                }
                _ => {}
            });
            self.inputs.set(spec.id, value);
        }
        changed
    }

    fn style_tab(&mut self, ui: &mut Ui, t: &Theme, meta: &opentern_series::Meta) -> bool {
        let mut changed = false;
        for (i, spec) in meta.plots.iter().enumerate() {
            if spec.style == PlotStyle::Hidden {
                continue;
            }
            let fixed_style = matches!(spec.style, PlotStyle::Shape | PlotStyle::Candle | PlotStyle::OhlcBar);
            let look = &mut self.look.plots[i];
            ui.horizontal(|ui| {
                changed |= crate::widgets::checkbox(ui, &mut look.visible, of_study(meta, spec.title)).changed();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    if !fixed_style {
                        crate::widgets::combo(("plot-style", i))
                            .width(110.0)
                            .selected_text(tr(look.style.name()))
                            .show_ui(ui, |ui| {
                                for s in PlotStyle::ALL {
                                    changed |=
                                        crate::widgets::option_value(ui, &mut look.style, s, tr(s.name())).changed();
                                }
                            });
                        crate::widgets::combo(("plot-width", i))
                            .width(50.0)
                            .selected_text(trf!("{}px", look.width))
                            .show_ui(ui, |ui| {
                                for w in 1..=4u8 {
                                    changed |=
                                        crate::widgets::option_value(ui, &mut look.width, w, trf!("{w}px")).changed();
                                }
                            });
                    }
                    for c in look.colors.iter_mut().rev() {
                        changed |= color_button(ui, t, c);
                    }
                });
            });
        }
        if !meta.hlines.is_empty() {
            section(ui, t, tr("Levels"));
        }
        for (i, spec) in meta.hlines.iter().enumerate() {
            let h = &mut self.look.hlines[i];
            ui.horizontal(|ui| {
                changed |= crate::widgets::checkbox(ui, &mut h.visible, of_study(meta, spec.title)).changed();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    crate::widgets::combo(("hline-style", i))
                        .width(80.0)
                        .selected_text(line_style_name(h.style))
                        .show_ui(ui, |ui| {
                            for s in [LineStyle::Solid, LineStyle::Dashed, LineStyle::Dotted] {
                                changed |=
                                    crate::widgets::option_value(ui, &mut h.style, s, line_style_name(s)).changed();
                            }
                        });
                    changed |= ui
                        .add(egui::DragValue::new(&mut h.value).speed(0.1).max_decimals(4))
                        .changed();
                    changed |= color_button(ui, t, &mut h.color);
                });
            });
        }
        if !meta.fills.is_empty() {
            section(ui, t, tr("Fills"));
        }
        for (i, spec) in meta.fills.iter().enumerate() {
            let f = &mut self.look.fills[i];
            ui.horizontal(|ui| {
                changed |= crate::widgets::checkbox(ui, &mut f.visible, of_study(meta, spec.title)).changed();
                ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                    for c in f.colors.iter_mut().rev() {
                        changed |= color_button(ui, t, c);
                    }
                });
            });
        }
        section(ui, t, tr("Outputs"));
        changed |= crate::widgets::checkbox(ui, &mut self.look.labels_on_scale, tr("Labels on price scale")).changed();
        form_row(ui, t, tr("Precision"), |ui| {
            let label = self
                .look
                .precision
                .map(|p| p.to_string())
                .unwrap_or(tr("Default").into());
            crate::widgets::combo("precision")
                .selected_text(label)
                .show_ui(ui, |ui| {
                    changed |=
                        crate::widgets::option_value(ui, &mut self.look.precision, None, tr("Default")).changed();
                    for p in 0..=8u8 {
                        changed |= crate::widgets::option_value(ui, &mut self.look.precision, Some(p), p.to_string())
                            .changed();
                    }
                });
        });
        changed
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use opentern_core::{Bar, Timeframe};
    use opentern_data::{Event, Status};
    use opentern_pine::Env;
    use opentern_series::study::{Inputs, Instance};

    fn chart() -> crate::chart::Chart {
        let sym = opentern_core::starter_watchlist().remove(0);
        let mut c = crate::chart::Chart::new(1, sym, Timeframe::parse("1h").unwrap());
        let bars: Vec<Bar> = (0..30)
            .map(|i| Bar {
                time: i as i64 * 3_600_000,
                open: 100.0,
                high: 101.0,
                low: 99.0,
                close: 100.0 + i as f64,
                volume: 1.0,
            })
            .collect();
        c.apply(Event::Bars {
            chart: 1,
            bars,
            complete: true,
        });
        c.apply(Event::Status {
            chart: 1,
            status: Status::Live,
        });
        c
    }

    fn pine(script: &str) -> opentern_pine::Script {
        opentern_pine::compile(script, "t.pine", Env::default()).unwrap()
    }

    #[test]
    fn source_choices_list_the_other_indicators_plots() {
        let mut c = chart();
        let tail =
            pine("//@version=6\nindicator(\"Tail\")\nplot(close, \"CloseLine\")\nplot(close * 2, \"DoubleLine\")");
        let tail_uid = c.add_instance(
            Instance::with_factory(tail.meta(), &Inputs::default(), tail.factory()),
            crate::chart::StudyLook::defaults(tail.meta()),
            None,
            true,
        );
        let head = pine("//@version=6\nindicator(\"Head\")\ns = input.source(close, \"S\")\nplot(s)");
        let head_uid = c.add_instance(
            Instance::with_factory(head.meta(), &Inputs::default(), head.factory()),
            crate::chart::StudyLook::defaults(head.meta()),
            None,
            true,
        );
        let choices = source_choices(&c, head_uid);
        assert!(
            choices
                .iter()
                .any(|(k, l)| k == &opentern_pine::study_source_key(tail_uid, 1) && l == "Tail - DoubleLine")
        );
        assert!(
            !choices
                .iter()
                .any(|(k, _)| k == &opentern_pine::study_source_key(head_uid, 0))
        );
        // Head now reads Tail: Tail could not pick Head without closing a
        // loop, but Head may still pick Tail (its current link).
        let mut inputs = Inputs::default();
        inputs.set("s", Value::Text(opentern_pine::study_source_key(tail_uid, 0)));
        c.set_inputs(head_uid, &inputs);
        let for_tail = source_choices(&c, tail_uid);
        assert!(
            !for_tail
                .iter()
                .any(|(k, _)| k == &opentern_pine::study_source_key(head_uid, 0)),
            "a study that already reads this one is not offered"
        );
        let for_head = source_choices(&c, head_uid);
        assert!(
            for_head
                .iter()
                .any(|(k, _)| k == &opentern_pine::study_source_key(tail_uid, 0)),
            "the current link is still offered"
        );
    }
}
