use eframe::egui::{self, Frame, Margin, Rect, RichText, Stroke, Ui};

pub const GUTTER: i8 = 14;
pub const HEADER_HEIGHT: f32 = 46.0;

pub fn panel(fill: egui::Color32) -> Frame {
    Frame::new()
        .fill(fill)
        .inner_margin(Margin::symmetric(GUTTER, 0))
}

pub fn bounded<R>(ui: &mut Ui, contents: impl FnOnce(&mut Ui) -> R) -> R {
    let rect = ui.available_rect_before_wrap();
    // An unusually wide control can grow its child Ui, but must never resize a panel.
    let mut child = ui.new_child(egui::UiBuilder::new().max_rect(rect));
    child.set_clip_rect(ui.clip_rect().intersect(rect));
    ui.expand_to_include_rect(rect);
    contents(&mut child)
}

pub fn row<R>(ui: &mut egui::Ui, height: f32, add: impl FnOnce(&mut egui::Ui) -> R) -> R {
    let size = egui::vec2(ui.available_width().max(0.0), height);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(size);
            add(ui)
        },
    )
    .inner
}

pub fn header<R>(ui: &mut egui::Ui, title: &str, controls: impl FnOnce(&mut egui::Ui) -> R) -> R {
    row(ui, HEADER_HEIGHT, |ui| {
        ui.label(RichText::new(title).size(14.0).strong());
        ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), controls)
            .inner
    })
}

pub fn rule(ui: &mut egui::Ui, rect: Rect) {
    let y = ui.painter().round_to_pixel_center(rect.bottom());
    ui.painter().hline(
        rect.x_range(),
        y,
        Stroke::new(1.0_f32, ui.visuals().widgets.noninteractive.bg_stroke.color),
    );
}

pub fn label(ui: &mut egui::Ui, text: impl Into<egui::WidgetText>) -> egui::Response {
    ui.add(egui::Label::new(text).truncate())
}

pub fn table_row(ui: &Ui, width: f32, height: f32, index: usize, selected: bool) {
    if selected || !index.is_multiple_of(2) {
        let fill = if selected {
            ui.visuals().selection.bg_fill
        } else {
            ui.visuals().faint_bg_color
        };
        ui.painter().rect_filled(
            Rect::from_min_size(ui.cursor().min, egui::vec2(width, height)),
            0.0,
            fill,
        );
    }
}

pub fn cell_padding(width: f32) -> f32 {
    if width < 55.0 {
        4.0_f32.min(width * 0.25)
    } else {
        8.0
    }
}

pub fn table_cell(
    ui: &mut Ui,
    size: [f32; 2],
    text: impl Into<egui::WidgetText>,
    header: bool,
    sense: egui::Sense,
) -> egui::Response {
    let (rect, response) = ui.allocate_exact_size(egui::vec2(size[0], size[1]), sense);
    let text = text.into();
    response.widget_info(|| {
        egui::WidgetInfo::labeled(
            if sense.senses_click() {
                egui::WidgetType::Button
            } else {
                egui::WidgetType::Label
            },
            ui.is_enabled(),
            text.text(),
        )
    });
    let visuals = ui.style().interact(&response);
    if response.hovered() && sense.senses_click() || response.has_focus() {
        ui.painter().rect_filled(rect, 0.0, visuals.weak_bg_fill);
    }
    let padding = cell_padding(rect.width());
    let galley = text.into_galley(
        ui,
        Some(egui::TextWrapMode::Truncate),
        (rect.width() - 2.0 * padding).max(0.0),
        if header {
            egui::TextStyle::Small
        } else {
            egui::TextStyle::Body
        },
    );
    let pos = egui::pos2(
        rect.left() + padding,
        rect.center().y - galley.size().y * 0.5,
    );
    let color = if header {
        ui.visuals().weak_text_color()
    } else {
        visuals.text_color()
    };
    ui.painter().with_clip_rect(rect).galley(pos, galley, color);
    response
}
