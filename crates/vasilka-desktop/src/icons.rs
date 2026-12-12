use eframe::egui::{
    self, Align2, Color32, Pos2, Rect, Response, Sense, Shape, Stroke, Ui, Vec2, WidgetInfo,
    WidgetType,
};

const LOGO: &[u8] = include_bytes!("../assets/vasilka.png");

pub fn window_icon() -> egui::IconData {
    eframe::icon_data::from_png_bytes(LOGO).expect("valid Vasilka icon")
}

#[derive(Clone, Copy)]
pub enum Icon {
    Expand,
    Collapse,
    ExpandTools,
    CollapseTools,
    Libraries,
    Projects,
    Tags,
    Settings,
    Play,
    Stop,
    Loop,
    Infinity,
    Start,
    OneShot,
    ZoomFit,
    ZoomSelection,
    ZoomStart,
    ZoomEnd,
    Aspects,
    Edit,
    Crop,
    Fade,
    Equalizer,
    Noise,
    Dynamics,
    Macro,
    Envelopes,
    Close,
    AddFolder,
    CollapseFolders,
    Similar,
    Filters,
    Random,
    Clear,
    Check,
    Plus,
    Minus,
    Reset,
    Wave,
    ChevronRight,
    ChevronDown,
}

#[derive(Clone, Copy)]
pub enum Rail {
    Navigation,
    Edit,
}

impl Rail {
    const ICON_WIDTH: f32 = 55.0;
    const LABEL_INSET: f32 = 49.0;
    const PADDING: f32 = 14.0;

    pub fn width(
        self,
        ctx: &egui::Context,
        expanded: bool,
        labels: impl IntoIterator<Item = &'static str>,
    ) -> f32 {
        if !expanded {
            return Self::ICON_WIDTH;
        }
        let font = egui::TextStyle::Button.resolve(&ctx.style());
        ctx.fonts_mut(|fonts| {
            let measure = |label: &str| {
                fonts
                    .layout_no_wrap(label.to_owned(), font.clone(), Color32::WHITE)
                    .size()
                    .x
            };
            let longest = labels.into_iter().map(measure).fold(0.0, f32::max);
            let inset = match self {
                Self::Navigation => Self::LABEL_INSET,
                Self::Edit => Self::PADDING,
            };
            (inset + longest + Self::PADDING).ceil()
        })
    }
}

impl Icon {
    pub fn button(self, ui: &mut Ui, label: &str, active: bool, enabled: bool) -> Response {
        ui.add_enabled_ui(enabled, |ui| {
            self.interact(ui, label, active, Vec2::splat(28.0), Sense::click())
        })
        .inner
        .on_hover_text(label)
    }

    pub fn interact(
        self,
        ui: &mut Ui,
        label: &str,
        active: bool,
        size: Vec2,
        sense: Sense,
    ) -> Response {
        let (rect, response) = ui.allocate_exact_size(size, sense);
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), active, label)
        });
        if ui.is_rect_visible(rect) {
            let visuals = ui.style().interact(&response);
            if response.hovered() || response.has_focus() || active {
                ui.painter().rect_filled(
                    rect.shrink(2.0),
                    5.0,
                    if active {
                        ui.visuals().selection.bg_fill
                    } else {
                        visuals.weak_bg_fill
                    },
                );
            }
            let color = if active && response.enabled() {
                ui.visuals().hyperlink_color
            } else {
                visuals.text_color()
            };
            self.draw(ui, rect.center(), 17.0, color);
        }
        response
    }

    pub fn navigation(self, ui: &mut Ui, label: &str, expanded: bool, active: bool) -> Response {
        self.rail_button(ui, label, Rail::Navigation, expanded, active)
    }

    pub fn edit_tool(self, ui: &mut Ui, label: &str, expanded: bool, active: bool) -> Response {
        self.rail_button(ui, label, Rail::Edit, expanded, active)
    }

    fn rail_button(
        self,
        ui: &mut Ui,
        label: &str,
        rail: Rail,
        expanded: bool,
        active: bool,
    ) -> Response {
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 40.0), Sense::click());
        response.widget_info(|| {
            WidgetInfo::selected(WidgetType::Button, ui.is_enabled(), active, label)
        });
        let color = if !ui.is_enabled() {
            ui.visuals().weak_text_color().gamma_multiply(0.58)
        } else if active {
            ui.visuals().hyperlink_color
        } else if response.hovered() || response.has_focus() {
            ui.visuals().strong_text_color()
        } else {
            ui.visuals().weak_text_color()
        };
        let edit = matches!(rail, Rail::Edit);
        let toggle = matches!(self, Self::ExpandTools | Self::CollapseTools);
        if !edit || !expanded || toggle {
            let icon_x = if edit {
                rect.right() - 27.0
            } else {
                rect.left() + 27.0
            };
            self.draw(ui, Pos2::new(icon_x, rect.center().y), 21.0, color);
        }
        if active || response.has_focus() {
            let x = rect.left() + 2.0;
            ui.painter().vline(
                x,
                (rect.center().y - 9.0)..=(rect.center().y + 9.0),
                Stroke::new(2.0_f32, color),
            );
        }
        if expanded && !toggle {
            let inset = if edit {
                Rail::PADDING
            } else {
                Rail::LABEL_INSET
            };
            ui.painter().text(
                Pos2::new(rect.left() + inset, rect.center().y),
                Align2::LEFT_CENTER,
                label,
                egui::TextStyle::Button.resolve(ui.style()),
                color,
            );
        }
        response.on_hover_text(label)
    }

    pub fn draw(self, ui: &Ui, center: Pos2, size: f32, color: Color32) {
        let scale = size / 24.0;
        let pos = |x, y| center + Vec2::new((x - 12.0) * scale, (y - 12.0) * scale);
        let painter = ui.painter();
        let stroke = Stroke::new(1.7 * scale, color);
        let line = |points: &[(f32, f32)]| {
            painter.add(Shape::line(
                points.iter().map(|&(x, y)| pos(x, y)).collect(),
                stroke,
            ));
        };
        let outline = |x1, y1, x2, y2| {
            painter.rect_stroke(
                Rect::from_min_max(pos(x1, y1), pos(x2, y2)),
                2.0 * scale,
                stroke,
                egui::StrokeKind::Middle,
            );
        };
        let circle = |x, y, r| painter.circle_stroke(pos(x, y), r * scale, stroke);
        let folder = &[
            (3., 20.),
            (3., 5.),
            (9., 5.),
            (12., 8.),
            (21., 8.),
            (21., 20.),
            (3., 20.),
        ];
        match self {
            Self::Expand | Self::Collapse => {
                outline(3., 4., 21., 20.);
                line(&[(9., 4.), (9., 20.)]);
                if matches!(self, Self::Expand) {
                    line(&[(13., 9.), (16., 12.), (13., 15.)]);
                } else {
                    line(&[(16., 9.), (13., 12.), (16., 15.)]);
                }
            }
            Self::ExpandTools | Self::CollapseTools => {
                outline(3., 4., 21., 20.);
                line(&[(15., 4.), (15., 20.)]);
                if matches!(self, Self::ExpandTools) {
                    line(&[(11., 9.), (8., 12.), (11., 15.)]);
                } else {
                    line(&[(8., 9.), (11., 12.), (8., 15.)]);
                }
            }
            Self::Libraries => {
                outline(3., 4., 7., 20.);
                outline(10., 4., 14., 20.);
                line(&[(17., 5.), (21., 20.)]);
            }
            Self::AddFolder => {
                line(folder);
                line(&[(9., 14.), (15., 14.)]);
                line(&[(12., 11.), (12., 17.)]);
            }
            Self::Projects => {
                outline(3., 4., 21., 20.);
                line(&[(3., 9.), (21., 9.)]);
                line(&[(8., 13.), (8., 17.)]);
                line(&[(12., 12.), (12., 17.)]);
                line(&[(16., 14.), (16., 17.)]);
            }
            Self::Tags => {
                line(&[
                    (3., 4.),
                    (12., 4.),
                    (21., 13.),
                    (13., 21.),
                    (3., 11.),
                    (3., 4.),
                ]);
                circle(7.5, 8.5, 1.3);
            }
            Self::Settings => {
                line(&[
                    (10., 3.),
                    (14., 3.),
                    (15., 6.),
                    (17., 7.),
                    (20., 7.),
                    (22., 11.),
                    (20., 13.),
                    (20., 15.),
                    (21., 18.),
                    (17., 21.),
                    (14., 20.),
                    (12., 21.),
                    (10., 22.),
                    (6., 20.),
                    (6., 17.),
                    (4., 15.),
                    (2., 14.),
                    (2., 10.),
                    (5., 9.),
                    (6., 7.),
                    (6., 5.),
                    (10., 3.),
                ]);
                circle(12., 12., 3.2);
            }
            Self::Play => {
                painter.add(Shape::convex_polygon(
                    vec![pos(7., 4.), pos(20., 12.), pos(7., 20.)],
                    color,
                    Stroke::NONE,
                ));
            }
            Self::OneShot => line(&[
                (2., 15.),
                (7., 15.),
                (10., 4.),
                (14., 20.),
                (17., 15.),
                (22., 15.),
            ]),
            Self::ZoomFit | Self::ZoomSelection => {
                for (left, sign) in [(3., 1.), (21., -1.)] {
                    line(&[(left + sign * 4., 4.), (left, 4.), (left, 8.)]);
                    line(&[(left + sign * 4., 20.), (left, 20.), (left, 16.)]);
                }
                if matches!(self, Self::ZoomFit) {
                    line(&[(3., 12.), (21., 12.)]);
                    line(&[(6., 9.), (3., 12.), (6., 15.)]);
                    line(&[(18., 9.), (21., 12.), (18., 15.)]);
                } else {
                    outline(8., 8., 16., 16.);
                }
            }
            Self::ZoomStart | Self::ZoomEnd => {
                let (edge, sign) = if matches!(self, Self::ZoomStart) {
                    (4., 1.)
                } else {
                    (20., -1.)
                };
                line(&[(edge, 4.), (edge, 20.)]);
                line(&[(edge + sign * 15., 12.), (edge + sign * 4., 12.)]);
                line(&[
                    (edge + sign * 8., 8.),
                    (edge + sign * 4., 12.),
                    (edge + sign * 8., 16.),
                ]);
            }
            Self::Plus | Self::Minus => {
                line(&[(5., 12.), (19., 12.)]);
                if matches!(self, Self::Plus) {
                    line(&[(12., 5.), (12., 19.)]);
                }
            }
            Self::Reset => {
                line(&[
                    (5., 9.),
                    (9., 5.),
                    (15., 5.),
                    (20., 9.),
                    (20., 15.),
                    (16., 19.),
                    (10., 19.),
                    (6., 16.),
                ]);
                line(&[(4., 4.), (4., 10.), (10., 10.)]);
            }
            Self::Stop => {
                painter.rect_filled(Rect::from_min_max(pos(6., 6.), pos(18., 18.)), 1.0, color);
            }
            Self::Loop => {
                line(&[(4., 10.), (4., 7.), (6., 5.), (18., 5.), (21., 8.)]);
                line(&[(21., 4.), (21., 8.), (17., 8.)]);
                line(&[(20., 14.), (20., 17.), (18., 19.), (6., 19.), (3., 16.)]);
                line(&[(3., 20.), (3., 16.), (7., 16.)]);
            }
            Self::Infinity => line(&[
                (12., 12.),
                (8., 8.),
                (5., 8.),
                (3., 10.),
                (3., 14.),
                (5., 16.),
                (8., 16.),
                (16., 8.),
                (19., 8.),
                (21., 10.),
                (21., 14.),
                (19., 16.),
                (16., 16.),
                (12., 12.),
            ]),
            Self::Start => {
                line(&[(5., 5.), (5., 19.)]);
                line(&[(18., 6.), (9., 12.), (18., 18.), (18., 6.)]);
            }
            Self::Aspects => {
                line(&[(4., 4.), (4., 20.), (21., 20.)]);
                for (x, y) in [(8., 13.), (12., 7.), (16., 10.), (20., 4.)] {
                    line(&[(x, y), (x, 16.)]);
                }
            }
            Self::Filters => {
                line(&[
                    (3., 5.),
                    (21., 5.),
                    (14., 13.),
                    (14., 19.),
                    (10., 21.),
                    (10., 13.),
                    (3., 5.),
                ]);
            }
            Self::Edit => {
                for (y, x) in [(5., 9.), (12., 15.), (19., 7.)] {
                    line(&[(3., y), (x - 2., y)]);
                    line(&[(x + 2., y), (21., y)]);
                    circle(x, y, 2.);
                }
            }
            Self::Crop => {
                line(&[(7., 3.), (7., 17.), (21., 17.)]);
                line(&[(3., 7.), (17., 7.), (17., 21.)]);
            }
            Self::Fade => {
                line(&[(4., 4.), (4., 20.), (21., 20.)]);
                line(&[(6., 16.), (10., 15.), (14., 12.), (18., 7.), (21., 5.)]);
            }
            Self::Equalizer => {
                line(&[
                    (3., 17.),
                    (6., 17.),
                    (10., 8.),
                    (14., 8.),
                    (18., 14.),
                    (21., 14.),
                ]);
                circle(12., 8., 1.7);
            }
            Self::Noise => {
                for (x, y) in [
                    (4., 8.),
                    (4., 16.),
                    (8., 12.),
                    (12., 6.),
                    (12., 18.),
                    (16., 9.),
                    (16., 15.),
                    (20., 12.),
                ] {
                    painter.circle_filled(pos(x, y), 1.0 * scale, color);
                }
            }
            Self::Dynamics => {
                line(&[(4., 4.), (4., 20.), (21., 20.)]);
                line(&[(7., 17.), (14., 10.), (21., 8.)]);
            }
            Self::Macro => {
                for (x, y) in [(4., 4.), (14., 4.), (4., 14.), (14., 14.)] {
                    outline(x, y, x + 6., y + 6.);
                }
            }
            Self::Envelopes => {
                line(&[(3., 17.), (8., 7.), (15., 12.), (21., 5.)]);
                for (x, y) in [(3., 17.), (8., 7.), (15., 12.), (21., 5.)] {
                    painter.circle_filled(pos(x, y), 2.0 * scale, color);
                }
            }
            Self::Close | Self::Clear => {
                line(&[(6., 6.), (18., 18.)]);
                line(&[(18., 6.), (6., 18.)]);
            }
            Self::Similar => {
                circle(9., 9., 5.);
                circle(15., 15., 5.);
            }
            Self::Random => {
                line(&[(3., 6.), (7., 6.), (17., 18.), (21., 18.)]);
                line(&[(3., 18.), (7., 18.), (9., 16.)]);
                line(&[(14., 9.), (17., 6.), (21., 6.)]);
                line(&[(18., 3.), (21., 6.), (18., 9.)]);
                line(&[(18., 15.), (21., 18.), (18., 21.)]);
            }
            Self::Check => line(&[(5., 12.), (10., 17.), (20., 7.)]),
            Self::Wave => line(&[
                (2., 12.),
                (5., 12.),
                (8., 5.),
                (12., 20.),
                (16., 4.),
                (19., 12.),
                (22., 12.),
            ]),
            Self::CollapseFolders => {
                line(&[
                    (3., 11.),
                    (3., 6.),
                    (9., 6.),
                    (11., 8.),
                    (21., 8.),
                    (21., 11.),
                ]);
                line(&[(3., 17.), (21., 17.)]);
                line(&[(8., 13.), (12., 9.), (16., 13.)]);
                line(&[(8., 22.), (12., 18.), (16., 22.)]);
            }
            Self::ChevronRight => line(&[(9., 6.), (15., 12.), (9., 18.)]),
            Self::ChevronDown => line(&[(6., 9.), (12., 15.), (18., 9.)]),
        }
    }
}
