use eframe::egui::{self, Color32};

const LOGO: &[u8] = include_bytes!("../assets/vasilka.png");
const CONTROLS: &[u8] = include_bytes!("../assets/controls.png");
const ICONS: f32 = 16.0;

pub fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(LOGO).expect("valid Vasilka icon")
}

#[derive(Clone, Copy)]
pub enum Icon {
    Expand,
    Collapse,
    Libraries,
    Explore,
    Projects,
    Favorites,
    Tags,
    Settings,
    Play,
    Stop,
    Record,
    Loop,
    Infinity,
    Start,
    OneShot,
    Aspects,
}

pub struct Icons {
    logo: egui::TextureHandle,
    controls: egui::TextureHandle,
}

impl Icons {
    pub fn new(ctx: &egui::Context) -> Self {
        let load = |name, icon: egui::IconData| {
            let image = egui::ColorImage::from_rgba_unmultiplied(
                [icon.width as usize, icon.height as usize],
                &icon.rgba,
            );
            ctx.load_texture(name, image, egui::TextureOptions::LINEAR)
        };
        Self {
            logo: load("Vasilka logo", window_icon()),
            controls: load(
                "Vasilka toolbar icons",
                eframe::icon_data::from_png_bytes(CONTROLS).expect("valid controls atlas"),
            ),
        }
    }

    pub fn logo(&self) -> egui::Image<'static> {
        egui::Image::new((self.logo.id(), egui::Vec2::splat(22.0)))
    }

    pub fn button(
        &self,
        ui: &egui::Ui,
        icon: Icon,
        label: &'static str,
        show_label: bool,
        active: bool,
    ) -> egui::Button<'static> {
        let color = if active {
            ui.visuals().selection.stroke.color
        } else {
            ui.visuals().text_color()
        };
        let image = self.image(icon, color).alt_text(label);
        if show_label {
            egui::Button::image_and_text(image, label)
        } else {
            egui::Button::image(image)
        }
        .selected(active)
    }

    fn image(&self, icon: Icon, color: Color32) -> egui::Image<'static> {
        let index = icon as usize as f32;
        let uv = egui::Rect::from_min_max(
            egui::pos2(index / ICONS, 0.0),
            egui::pos2((index + 1.0) / ICONS, 1.0),
        );
        egui::Image::new((self.controls.id(), egui::Vec2::splat(18.0)))
            .uv(uv)
            .tint(color)
    }
}
