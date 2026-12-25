//! The Vocal Booth's window: presets and output along the top, then the six
//! stages of the chain as panels, each with its on switch and controls.

use crate::{library_irs, load_ir, preset_values, Handoff, VocalBoothParams};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, Color32, CornerRadius, RichText, Vec2};
use nih_plug_egui::widgets::ParamSlider;
use nih_plug_egui::{create_egui_editor, EguiState};
use ouroboros_pedals::booth;
use std::sync::Arc;

pub const WIDTH: u32 = 1000;
pub const HEIGHT: u32 = 780;

const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x17);
const PANEL: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x23);
const CELL: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x37);
const GOLD: Color32 = Color32::from_rgb(0xe6, 0xa2, 0x3c);
const LED: Color32 = Color32::from_rgb(0xff, 0x4d, 0x3d);
const DIM: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xaf);
/// Each stage's colour (strip, de-esser, Tune, compressor, doubler, space).
const COLORS: [Color32; 6] = [
    Color32::from_rgb(0x5a, 0x55, 0x48),
    Color32::from_rgb(0x46, 0x52, 0x5a),
    Color32::from_rgb(0x1f, 0x5e, 0x5a),
    Color32::from_rgb(0x2a, 0x2d, 0x33),
    Color32::from_rgb(0x4a, 0x3f, 0x6b),
    Color32::from_rgb(0x24, 0x40, 0x47),
];

#[derive(Default)]
pub struct UiState {
    preset: String,
    irs: Vec<String>,
    error: Option<String>,
}

pub fn create(params: Arc<VocalBoothParams>, hand: Arc<Handoff>) -> Option<Box<dyn Editor>> {
    let state: Arc<EguiState> = params.editor_state.clone();
    create_egui_editor(
        state,
        UiState::default(),
        |ctx, st| {
            style(ctx);
            st.irs = library_irs();
        },
        move |ctx, setter, st| {
            ctx.request_repaint_after(std::time::Duration::from_millis(50));
            // free a space the audio thread handed back
            drop(hand.old.lock().take());
            egui::TopBottomPanel::top("top").frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(10))).show(ctx, |ui| top(ui, &params, setter, st));
            egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(12))).show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| stages(ui, &params, &hand, setter, st));
            });
        },
    )
}

fn style(ctx: &egui::Context) {
    let mut s = (*ctx.style()).clone();
    s.visuals = egui::Visuals::dark();
    s.visuals.panel_fill = PANEL;
    s.visuals.selection.bg_fill = GOLD.gamma_multiply(0.8);
    s.visuals.widgets.inactive.bg_fill = CELL;
    s.visuals.widgets.inactive.weak_bg_fill = CELL;
    s.spacing.item_spacing = Vec2::new(6.0, 6.0);
    s.spacing.slider_width = 150.0;
    ctx.set_style(s);
}

fn set(setter: &ParamSetter, p: &FloatParam, v: f32) {
    setter.begin_set_parameter(p);
    setter.set_parameter(p, v);
    setter.end_set_parameter(p);
}

fn top(ui: &mut egui::Ui, params: &VocalBoothParams, setter: &ParamSetter, st: &mut UiState) {
    let b = &params.booth;
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ouroboros Vocal Booth").size(18.0).strong());
        ui.add_space(16.0);
        ui.label(RichText::new("Start from").color(DIM));
        let label = if st.preset.is_empty() { "a preset…".to_string() } else { st.preset.clone() };
        egui::ComboBox::from_id_salt("preset").selected_text(label).show_ui(ui, |ui| {
            for (name, _) in booth::factory_presets() {
                if ui.selectable_label(st.preset == name, name).clicked() {
                    st.preset = name.to_string();
                    if let Some(vals) = preset_values(b, name) {
                        for (i, v) in vals {
                            set(setter, &b.values[i], v);
                        }
                    }
                }
            }
        });
        ui.add_space(24.0);
        if let Some(i) = b.index("output") {
            ui.label(RichText::new("Output").color(DIM));
            ui.add(ParamSlider::for_param(&b.values[i], setter).with_width(180.0));
        }
        ui.add_space(16.0);
        ouroboros_asio::menu::audio(ui);
    });
    if let Some(e) = &st.error {
        ui.colored_label(LED, e);
    }
}

fn stages(ui: &mut egui::Ui, params: &VocalBoothParams, hand: &Handoff, setter: &ParamSetter, st: &mut UiState) {
    for row in 0..2 {
        ui.columns(3, |cols| {
            for (c, col) in cols.iter_mut().enumerate() {
                stage(col, row * 3 + c, params, hand, setter, st);
            }
        });
        ui.add_space(12.0);
    }
}

fn stage(ui: &mut egui::Ui, s: usize, params: &VocalBoothParams, hand: &Handoff, setter: &ParamSetter, st: &mut UiState) {
    let b = &params.booth;
    let (gr, ds) = *hand.meters.lock();
    let on_idx = (0..b.specs.len()).find(|&i| b.stage[i] == Some(s) && b.specs[i].key.ends_with("_on"));
    let on = on_idx.map(|i| b.values[i].value() >= 0.5).unwrap_or(true);
    let fill = if on { COLORS[s] } else { COLORS[s].gamma_multiply(0.45) };
    egui::Frame::new().fill(fill).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::same(12)).show(ui, |ui| {
        ui.set_min_width(ui.available_width());
        ui.set_min_height(200.0);
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                let (rect, _) = ui.allocate_exact_size(Vec2::splat(12.0), egui::Sense::hover());
                ui.painter().circle_filled(rect.center(), 5.0, if on { LED } else { Color32::from_gray(60) });
                ui.label(RichText::new(booth::STAGES[s]).size(15.0).strong());
                if s == 3 && on {
                    ui.label(RichText::new(format!("−{gr:.1} dB")).color(GOLD).small());
                }
                if s == 1 && on && ds > 0.05 {
                    ui.label(RichText::new("de-essing").color(GOLD).small());
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if let Some(i) = on_idx {
                        if ui.selectable_label(on, if on { "On" } else { "Off" }).clicked() {
                            set(setter, &b.values[i], if on { 0.0 } else { 1.0 });
                        }
                    }
                });
            });
            ui.add_space(6.0);
            let space_kind = b.index("space").map(|i| b.values[i].value().round() as usize).unwrap_or(0);
            let your_ir = s == 5 && ouroboros_pedals::space::SPACES.get(space_kind) == Some(&"Your IR");
            // the value readout sits to the right of the slider
            let slider_w = (ui.available_width() - 78.0).max(100.0);
            for i in 0..b.specs.len() {
                if b.stage[i] != Some(s) || Some(i) == on_idx {
                    continue;
                }
                // a room IR brings its own size and decay: just the mix
                if your_ir && !matches!(b.specs[i].key.as_str(), "space" | "space_mix") {
                    continue;
                }
                ui.add_space(2.0);
                ui.label(RichText::new(&b.specs[i].label).color(DIM).small());
                ui.add(ParamSlider::for_param(&b.values[i], setter).with_width(slider_w));
            }
            if your_ir {
                ir_picker(ui, params, hand, st);
            }
        });
    });
}

fn ir_picker(ui: &mut egui::Ui, params: &VocalBoothParams, hand: &Handoff, st: &mut UiState) {
    let current = params.ir.read().clone();
    ui.add_space(4.0);
    ui.horizontal(|ui| {
        let label = if current.is_empty() { "Pick a room IR…".to_string() } else { current.trim_start_matches("irs/").to_string() };
        egui::ComboBox::from_id_salt("ir").selected_text(label).width(200.0).show_ui(ui, |ui| {
            if st.irs.is_empty() {
                ui.label("No WAVs in the library's irs folder yet");
            }
            for f in st.irs.clone() {
                if ui.selectable_label(f == current, f.trim_start_matches("irs/")).clicked() {
                    let sr = *hand.sr.lock();
                    match load_ir(&f, sr) {
                        Ok(space) => {
                            *hand.incoming.lock() = Some(space);
                            *params.ir.write() = f.clone();
                            st.error = None;
                        }
                        Err(e) => st.error = Some(e),
                    }
                }
            }
        });
        if ui.button("↻").on_hover_text("Look for new IRs").clicked() {
            st.irs = library_irs();
        }
    });
    ui.label(
        RichText::new(format!("Room IRs live in {}", ouroboros_pedals::preset::library().join("irs").display()))
            .small()
            .color(DIM),
    );
}
