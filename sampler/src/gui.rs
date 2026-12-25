//! The Sampler's window: the sound (and a SoundFont's preset) along the top,
//! then its controls.

use crate::{library_sounds, load, presets_of, Handoff, SamplerPluginParams};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, Color32, RichText, Vec2};
use nih_plug_egui::widgets::ParamSlider;
use nih_plug_egui::{create_egui_editor, EguiState};
use std::sync::Arc;

pub const WIDTH: u32 = 760;
pub const HEIGHT: u32 = 560;

const BG: Color32 = Color32::from_rgb(0x13, 0x11, 0x0f);
const PANEL: Color32 = Color32::from_rgb(0x1d, 0x1a, 0x17);
const CELL: Color32 = Color32::from_rgb(0x2b, 0x24, 0x1d);
const GOLD: Color32 = Color32::from_rgb(0xf2, 0xa5, 0x41);
const DIM: Color32 = Color32::from_rgb(0xb3, 0xa7, 0x94);
const LCD: Color32 = Color32::from_rgb(0x7d, 0xff, 0xae);

#[derive(Default)]
pub struct UiState {
    sounds: Vec<String>,
    presets: Vec<String>,
    presets_for: String,
}

fn name_of(rel: &str) -> String {
    let s = rel.trim_start_matches("sounds/");
    s.trim_end_matches(".sfz").trim_end_matches(".sf2").trim_end_matches(".wav").to_string()
}

/// Load in the background and hand the result to the audio thread.
fn pick(params: &SamplerPluginParams, hand: &Arc<Handoff>, rel: String, preset: usize) {
    *params.sound.write() = rel.clone();
    *params.preset.write() = preset;
    *hand.status.lock() = format!("Loading {}…", name_of(&rel));
    let hand = hand.clone();
    let sr = *hand.sr.lock();
    std::thread::spawn(move || match load(&rel, preset, if sr > 0.0 { sr } else { 48000.0 }) {
        Ok(s) => {
            *hand.incoming.lock() = Some(s);
            hand.status.lock().clear();
        }
        Err(e) => *hand.status.lock() = e,
    });
}

pub fn create(params: Arc<SamplerPluginParams>, hand: Arc<Handoff>) -> Option<Box<dyn Editor>> {
    let state: Arc<EguiState> = params.editor_state.clone();
    create_egui_editor(
        state,
        UiState::default(),
        |ctx, st| {
            let mut s = (*ctx.style()).clone();
            s.visuals = egui::Visuals::dark();
            s.visuals.panel_fill = PANEL;
            s.visuals.selection.bg_fill = GOLD.gamma_multiply(0.8);
            s.visuals.widgets.inactive.bg_fill = CELL;
            s.visuals.widgets.inactive.weak_bg_fill = CELL;
            s.spacing.item_spacing = Vec2::new(8.0, 8.0);
            s.spacing.slider_width = 170.0;
            ctx.set_style(s);
            st.sounds = library_sounds();
        },
        move |ctx, setter, st| {
            ctx.request_repaint_after(std::time::Duration::from_millis(100));
            drop(hand.old.lock().take());
            let sound = params.sound.read().clone();
            if st.presets_for != sound {
                st.presets = presets_of(&sound);
                st.presets_for = sound.clone();
            }
            egui::TopBottomPanel::top("top").frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(12))).show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(RichText::new("OUROBOROS SAMPLER").size(16.0).strong().color(Color32::from_rgb(0xf6, 0xe7, 0xcf)));
                    ui.add_space(12.0);
                    let label = if sound.is_empty() { "Pick a sound…".to_string() } else { name_of(&sound) };
                    egui::ComboBox::from_id_salt("sound").width(260.0).selected_text(label).show_ui(ui, |ui| {
                        if st.sounds.is_empty() {
                            ui.label("No sounds yet: put them in the library's sounds folder");
                        }
                        for s in st.sounds.clone() {
                            if ui.selectable_label(s == sound, name_of(&s)).clicked() {
                                pick(&params, &hand, s, 0);
                            }
                        }
                    });
                    if ui.button("Rescan").on_hover_text("Look for new sounds in the library").clicked() {
                        st.sounds = library_sounds();
                    }
                    ouroboros_asio::menu::audio(ui);
                });
                if !st.presets.is_empty() {
                    let cur = *params.preset.read();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new("Preset").color(DIM));
                        egui::ComboBox::from_id_salt("preset").width(380.0).selected_text(st.presets.get(cur).cloned().unwrap_or_default()).show_ui(ui, |ui| {
                            for (k, n) in st.presets.clone().into_iter().enumerate() {
                                if ui.selectable_label(k == cur, n).clicked() {
                                    pick(&params, &hand, sound.clone(), k);
                                }
                            }
                        });
                    });
                }
                let status = hand.status.lock().clone();
                let voices = *hand.voices.lock();
                egui::Frame::new().fill(Color32::from_rgb(0x07, 0x12, 0x09)).corner_radius(4).inner_margin(egui::Margin::symmetric(10, 6)).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    let text = if !status.is_empty() { status } else if sound.is_empty() { "No sound loaded".into() } else { format!("{}  ·  {} voice{}", name_of(&sound).to_uppercase(), voices, if voices == 1 { "" } else { "s" }) };
                    ui.label(RichText::new(text).monospace().color(LCD));
                });
            });
            egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(14))).show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                    let p = &params.sampler;
                    egui::Grid::new("controls").num_columns(4).spacing([14.0, 10.0]).show(ui, |ui| {
                        for (i, fp) in p.values.iter().enumerate() {
                            ui.label(RichText::new(&p.specs[i].label).color(DIM));
                            ui.add(ParamSlider::for_param(fp, setter).with_width(170.0));
                            if i % 2 == 1 {
                                ui.end_row();
                            }
                        }
                    });
                    ui.add_space(10.0);
                    ui.label(RichText::new(format!("Sounds live in {}", ouroboros_pedals::preset::library().join("sounds").display())).small().color(DIM));
                });
            });
        },
    )
}
