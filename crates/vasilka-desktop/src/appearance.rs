use eframe::egui::{self, Color32, CornerRadius, RichText};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Appearance {
    skin: usize,
    palette: usize,
    font: f32,
}

impl Default for Appearance {
    fn default() -> Self {
        Self {
            skin: 0,
            palette: 0,
            font: 14.0,
        }
    }
}

const SKINS: [&str; 3] = ["Modern Studio", "Tactile Hardware", "Compact Pro DAW"];
const PALETTES: [(&str, u32, u32, u32, u32); 9] = [
    ("Midnight teal", 0x15191e, 0x1d2229, 0x52d3b7, 0xe3eaf0),
    ("Slate blue", 0x18202d, 0x222e40, 0x86b4ff, 0xe2edff),
    ("Lavender dusk", 0x221b2c, 0x30263b, 0xc0a1f2, 0xf1e8fa),
    ("Warm graphite", 0x24211d, 0x302c25, 0xeab17a, 0xf7ecda),
    ("Forest console", 0x1a241e, 0x263328, 0x9ccc83, 0xe1eede),
    ("Clay", 0xf4eade, 0xeae0d4, 0xa14627, 0x292119),
    ("Daylight", 0xf2f5f8, 0xe3e9ee, 0x066c68, 0x17222a),
    ("Clear lilac", 0xf1edf5, 0xe8e0ef, 0x6a489b, 0x241d2a),
    ("Ice blue", 0xe8f0f3, 0xdae7ec, 0x185b80, 0x172731),
];

fn rgb(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

impl Appearance {
    pub fn apply(&self, ctx: &egui::Context) {
        let (_, background, panel, accent, foreground) =
            PALETTES[self.palette.min(PALETTES.len() - 1)];
        let dark = self.palette < 5;
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let shade = |mix: f32| {
            eframe::egui::lerp(
                egui::Rgba::from(rgb(background))..=egui::Rgba::from(rgb(accent)),
                mix,
            )
            .into()
        };
        visuals.panel_fill = rgb(background);
        visuals.window_fill = rgb(panel);
        visuals.extreme_bg_color = shade(if dark { 0.027 } else { 0.045 });
        visuals.faint_bg_color = shade(0.06);
        visuals.override_text_color = Some(rgb(foreground));
        visuals.selection.bg_fill = shade(if dark { 0.32 } else { 0.22 });
        visuals.selection.stroke.color = rgb(foreground);
        let radius = CornerRadius::same([6, 3, 2][self.skin.min(2)]);
        visuals.widgets.inactive.corner_radius = radius;
        visuals.widgets.hovered.corner_radius = radius;
        visuals.widgets.active.corner_radius = radius;
        visuals.widgets.inactive.weak_bg_fill = shade(if dark { 0.12 } else { 0.085 });
        visuals.widgets.hovered.weak_bg_fill = shade(0.21);
        visuals.widgets.active.weak_bg_fill = shade(0.32);
        visuals.window_corner_radius = radius;
        ctx.set_visuals(visuals);
        ctx.style_mut(|style| {
            style.spacing.item_spacing = egui::vec2(
                [8.0, 7.0, 5.0][self.skin.min(2)],
                [6.0, 5.0, 3.0][self.skin.min(2)],
            );
            style.spacing.interact_size.y = [25.0, 26.0, 22.0][self.skin.min(2)];
            style.spacing.button_padding = egui::vec2([6.0, 7.0, 4.0][self.skin.min(2)], 3.0);
            let font = self.font.clamp(10.0, 22.0);
            for (kind, delta) in [
                (egui::TextStyle::Body, 0.0),
                (egui::TextStyle::Button, -0.5),
                (egui::TextStyle::Small, -2.0),
                (egui::TextStyle::Heading, 5.0),
            ] {
                style
                    .text_styles
                    .insert(kind, egui::FontId::proportional(font + delta));
            }
        });
    }

    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        let before = self.clone();
        ui.horizontal_wrapped(|ui| {
            ui.label("Skin");
            egui::ComboBox::from_id_salt("skin")
                .selected_text(SKINS[self.skin.min(2)])
                .show_ui(ui, |ui| {
                    for (id, name) in SKINS.into_iter().enumerate() {
                        ui.selectable_value(&mut self.skin, id, name);
                    }
                });
            ui.label("Palette");
            egui::ComboBox::from_id_salt("palette")
                .selected_text(PALETTES[self.palette.min(8)].0)
                .show_ui(ui, |ui| {
                    for (id, (name, _, _, accent, _)) in PALETTES.into_iter().enumerate() {
                        ui.selectable_value(
                            &mut self.palette,
                            id,
                            RichText::new(name).color(rgb(accent)),
                        );
                    }
                });
        });
        ui.add(
            egui::DragValue::new(&mut self.font)
                .range(10.0..=22.0)
                .speed(0.2)
                .prefix("UI font "),
        );
        *self != before
    }

    pub fn scale_font(&mut self, delta: f32) {
        self.font = (self.font + delta).clamp(10.0, 22.0);
    }
}
