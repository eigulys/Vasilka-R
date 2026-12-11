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
struct Palette {
    id: usize,
    name: &'static str,
    background: u32,
    panel: u32,
    accent: u32,
    foreground: u32,
    dark: bool,
}

// Keep the saved IDs used by earlier workspaces.
const PALETTES: [Palette; 4] = [
    Palette {
        id: 3,
        name: "Warm graphite",
        background: 0x24211d,
        panel: 0x302c25,
        accent: 0xeab17a,
        foreground: 0xf7ecda,
        dark: true,
    },
    Palette {
        id: 0,
        name: "Midnight teal",
        background: 0x17191c,
        panel: 0x1d1f23,
        accent: 0x7adac3,
        foreground: 0xe6e8eb,
        dark: true,
    },
    Palette {
        id: 6,
        name: "Daylight",
        background: 0xf2f5f8,
        panel: 0xe3e9ee,
        accent: 0x066c68,
        foreground: 0x17222a,
        dark: false,
    },
    Palette {
        id: 9,
        name: "Just gray",
        background: 0x202730,
        panel: 0x38414c,
        accent: 0x52d5e0,
        foreground: 0xe9edf2,
        dark: true,
    },
];

const BOLD: &str = "Liberation Sans Bold";

pub fn install_fonts(ctx: &egui::Context) {
    let mut fonts = egui::FontDefinitions::default();
    fonts.font_data.insert(
        BOLD.into(),
        egui::FontData::from_static(include_bytes!("../assets/LiberationSans-Bold.ttf")).into(),
    );
    let mut family = fonts.families[&egui::FontFamily::Proportional].clone();
    family.insert(0, BOLD.into());
    fonts
        .families
        .insert(egui::FontFamily::Name(BOLD.into()), family);
    ctx.set_fonts(fonts);
}

pub fn preferences_heading(text: &str) -> RichText {
    RichText::new(text)
        .family(egui::FontFamily::Name(BOLD.into()))
        .strong()
}

fn rgb(value: u32) -> Color32 {
    Color32::from_rgb((value >> 16) as u8, (value >> 8) as u8, value as u8)
}

impl Appearance {
    fn palette(&self) -> &Palette {
        let id = match self.palette {
            5 | 7 | 8 => 6,
            id => id,
        };
        PALETTES
            .iter()
            .find(|palette| palette.id == id)
            .unwrap_or(&PALETTES[1])
    }

    pub fn apply(&self, ctx: &egui::Context) {
        let Palette {
            background,
            panel,
            accent,
            foreground,
            dark,
            ..
        } = *self.palette();
        let mut visuals = if dark {
            egui::Visuals::dark()
        } else {
            egui::Visuals::light()
        };
        let surface = |amount: f32| rgb(panel).lerp_to_gamma(rgb(foreground), amount);
        visuals.panel_fill = rgb(background);
        visuals.window_fill = rgb(panel);
        visuals.extreme_bg_color = if dark {
            rgb(background).gamma_multiply(0.80)
        } else {
            surface(0.015)
        };
        visuals.faint_bg_color = surface(0.035);
        visuals.override_text_color = Some(rgb(foreground));
        visuals.weak_text_color = Some(surface(if dark { 0.61 } else { 0.66 }));
        visuals.hyperlink_color = rgb(accent);
        visuals.selection.bg_fill = rgb(panel).lerp_to_gamma(rgb(accent), 0.18);
        visuals.text_edit_bg_color = Some(surface(0.055));
        visuals.selection.stroke.color = rgb(foreground);
        let divider = egui::Stroke::new(1.0_f32, surface(if dark { 0.14 } else { 0.20 }));
        visuals.widgets.noninteractive.bg_stroke = divider;
        visuals.window_stroke = divider;
        let radius = CornerRadius::same([6, 3, 2][self.skin.min(2)]);
        for (widgets, fill) in [
            (&mut visuals.widgets.inactive, 0.07),
            (&mut visuals.widgets.hovered, 0.14),
            (&mut visuals.widgets.active, 0.20),
            (&mut visuals.widgets.open, 0.14),
        ] {
            widgets.corner_radius = radius;
            widgets.bg_fill = surface(fill);
            widgets.weak_bg_fill = surface(fill);
            widgets.bg_stroke = egui::Stroke::NONE;
            widgets.expansion = 0.0;
        }
        visuals.window_corner_radius = radius;
        visuals.menu_corner_radius = radius;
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
                .selected_text(self.palette().name)
                .show_ui(ui, |ui| {
                    for Palette {
                        id, name, accent, ..
                    } in PALETTES
                    {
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
