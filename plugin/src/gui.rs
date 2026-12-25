//! The plugin's window: the board as a row of pedals, with the expression
//! pedal and the 8 macros along the bottom.

use crate::control::{Control, Learn};
use crate::{PedalboardParams, Shared, MACROS};
use nih_plug::prelude::*;
use nih_plug_egui::egui::{self, Color32, CornerRadius, Pos2, RichText, Sense, Stroke, Vec2};
use nih_plug_egui::widgets::ParamSlider;
use nih_plug_egui::{create_egui_editor, EguiState};
use ouroboros_pedals::catalog::{self, Entry};
use ouroboros_pedals::pedal::{Look, ParamSpec};
use ouroboros_pedals::preset;
use std::collections::HashSet;
use std::sync::Arc;

pub const WIDTH: u32 = 1180;
pub const HEIGHT: u32 = 780;

const BG: Color32 = Color32::from_rgb(0x12, 0x14, 0x17);
const PANEL: Color32 = Color32::from_rgb(0x1b, 0x1e, 0x23);
const CELL: Color32 = Color32::from_rgb(0x2a, 0x2f, 0x37);
const GOLD: Color32 = Color32::from_rgb(0xe6, 0xa2, 0x3c);
const LED: Color32 = Color32::from_rgb(0xff, 0x4d, 0x3d);
const DIM: Color32 = Color32::from_rgb(0x9a, 0xa3, 0xaf);
const CARD_W: f32 = 206.0;
/// Pedals that need the studio's audio interface or the TAE's MIDI link.
const STUDIO_ONLY: [&str; 2] = ["tae", "outboard"];

#[derive(Default)]
pub struct UiState {
    expanded: HashSet<u32>,
    /// Which source a click on a knob assigns: 0 = expression, 1–8 = macro.
    assign: Option<usize>,
    board_name: String,
    pedal_name: String,
    error: Option<String>,
    catalog: Vec<Entry>,
}

pub fn create(sh: Arc<Shared>, params: Arc<PedalboardParams>) -> Option<Box<dyn Editor>> {
    let state: Arc<EguiState> = params.editor_state.clone();
    create_egui_editor(
        state,
        UiState::default(),
        |ctx, st| {
            style(ctx);
            st.catalog = catalog::entries().into_iter().filter(|e| !STUDIO_ONLY.contains(&e.id.as_str())).collect();
        },
        move |ctx, setter, st| {
            ctx.request_repaint();
            let mut c = sh.ctl.lock();
            c.poll();
            if let Some(m) = c.message.take() {
                st.error = Some(m);
            }
            egui::TopBottomPanel::top("top").frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(8))).show(ctx, |ui| top_bar(ui, &mut c, st));
            egui::TopBottomPanel::bottom("bottom").frame(egui::Frame::new().fill(PANEL).inner_margin(egui::Margin::same(8))).show(ctx, |ui| bottom_bar(ui, &mut c, st, &params, setter));
            egui::CentralPanel::default().frame(egui::Frame::new().fill(BG).inner_margin(egui::Margin::same(12))).show(ctx, |ui| {
                egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| board(ui, &mut c, st));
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
    s.spacing.item_spacing = Vec2::new(6.0, 5.0);
    s.spacing.slider_width = 120.0;
    ctx.set_style(s);
}

fn hex(c: &str) -> Color32 {
    let v = u32::from_str_radix(c.trim_start_matches('#'), 16).unwrap_or(0x444444);
    Color32::from_rgb((v >> 16) as u8, (v >> 8) as u8, v as u8)
}

fn light(c: Color32) -> bool {
    (c.r() as u32 * 299 + c.g() as u32 * 587 + c.b() as u32 * 114) / 1000 > 150
}

fn fmt(spec: &ParamSpec, v: f32) -> String {
    match &spec.look {
        Look::Switch => if v >= 0.5 { "On".into() } else { "Off".into() },
        Look::Choice { options } => options.get(v.round() as usize).cloned().unwrap_or_default(),
        Look::Knob { unit, .. } => {
            let a = v.abs();
            let n = if a >= 1000.0 { format!("{:.1}k", v / 1000.0) } else if a >= 100.0 { format!("{v:.0}") } else if a >= 10.0 { format!("{v:.1}") } else { format!("{v:.2}") };
            if unit.is_empty() { n } else if unit.len() > 2 { format!("{n} {unit}") } else { format!("{n}{unit}") }
        }
    }
}

fn src_name(src: usize) -> String {
    if src == 0 { "Expression".into() } else { format!("Macro {src}") }
}

// ------------------------------------------------------------------- top bar

fn top_bar(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState) {
    ui.horizontal(|ui| {
        ui.label(RichText::new("Ouroboros Pedalboard").strong().size(16.0));
        ui.separator();
        let boards = preset::board_names(&c.lib);
        egui::ComboBox::from_id_salt("boards").selected_text("Load board…").width(170.0).show_ui(ui, |ui| {
            if boards.is_empty() {
                ui.label("No board presets yet");
            }
            for b in &boards {
                if ui.selectable_label(false, b).clicked() {
                    c.load_board(b);
                }
            }
        });
        ui.add(egui::TextEdit::singleline(&mut st.board_name).hint_text("Board name").desired_width(130.0));
        if ui.button("Save board").clicked() && !st.board_name.trim().is_empty() {
            c.save_board(st.board_name.trim());
        }
        ui.separator();
        add_menu(ui, c, st);
        ui.separator();
        meter(ui, "In", c.meter.0);
        meter(ui, "Out", c.meter.1);
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
            ouroboros_asio::menu::audio(ui);
            if ui.small_button("Library folder").on_hover_text(c.lib.display().to_string()).clicked() {
                let _ = std::fs::create_dir_all(&c.lib);
                ouroboros_pedals::platform::open(&c.lib);
            }
        });
    });
    if let Some(e) = st.error.clone() {
        ui.horizontal(|ui| {
            ui.label(RichText::new(e).color(GOLD));
            if ui.small_button("x").clicked() {
                st.error = None;
            }
        });
    }
}

fn meter(ui: &mut egui::Ui, label: &str, peak: f32) {
    ui.label(RichText::new(label).color(DIM).small());
    let (r, _) = ui.allocate_exact_size(Vec2::new(70.0, 7.0), Sense::hover());
    let p = ui.painter();
    p.rect_filled(r, CornerRadius::same(3), Color32::BLACK);
    let f = ((20.0 * peak.max(1e-5).log10() + 60.0) / 60.0).clamp(0.0, 1.0);
    let mut fr = r;
    fr.set_width(r.width() * f);
    p.rect_filled(fr, CornerRadius::same(3), if peak > 0.98 { LED } else if peak > 0.7 { GOLD } else { Color32::from_rgb(0x4c, 0xc3, 0x8a) });
}

fn add_menu(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState) {
    ui.menu_button(RichText::new("+ Add pedal").strong(), |ui| {
        let order = ["Instruments", "Utility", "Dynamics", "Drive", "Filter", "Pitch", "Modulation", "Delay", "Reverb", "Amp & cab", "Rack", "Plugins", "Ouroboros FX"];
        for cat in order {
            // the Sampler needs MIDI notes; this plugin is an effect, so it lives in the studio
            let items: Vec<Entry> = st.catalog.iter().filter(|e| e.category == cat && e.needs != "sound").cloned().collect();
            if items.is_empty() {
                continue;
            }
            ui.menu_button(cat, |ui| {
                for e in items {
                    let r = match e.needs {
                        "nam" | "ir" => {
                            let (dir, ext) = if e.needs == "nam" { ("nam", "nam") } else { ("irs", "wav") };
                            let files = preset::list(&c.lib, &[ext]);
                            let mut picked = None;
                            ui.menu_button(&e.name, |ui| {
                                if files.is_empty() {
                                    ui.label(format!("Put {} files in {}", ext, c.lib.join(dir).display()));
                                }
                                for f in files {
                                    if ui.button(&f).clicked() {
                                        picked = Some(f);
                                        ui.close_menu();
                                    }
                                }
                            });
                            picked.map(|f| c.add(&e.id, Some(f)))
                        }
                        "lv2" => lv2_menu(ui, c, &e),
                        _ => ui.button(&e.name).on_hover_text(e.blurb).clicked().then(|| c.add(&e.id, None)),
                    };
                    if let Some(res) = r {
                        if let Err(err) = res {
                            st.error = Some(err);
                        }
                        ui.close_menu();
                    }
                }
            });
        }
    });
}

#[cfg(target_os = "linux")]
fn lv2_menu(ui: &mut egui::Ui, c: &mut Control, e: &Entry) -> Option<Result<(), String>> {
    let list = c.lv2.as_ref().map(|h| h.list()).unwrap_or_default();
    let mut picked = None;
    ui.menu_button(&e.name, |ui| {
        egui::ScrollArea::vertical().max_height(400.0).show(ui, |ui| {
            if list.is_empty() {
                ui.label("No LV2 effects installed");
            }
            for p in &list {
                if ui.button(&p.name).clicked() {
                    picked = Some(p.uri.clone());
                    ui.close_menu();
                }
            }
        });
    });
    picked.map(|u| c.add("lv2", Some(u)))
}

#[cfg(not(target_os = "linux"))]
fn lv2_menu(ui: &mut egui::Ui, _c: &mut Control, e: &Entry) -> Option<Result<(), String>> {
    ui.add_enabled(false, egui::Button::new(&e.name)).on_disabled_hover_text("LV2 plugins are on Linux; in a DAW, put other plugins before or after this one");
    None
}

// --------------------------------------------------------------------- board

fn board(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState) {
    if c.s.slots.is_empty() {
        ui.label(RichText::new("The board is empty. Add a pedal from “+ Add pedal”.").color(DIM));
    }
    let ids: Vec<u32> = c.s.slots.iter().map(|s| s.id).collect();
    let n = ids.len();
    // rows of as many pedals as fit, in signal order
    let per_row = ((ui.available_width() + 14.0) / (CARD_W + 20.0 + 14.0)).floor().max(1.0) as usize;
    ui.spacing_mut().item_spacing = Vec2::new(14.0, 14.0);
    for (r, row) in ids.chunks(per_row).enumerate() {
        ui.horizontal_top(|ui| {
            for (k, id) in row.iter().enumerate() {
                pedal(ui, c, st, *id, r * per_row + k, n);
            }
        });
    }
}

fn pedal(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState, id: u32, pos: usize, n: usize) {
    let Some(s) = c.s.slots.iter().find(|s| s.id == id).cloned() else { return };
    let entry = st.catalog.iter().find(|e| e.id == s.kind).cloned();
    let color = entry.as_ref().map(|e| hex(e.color)).unwrap_or(CELL);
    let ink = if light(color) { Color32::from_rgb(0x16, 0x18, 0x1b) } else { Color32::WHITE };
    let expanded = st.expanded.contains(&id);
    egui::Frame::new().fill(color).corner_radius(CornerRadius::same(12)).inner_margin(egui::Margin::same(10)).stroke(Stroke::new(1.0_f32, Color32::from_black_alpha(90))).show(ui, |ui| {
        ui.vertical(|ui| pedal_body(ui, c, st, &s, entry.as_ref(), ink, id, pos, n, expanded));
    });
}

#[allow(clippy::too_many_arguments)]
fn pedal_body(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState, s: &ouroboros_pedals::preset::SlotState, entry: Option<&Entry>, ink: Color32, id: u32, pos: usize, n: usize, expanded: bool) {
    {
        ui.set_width(CARD_W);
        ui.visuals_mut().override_text_color = Some(ink);
        // header: move, light, name, remove
        ui.horizontal(|ui| {
            if ui.add_enabled(pos > 0, egui::Button::new("◀").small()).on_hover_text("Move earlier").clicked() {
                c.move_to(id, pos - 1);
            }
            if ui.add_enabled(pos + 1 < n, egui::Button::new("▶").small()).on_hover_text("Move later").clicked() {
                c.move_to(id, pos + 1);
            }
            let (r, _) = ui.allocate_exact_size(Vec2::splat(12.0), Sense::hover());
            let act = c.readings.get(&id).map(|r| r.activity).unwrap_or(1.0);
            let lit = if s.on { LED.gamma_multiply(if s.kind.starts_with("mod:") || s.kind == "wah" || s.kind == "env_filter" || s.kind == "drums" { 0.35 + 0.65 * act } else { 1.0 }) } else { Color32::from_rgb(0x3a, 0x0f, 0x0c) };
            ui.painter().circle_filled(r.center(), 5.0, lit);
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                if ui.small_button("x").on_hover_text("Remove from the board").clicked() {
                    c.remove(id);
                }
                ui.menu_button("...", |ui| pedal_menu(ui, c, st, s)).response.on_hover_text("Presets and footswitch");
                ui.with_layout(egui::Layout::left_to_right(egui::Align::Center), |ui| {
                    let name = ui.add(egui::Label::new(RichText::new(&s.name).strong()).truncate().sense(Sense::click()));
                    name.on_hover_text(s.file.clone().unwrap_or_else(|| s.name.clone())).context_menu(|ui| pedal_menu(ui, c, st, s));
                });
            });
        });
        // amp captures and cabinets: pick the file
        if let Some(e) = entry {
            if e.needs == "nam" || e.needs == "ir" {
                let ext = if e.needs == "nam" { "nam" } else { "wav" };
                let cur = s.file.clone().unwrap_or_default();
                egui::ComboBox::from_id_salt(("file", id)).selected_text(cur.rsplit('/').next().unwrap_or("").to_string()).width(CARD_W - 20.0).show_ui(ui, |ui| {
                    for f in preset::list(&c.lib, &[ext]) {
                        if ui.selectable_label(f == cur, &f).clicked() {
                            if let Err(err) = c.set_file(id, f) {
                                st.error = Some(err);
                            }
                        }
                    }
                });
            }
        }
        if s.kind == "tuner" {
            let t = c.tuner.get(&id).cloned().unwrap_or_default();
            ui.vertical_centered(|ui| {
                ui.label(RichText::new(t.note.clone().unwrap_or_else(|| "–".into())).size(30.0).strong());
                let cents = t.cents.unwrap_or(0.0);
                let (r, _) = ui.allocate_exact_size(Vec2::new(CARD_W - 20.0, 10.0), Sense::hover());
                let p = ui.painter();
                p.rect_filled(r, CornerRadius::same(4), Color32::from_black_alpha(100));
                p.line_segment([Pos2::new(r.center().x, r.top() - 2.0), Pos2::new(r.center().x, r.bottom() + 2.0)], Stroke::new(2.0_f32, Color32::from_rgb(0x4c, 0xc3, 0x8a)));
                if t.hz.is_some() {
                    let x = r.center().x + (cents / 50.0).clamp(-1.0, 1.0) * r.width() / 2.0;
                    p.rect_filled(egui::Rect::from_center_size(Pos2::new(x, r.center().y), Vec2::new(4.0, 14.0)), CornerRadius::same(2), if cents.abs() < 3.0 { Color32::from_rgb(0x4c, 0xc3, 0x8a) } else { Color32::WHITE });
                    ui.label(RichText::new(format!("{:.1} Hz · {:+.0}¢", t.hz.unwrap_or(0.0), cents)).small());
                }
            });
        }
        // controls: knobs first, then choices and switches
        let shown: Vec<usize> = (0..s.specs.len()).filter(|&i| expanded || i < 6).collect();
        let knobs: Vec<usize> = shown.iter().copied().filter(|&i| matches!(s.specs[i].look, Look::Knob { .. })).collect();
        let others: Vec<usize> = shown.iter().copied().filter(|&i| !matches!(s.specs[i].look, Look::Knob { .. })).collect();
        if s.kind != "tuner" || expanded {
            egui::Grid::new(("knobs", id)).num_columns(3).spacing([4.0, 2.0]).show(ui, |ui| {
                for (k, i) in knobs.into_iter().enumerate() {
                    knob(ui, c, st, s, i, ink);
                    if k % 3 == 2 {
                        ui.end_row();
                    }
                }
            });
        }
        for i in others {
            let spec = &s.specs[i];
            let v = s.value(i);
            ui.horizontal(|ui| {
                ui.label(RichText::new(&spec.label).small());
                match &spec.look {
                    Look::Switch => {
                        if ui.button(if v >= 0.5 { "On" } else { "Off" }).clicked() {
                            c.set(id, i, if v >= 0.5 { 0.0 } else { 1.0 });
                        }
                    }
                    Look::Choice { options } => {
                        egui::ComboBox::from_id_salt(("ch", id, i)).selected_text(options.get(v as usize).cloned().unwrap_or_default()).width(CARD_W - 90.0).show_ui(ui, |ui| {
                            for (k, o) in options.iter().enumerate() {
                                if ui.selectable_label(k == v as usize, o).clicked() {
                                    c.set(id, i, k as f32);
                                }
                            }
                        });
                    }
                    _ => {}
                }
            });
        }
        if s.specs.len() > 6 {
            if ui.small_button(if expanded { "Fewer controls" } else { "All controls" }).clicked() {
                if expanded {
                    st.expanded.remove(&id);
                } else {
                    st.expanded.insert(id);
                }
            }
        }
        if let Some(r) = c.readings.get(&id) {
            if matches!(s.kind.as_str(), "gate" | "compressor" | "rack_comp") {
                let (rr, _) = ui.allocate_exact_size(Vec2::new(CARD_W - 20.0, 4.0), Sense::hover());
                ui.painter().rect_filled(rr, CornerRadius::same(2), Color32::from_black_alpha(100));
                let mut f = rr;
                f.set_width(rr.width() * (r.reduction_db / 20.0).clamp(0.0, 1.0));
                ui.painter().rect_filled(f, CornerRadius::same(2), Color32::from_rgb(0xff, 0xd3, 0x6a));
            }
        }
        if let Some(note) = &s.note {
            ui.label(RichText::new(note).small().background_color(Color32::from_black_alpha(110)));
        }
        // the footswitch
        ui.vertical_centered(|ui| {
            let (r, resp) = ui.allocate_exact_size(Vec2::splat(46.0), Sense::click());
            let p = ui.painter();
            p.circle_filled(r.center() + Vec2::new(0.0, 3.0), 22.0, Color32::from_black_alpha(140));
            p.circle_filled(r.center(), 22.0, Color32::from_gray(if resp.hovered() { 200 } else { 170 }));
            p.circle_stroke(r.center(), 22.0, Stroke::new(1.5_f32, Color32::from_gray(80)));
            p.circle_filled(r.center(), 12.0, Color32::from_gray(225));
            if resp.on_hover_text(if s.on { "On: click to bypass" } else { "Bypassed: click to turn on" }).clicked() {
                c.toggle(id);
            }
            if let Some((cc, _)) = c.s.switches.iter().find(|t| t.1 == id) {
                ui.label(RichText::new(format!("CC {cc}")).small());
            }
        });
    }
}

fn pedal_menu(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState, s: &ouroboros_pedals::preset::SlotState) {
    ui.label(RichText::new(&s.name).strong());
    let names = preset::pedal_preset_names(&c.lib, &s.kind);
    if !names.is_empty() {
        ui.label(RichText::new("Presets").small().color(DIM));
        for n in names {
            if ui.button(&n).clicked() {
                c.load_pedal(s.id, &n);
                ui.close_menu();
            }
        }
    }
    ui.horizontal(|ui| {
        ui.add(egui::TextEdit::singleline(&mut st.pedal_name).hint_text("Preset name").desired_width(120.0));
        if ui.button("Save").clicked() && !st.pedal_name.trim().is_empty() {
            c.save_pedal(s.id, st.pedal_name.trim());
            st.pedal_name.clear();
            ui.close_menu();
        }
    });
    ui.separator();
    if ui.button("Learn footswitch (MIDI CC)").clicked() {
        c.learn = Some(Learn::Switch(s.id));
        st.error = Some("Press the footswitch now…".into());
        ui.close_menu();
    }
    if c.s.switches.iter().any(|t| t.1 == s.id) && ui.button("Clear footswitch").clicked() {
        c.clear_switch(s.id);
        ui.close_menu();
    }
}

/// A knob: drag up and down (Shift for fine), double-click for the default.
/// In assign mode a click puts it on (or takes it off) the chosen source.
fn knob(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState, s: &ouroboros_pedals::preset::SlotState, i: usize, ink: Color32) {
    let spec = &s.specs[i];
    let v = s.value(i);
    let (rect, resp) = ui.allocate_exact_size(Vec2::new(62.0, 70.0), Sense::click_and_drag());
    let center = Pos2::new(rect.center().x, rect.top() + 21.0);
    let u = spec.to_unit(v);
    if let Some(src) = st.assign {
        if resp.clicked() {
            c.toggle_target(src, s.id, &spec.key);
        }
    } else {
        if resp.dragged() {
            let fine = if ui.input(|i| i.modifiers.shift) { 0.2 } else { 1.0 };
            let nu = (u - resp.drag_delta().y / 170.0 * fine).clamp(0.0, 1.0);
            c.set(s.id, i, spec.from_unit(nu));
        }
        if resp.double_clicked() {
            c.set(s.id, i, spec.default);
        }
    }
    let p = ui.painter();
    let ang = |t: f32| (-135.0f32 + 270.0 * t).to_radians();
    let at = |a: f32, r: f32| center + Vec2::new(a.sin() * r, -a.cos() * r);
    let arc = |from: f32, to: f32| -> Vec<Pos2> { (0..=24).map(|k| at(ang(from + (to - from) * k as f32 / 24.0), 17.0)).collect() };
    p.add(egui::Shape::line(arc(0.0, 1.0), Stroke::new(4.0_f32, Color32::from_black_alpha(90))));
    if u > 0.001 {
        p.add(egui::Shape::line(arc(0.0, u), Stroke::new(4.0_f32, ink.gamma_multiply(0.9))));
    }
    p.circle_filled(center, 11.5, Color32::from_rgb(0x1b, 0x1b, 0x1b));
    p.line_segment([center, at(ang(u), 9.5)], Stroke::new(2.5_f32, Color32::WHITE));
    if st.assign.is_some() {
        p.circle_stroke(center, 21.0, Stroke::new(1.5_f32, GOLD));
    }
    let tags: Vec<String> = (0..=MACROS).filter(|&src| c.target(src, s.id, &spec.key)).map(|src| if src == 0 { "EXP".into() } else { format!("M{src}") }).collect();
    if !tags.is_empty() {
        p.text(rect.right_top(), egui::Align2::RIGHT_TOP, tags.join(" "), egui::FontId::proportional(9.0), GOLD);
    }
    p.text(Pos2::new(rect.center().x, rect.top() + 46.0), egui::Align2::CENTER_TOP, &spec.label, egui::FontId::proportional(10.5), ink);
    p.text(Pos2::new(rect.center().x, rect.top() + 58.0), egui::Align2::CENTER_TOP, fmt(spec, v), egui::FontId::proportional(9.5), ink.gamma_multiply(0.75));
    resp.on_hover_text(format!("{}: {} (double-click to reset)", spec.label, fmt(spec, v)));
}

// ---------------------------------------------------------------- bottom bar

fn bottom_bar(ui: &mut egui::Ui, c: &mut Control, st: &mut UiState, params: &PedalboardParams, setter: &ParamSetter) {
    ui.horizontal(|ui| {
        ui.vertical(|ui| {
            ui.label(RichText::new("Expression pedal").strong());
            ui.add(ParamSlider::for_param(&params.expression, setter).with_width(160.0));
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("CC {}", c.s.expr_cc.map(|v| v.to_string()).unwrap_or("–".into()))).small().color(DIM));
                if ui.small_button(if c.learn == Some(Learn::Expression) { "Move the pedal…" } else { "Learn CC" }).clicked() {
                    c.learn = Some(Learn::Expression);
                }
            });
            if let Some((ch, cc, v)) = c.last_cc {
                ui.label(RichText::new(format!("Last MIDI: ch {} CC {cc} = {v}", ch + 1)).small().color(DIM));
            }
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.label(RichText::new("Macros (automate them in your DAW)").strong());
            egui::Grid::new("macros").num_columns(4).spacing([10.0, 4.0]).show(ui, |ui| {
                for m in 0..MACROS {
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("M{}", m + 1)).small());
                        ui.add(ParamSlider::for_param(&params.macros[m].value, setter).with_width(80.0));
                    });
                    if m % 4 == 3 {
                        ui.end_row();
                    }
                }
            });
        });
        ui.separator();
        ui.vertical(|ui| {
            ui.horizontal(|ui| {
                ui.label(RichText::new("Assign").strong());
                let txt = st.assign.map(src_name).unwrap_or_else(|| "Off".into());
                egui::ComboBox::from_id_salt("assign").selected_text(txt).width(110.0).show_ui(ui, |ui| {
                    if ui.selectable_label(st.assign.is_none(), "Off").clicked() {
                        st.assign = None;
                    }
                    for src in 0..=MACROS {
                        if ui.selectable_label(st.assign == Some(src), src_name(src)).clicked() {
                            st.assign = Some(src);
                        }
                    }
                });
                if st.assign.is_some() {
                    ui.label(RichText::new("click knobs to add or remove them").small().color(GOLD));
                }
            });
            egui::ScrollArea::vertical().max_height(78.0).id_salt("targets").show(ui, |ui| {
                if c.s.targets.is_empty() {
                    ui.label(RichText::new("Nothing assigned yet. Pick Expression or a macro above, then click knobs.").small().color(DIM));
                }
                let mut remove = None;
                let mut range = None;
                for (n, t) in c.s.targets.iter().enumerate() {
                    let Some(s) = c.s.slots.iter().find(|s| s.id == t.slot) else { continue };
                    let label = s.specs.iter().find(|p| p.key == t.key).map(|p| p.label.clone()).unwrap_or_default();
                    ui.horizontal(|ui| {
                        ui.label(RichText::new(format!("{} → {} · {}", src_name(t.src), s.name, label)).small());
                        let (mut h, mut to) = (t.heel, t.toe);
                        let a = ui.add(egui::DragValue::new(&mut h).range(0.0..=1.0).speed(0.01).prefix("from "));
                        let b = ui.add(egui::DragValue::new(&mut to).range(0.0..=1.0).speed(0.01).prefix("to "));
                        if a.changed() || b.changed() {
                            range = Some((n, h, to));
                        }
                        if ui.small_button("x").clicked() {
                            remove = Some(n);
                        }
                    });
                }
                if let Some((n, h, t)) = range {
                    c.set_range(n, h, t);
                }
                if let Some(n) = remove {
                    c.remove_target(n);
                }
            });
        });
    });
}
