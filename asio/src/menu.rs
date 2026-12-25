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
                let block = if v.choice.driver == d { v.choice.block } else { 0 };
                choose(Choice { driver: d, block });
            }
        }
        if let Some((info, run)) = &v.running {
            ui.separator();
            let ms = |frames: usize| frames as f64 / info.sample_rate * 1000.0;
            ui.menu_button(format!("Block size: {} samples ({:.1} ms)", run.block, ms(run.block)), |ui| {
                let mut size = |ui: &mut egui::Ui, block: usize, text: String| {
                    if ui.radio(v.choice.block == block, text).clicked() {
                        choose(Choice { driver: v.choice.driver.clone(), block });
                        ui.close_menu();
                    }
                };
                size(ui, 0, "The driver's own setting".into());
                for b in &info.blocks {
                    size(ui, *b, format!("{b} samples ({:.1} ms)", ms(*b)));
                }
            });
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
        assert!(run(app::View { choice: Choice { driver: "Gone".into(), block: 0 }, problem: "Gone isn't there".into(), ..Default::default() }) > 0);
    }
}
