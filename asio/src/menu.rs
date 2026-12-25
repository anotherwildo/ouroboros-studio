//! The apps' Audio menu.

use crate::app::{self, Choice};
use egui::{Color32, RichText};

/// The Audio button, for an app's top bar. Shows nothing in a plugin, or with no ASIO
/// driver installed.
pub fn audio(ui: &mut egui::Ui) {
    // the registry is quick to read, but not on every frame
    let id = egui::Id::new("ouroboros-asio-view");
    let now = ui.input(|i| i.time);
    let kept: Option<(f64, Option<app::View>)> = ui.data(|d| d.get_temp(id));
    let v = match kept {
        Some((at, v)) if now - at < 0.5 => v,
        _ => {
            let v = app::view();
            ui.data_mut(|d| d.insert_temp(id, (now, v.clone())));
            v
        }
    };
    let Some(v) = v else { return };
    if v.drivers.is_empty() && v.choice.driver.is_empty() {
        return;
    }
    contents(ui, &v, app::choose);
}

fn contents(ui: &mut egui::Ui, v: &app::View, mut choose: impl FnMut(Choice)) {
    let warn = Color32::from_rgb(0xe6, 0xa2, 0x3c);
    let label = if v.problem.is_empty() { RichText::new("Audio") } else { RichText::new("Audio !").color(warn) };
    ui.menu_button(label, |ui| {
        ui.set_min_width(280.0);
        ui.label(RichText::new("Audio driver").strong());
        if ui.radio(v.choice.driver.is_empty(), "Windows audio").clicked() && !v.choice.driver.is_empty() {
            choose(Choice::default());
        }
        let mut drivers = v.drivers.clone();
        if !v.choice.driver.is_empty() && !drivers.contains(&v.choice.driver) {
            drivers.push(v.choice.driver.clone());
        }
        for d in drivers {
            // clicking the chosen one again tries it again
            if ui.radio(v.choice.driver == d, format!("ASIO: {d}")).clicked() {
                choose(if v.choice.driver == d { v.choice.clone() } else { Choice { driver: d, ..Default::default() } });
            }
        }
        if let Some((info, run)) = &v.running {
            ui.separator();
            let ms = |frames: usize| frames as f64 / info.sample_rate * 1000.0;
            ui.menu_button(format!("Block size: {} samples ({:.1} ms)", run.block, ms(run.block)), |ui| {
                let mut size = |ui: &mut egui::Ui, block: usize, text: String| {
                    if ui.radio(v.choice.block == block, text).clicked() {
                        choose(Choice { block, ..v.choice.clone() });
                        ui.close_menu();
                    }
                };
                size(ui, 0, "The driver's own setting".into());
                for b in &info.blocks {
                    size(ui, *b, format!("{b} samples ({:.1} ms)", ms(*b)));
                }
            });
            // which of the interface's inputs and outputs, when there's a choice
            let name = |names: &[String], first: usize, n: usize| {
                let number = if n == 1 { format!("{}", first + 1) } else { format!("{} and {}", first + 1, first + 2) };
                let named: Vec<&str> = names.iter().skip(first).take(n).map(|x| x.as_str()).filter(|x| !x.is_empty()).collect();
                if named.is_empty() { number } else { format!("{number}  ({})", named.join(", ")) }
            };
            let (mut first, mut n) = v.choice.input;
            n = n.min(v.takes);
            if first + n > info.inputs {
                (first, n) = (0, info.inputs.min(v.takes).min(2));
            }
            if info.inputs > 1 && v.takes > 0 {
                let what = if n == 1 { "Input" } else { "Inputs" };
                ui.menu_button(format!("{what}: {}", name(&info.input_names, first, n)), |ui| {
                    egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                        let mut one = |ui: &mut egui::Ui, f: usize, k: usize| {
                            if ui.radio((first, n) == (f, k), name(&info.input_names, f, k)).clicked() {
                                choose(Choice { input: (f, k), ..v.choice.clone() });
                                ui.close_menu();
                            }
                        };
                        if v.takes > 1 {
                            ui.label(RichText::new("Two, left and right").small());
                            (0..info.inputs / 2).for_each(|p| one(ui, p * 2, 2));
                            ui.label(RichText::new("One, on both sides").small());
                        }
                        (0..info.inputs).for_each(|i| one(ui, i, 1));
                    });
                });
            }
            if info.outputs > 3 {
                let out = if v.choice.output + 2 > info.outputs { 0 } else { v.choice.output };
                ui.menu_button(format!("Outputs: {}", name(&info.output_names, out, 2)), |ui| {
                    for o in (0..info.outputs / 2).map(|p| p * 2) {
                        if ui.radio(out == o, name(&info.output_names, o, 2)).clicked() {
                            choose(Choice { output: o, ..v.choice.clone() });
                            ui.close_menu();
                        }
                    }
                });
            }
            if ui.button("Open the driver's settings…").clicked() {
                app::open_settings();
                ui.close_menu();
            }
            ui.label(RichText::new(format!("{:.0} Hz, {:.1} ms of delay in all, says the driver", info.sample_rate, ms(run.input_delay + run.output_delay))).small());
        }
        ui.separator();
        if !v.problem.is_empty() {
            ui.label(RichText::new(&v.problem).color(warn));
        }
        ui.label(RichText::new("ASIO is your interface's own driver, with the least delay for playing live. If it crackles, use a bigger block size.").small());
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn it_draws() {
        let ctx = egui::Context::default();
        let run = |v: app::View| {
            let out = ctx.run(egui::RawInput::default(), |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| contents(ui, &v, |_| {}));
            });
            out.shapes.len()
        };
        assert!(run(app::View { drivers: vec!["A".into()], ..Default::default() }) > 0);
        let info = crate::Info { name: "A".into(), inputs: 8, outputs: 4, input_names: vec!["Mic".into(); 8], sample_rate: 48000.0, blocks: vec![64], block: 64, ..Default::default() };
        let choice = Choice { driver: "A".into(), input: (7, 2), output: 9, ..Default::default() };
        assert!(run(app::View { choice, takes: 2, running: Some((info, crate::Running { block: 64, ..Default::default() })), ..Default::default() }) > 0);
        assert!(run(app::View { choice: Choice { driver: "Gone".into(), ..Default::default() }, problem: "Gone isn't there".into(), ..Default::default() }) > 0);
    }
}
