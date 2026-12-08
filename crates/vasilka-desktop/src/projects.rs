use std::{
    collections::{BTreeMap, HashMap},
    path::PathBuf,
};

use eframe::egui;
use serde_json::{Map, Value, json};
use vasilka_catalog::{Project, ProjectChange, ProjectItem};

#[derive(Default)]
pub struct Projects {
    pub records: Vec<Project>,
    pub current: Option<i64>,
    pub item: Option<i64>,
    pub clipboard: Option<(i64, i64)>,
    dialog: Option<Dialog>,
    create_files: Vec<PathBuf>,
    pub presets: BTreeMap<String, Map<String, Value>>,
    preset_name: String,
}

enum Dialog {
    Project {
        id: Option<i64>,
        name: String,
        target: Option<PathBuf>,
        auto: bool,
        options: Map<String, Value>,
    },
    Item {
        project: i64,
        item: Option<i64>,
        parent: Option<i64>,
        name: String,
        color: String,
    },
    Folder {
        project: i64,
        item: i64,
        options: Map<String, Value>,
    },
    Delete(i64, String),
}

#[derive(Default)]
pub struct Response {
    pub change: Option<ProjectChange>,
    pub preview: Option<PathBuf>,
    pub add_selected: bool,
    pub drag: Option<PathBuf>,
    pub similar: Option<PathBuf>,
}

impl Projects {
    pub fn replace(&mut self, records: Vec<Project>, preferred: Option<i64>) {
        let current = preferred
            .filter(|id| records.iter().any(|p| p.id == *id))
            .or(self
                .current
                .filter(|id| records.iter().any(|p| p.id == *id)))
            .or(records.first().map(|p| p.id));
        if current != self.current
            || !records
                .iter()
                .any(|p| Some(p.id) == current && p.items.iter().any(|i| Some(i.id) == self.item))
        {
            self.item = None;
        }
        self.current = current;
        self.records = records;
    }

    pub fn destination(&self) -> Option<(i64, Option<i64>)> {
        let current = self.current?;
        let item = self
            .records
            .iter()
            .find(|p| p.id == current)?
            .items
            .iter()
            .find(|i| Some(i.id) == self.item);
        Some((
            current,
            item.and_then(|i| {
                if i.source.is_some() {
                    i.parent_id
                } else {
                    Some(i.id)
                }
            }),
        ))
    }

    pub fn create(&mut self) {
        self.create_files.clear();
        self.dialog = Some(Dialog::Project {
            id: None,
            name: String::new(),
            target: None,
            auto: false,
            options: Map::new(),
        });
    }

    pub fn create_with_files(&mut self, paths: Vec<PathBuf>) {
        self.create();
        self.create_files = paths;
    }

    pub fn paste(&self) -> Option<ProjectChange> {
        let (source, item) = self.clipboard?;
        let (dest, parent) = self.destination()?;
        Some(ProjectChange::CopyItem(source, item, dest, parent))
    }

    pub fn export(&self) -> Option<ProjectChange> {
        let id = self.current?;
        rfd::FileDialog::new()
            .pick_folder()
            .map(|folder| ProjectChange::Export(id, Some(folder)))
    }

    pub fn show(&mut self, ctx: &egui::Context) -> Response {
        let mut response = Response::default();
        egui::SidePanel::left("projects")
            .default_width(260.0)
            .width_range(205.0..=380.0)
            .show(ctx, |ui| {
                ui.heading("Projects");
                ui.horizontal_wrapped(|ui| {
                    if ui.button("New…").clicked() {
                        self.create();
                    }
                    if ui.button("Import…").clicked()
                        && let Some(path) = rfd::FileDialog::new()
                            .add_filter("Vasilka project", &["json"])
                            .pick_file()
                    {
                        response.change = Some(ProjectChange::Import(path));
                    }
                    if ui
                        .add_enabled(self.current.is_some(), egui::Button::new("Export…"))
                        .clicked()
                    {
                        response.change = self.export();
                    }
                });
                let old = self.current;
                egui::ComboBox::from_id_salt("active-project")
                    .selected_text(
                        self.records
                            .iter()
                            .find(|p| Some(p.id) == self.current)
                            .map_or("Choose a project", |p| p.name.as_str()),
                    )
                    .show_ui(ui, |ui| {
                        for project in &self.records {
                            ui.selectable_value(&mut self.current, Some(project.id), &project.name);
                        }
                    });
                if old != self.current {
                    self.item = None;
                }
                let Some((id, parent)) = self.destination() else {
                    return;
                };
                let project = self.records.iter().find(|p| p.id == id).unwrap();
                ui.horizontal_wrapped(|ui| {
                    if ui.button("Add sample").clicked() {
                        response.add_selected = true;
                    }
                    if ui.button("Folder…").clicked() {
                        self.dialog = Some(Dialog::Item {
                            project: id,
                            item: None,
                            parent,
                            name: String::new(),
                            color: String::new(),
                        });
                    }
                    ui.menu_button("More", |ui| {
                        if ui.button("Project options…").clicked() {
                            self.dialog = Some(Dialog::Project {
                                id: Some(id),
                                name: project.name.clone(),
                                target: project.target.clone(),
                                auto: project.auto_export,
                                options: project.options.clone(),
                            });
                            ui.close();
                        }
                        if ui.button("Add files…").clicked() {
                            if let Some(paths) = rfd::FileDialog::new().pick_files() {
                                response.change = Some(ProjectChange::AddFiles(id, parent, paths));
                            }
                            ui.close();
                        }
                        if ui
                            .add_enabled(
                                self.clipboard.is_some(),
                                egui::Button::new("Paste reference"),
                            )
                            .clicked()
                        {
                            let (source, item) = self.clipboard.unwrap();
                            response.change =
                                Some(ProjectChange::CopyItem(source, item, id, parent));
                            ui.close();
                        }
                        for (label, offset) in [("Move project up", -1), ("Move project down", 1)] {
                            if ui.button(label).clicked() {
                                response.change = Some(ProjectChange::Reorder(id, offset));
                                ui.close();
                            }
                        }
                        if ui.button("Delete project…").clicked() {
                            self.dialog = Some(Dialog::Delete(id, project.name.clone()));
                            ui.close();
                        }
                    });
                });
                ui.separator();
                let root = ui.selectable_label(self.item.is_none(), "Project root");
                if root.clicked() {
                    self.item = None;
                }
                if let Some(item) = root.dnd_release_payload::<i64>() {
                    response.change = Some(ProjectChange::Move(id, *item, None));
                }
                let mut tree = HashMap::<_, Vec<_>>::new();
                for item in &project.items {
                    tree.entry(item.parent_id).or_default().push(item);
                }
                egui::ScrollArea::vertical().show(ui, |ui| {
                    let mut view = Tree {
                        id,
                        tree,
                        selected: &mut self.item,
                        dialog: &mut self.dialog,
                        clipboard: &mut self.clipboard,
                        response: &mut response,
                    };
                    view.rows(ui, None, 0, None);
                });
            });
        self.modal(ctx, &mut response);
        response
    }

    fn modal(&mut self, ctx: &egui::Context, response: &mut Response) {
        let Some(dialog) = &mut self.dialog else {
            return;
        };
        let title = match dialog {
            Dialog::Project { id: None, .. } => "New project",
            Dialog::Project { .. } => "Project options",
            Dialog::Item { item: None, .. } => "New folder",
            Dialog::Item { .. } => "Edit project item",
            Dialog::Folder { .. } => "Folder export options",
            Dialog::Delete(..) => "Delete project",
        };
        let mut close = false;
        egui::Modal::new(egui::Id::new("project-dialog")).show(ctx, |ui| {
            ui.set_min_width(360.0);
            ui.heading(title);
            let mut can_save = true;
            match &mut *dialog {
                Dialog::Project {
                    id,
                    name,
                    target,
                    auto,
                    options,
                } => {
                    ui.label("Name");
                    ui.text_edit_singleline(name);
                    can_save = !name.trim().is_empty();
                    if id.is_some() {
                        ui.horizontal(|ui| {
                            if ui.button("Export folder…").clicked()
                                && let Some(path) = rfd::FileDialog::new().pick_folder()
                            {
                                *target = Some(path);
                            }
                            if let Some(path) = target {
                                ui.label(path.display().to_string());
                            }
                        });
                        ui.checkbox(auto, "Automatic export");
                        ui.horizontal(|ui| {
                            for (name, rate, channels, format) in [
                                ("Octatrack", 44100, "keep", "WAV · PCM 24"),
                                ("Digitakt", 48000, "mono", "WAV · PCM 16"),
                                ("Polyend Play", 44100, "mono", "WAV · PCM 16"),
                            ] {
                                if ui.button(name).clicked() {
                                    options.extend([
                                        ("rate".into(), json!(rate)),
                                        ("channels".into(), json!(channels)),
                                        ("format".into(), json!(format)),
                                    ]);
                                }
                            }
                        });
                        ui.horizontal_wrapped(|ui| {
                            ui.add(
                                egui::TextEdit::singleline(&mut self.preset_name)
                                    .desired_width(100.0)
                                    .hint_text("Preset name"),
                            );
                            if ui
                                .add_enabled(
                                    !self.preset_name.trim().is_empty(),
                                    egui::Button::new("Save preset"),
                                )
                                .clicked()
                            {
                                self.presets
                                    .insert(self.preset_name.trim().into(), options.clone());
                            }
                            ui.menu_button("Load preset", |ui| {
                                for (name, preset) in &self.presets {
                                    if ui.button(name).clicked() {
                                        *options = preset.clone();
                                        ui.close();
                                    }
                                }
                            });
                        });
                        fields(ui, options, false);
                    }
                }
                Dialog::Item {
                    item, name, color, ..
                } => {
                    ui.text_edit_singleline(name);
                    can_save = !name.trim().is_empty();
                    if item.is_none() {
                        ui.horizontal_wrapped(|ui| {
                            for preset in ["Kick", "Snare", "Percussion", "Bass", "Hi-hat"] {
                                if ui.button(preset).clicked() {
                                    *name = preset.into();
                                }
                            }
                        });
                    } else {
                        let mut chosen = parse_color(color).unwrap_or(egui::Color32::WHITE);
                        if ui.color_edit_button_srgba(&mut chosen).changed() {
                            *color =
                                format!("#{:02x}{:02x}{:02x}", chosen.r(), chosen.g(), chosen.b());
                        }
                        if ui.button("Inherit color").clicked() {
                            color.clear();
                        }
                    }
                }
                Dialog::Folder { options, .. } => fields(ui, options, true),
                Dialog::Delete(_, name) => {
                    ui.label(format!("Remove the project “{name}” and its references?"));
                }
            }
            ui.horizontal(|ui| {
                if ui.button("Cancel").clicked() {
                    close = true;
                }
                if ui
                    .add_enabled(
                        can_save,
                        egui::Button::new(if matches!(dialog, Dialog::Delete(..)) {
                            "Delete"
                        } else {
                            "Save"
                        }),
                    )
                    .clicked()
                {
                    close = true;
                    response.change = Some(match &*dialog {
                        Dialog::Project { id: None, name, .. } => {
                            if self.create_files.is_empty() {
                                ProjectChange::Create(name.clone())
                            } else {
                                ProjectChange::CreateWithFiles(
                                    name.clone(),
                                    std::mem::take(&mut self.create_files),
                                )
                            }
                        }
                        Dialog::Project {
                            id: Some(id),
                            name,
                            target,
                            auto,
                            options,
                        } => ProjectChange::Configure(
                            *id,
                            name.clone(),
                            target.clone(),
                            *auto,
                            options.clone(),
                        ),
                        Dialog::Item {
                            project,
                            item: None,
                            parent,
                            name,
                            ..
                        } => ProjectChange::AddFolder(*project, *parent, name.clone()),
                        Dialog::Item {
                            project,
                            item: Some(item),
                            name,
                            color,
                            ..
                        } => ProjectChange::EditItem(*project, *item, name.clone(), color.clone()),
                        Dialog::Folder {
                            project,
                            item,
                            options,
                        } => ProjectChange::FolderOptions(*project, *item, options.clone()),
                        Dialog::Delete(id, _) => ProjectChange::Delete(*id),
                    });
                }
            });
        });
        if close {
            self.dialog = None;
        }
    }
}

struct Tree<'a> {
    id: i64,
    tree: HashMap<Option<i64>, Vec<&'a ProjectItem>>,
    selected: &'a mut Option<i64>,
    dialog: &'a mut Option<Dialog>,
    clipboard: &'a mut Option<(i64, i64)>,
    response: &'a mut Response,
}

impl<'a> Tree<'a> {
    fn rows(
        &mut self,
        ui: &mut egui::Ui,
        parent: Option<i64>,
        depth: usize,
        color: Option<egui::Color32>,
    ) {
        let mut index = 0;
        while let Some(item) = self
            .tree
            .get(&parent)
            .and_then(|items| items.get(index))
            .copied()
        {
            index += 1;
            let color = parse_color(&item.color).or(color);
            let folder = item.source.is_none();
            let id = item.id;
            let state_id = ui.make_persistent_id(("project-folder", id));
            let mut state = egui::collapsing_header::CollapsingState::load_with_default_open(
                ui.ctx(),
                state_id,
                true,
            );
            ui.horizontal(|ui| {
                ui.add_space(depth as f32 * 13.0);
                if folder {
                    if ui
                        .small_button(if state.is_open() { "▾" } else { "▸" })
                        .clicked()
                    {
                        state.toggle(ui);
                    }
                } else {
                    ui.add_space(19.0);
                }
                let mut name = egui::RichText::new(&item.name);
                if let Some(color) = color {
                    name = name.color(color);
                }
                let row = ui.add(
                    egui::Button::selectable(*self.selected == Some(id), name)
                        .sense(egui::Sense::click_and_drag()),
                );
                if row.drag_started()
                    && ui.input(|input| input.modifiers.alt)
                    && let Some(source) = &item.source
                {
                    self.response.drag = Some(source.clone());
                } else {
                    row.dnd_set_drag_payload(id);
                }
                if row.clicked() || row.secondary_clicked() {
                    *self.selected = Some(id);
                }
                if row.double_clicked() {
                    if let Some(source) = &item.source {
                        self.response.preview = Some(source.clone());
                    } else {
                        state.toggle(ui);
                    }
                }
                if folder
                    && let Some(child) = row.dnd_release_payload::<i64>()
                    && *child != id
                {
                    self.response.change = Some(ProjectChange::Move(self.id, *child, Some(id)));
                }
                row.context_menu(|ui| {
                    if let Some(source) = &item.source
                        && ui.button("Similar").clicked()
                    {
                        self.response.similar = Some(source.clone());
                        ui.close();
                    }
                    if let Some(source) = &item.source
                        && ui.button("Preview").clicked()
                    {
                        self.response.preview = Some(source.clone());
                        ui.close();
                    }
                    if ui.button("Edit…").clicked() {
                        *self.dialog = Some(Dialog::Item {
                            project: self.id,
                            item: Some(id),
                            parent,
                            name: item.name.clone(),
                            color: item.color.clone(),
                        });
                        ui.close();
                    }
                    if folder && ui.button("Folder export options…").clicked() {
                        *self.dialog = Some(Dialog::Folder {
                            project: self.id,
                            item: id,
                            options: item.export_options.clone(),
                        });
                        ui.close();
                    }
                    if ui.button("Copy reference").clicked() {
                        *self.clipboard = Some((self.id, id));
                        ui.close();
                    }
                    for (label, offset) in [("Move up", -1), ("Move down", 1)] {
                        if ui.button(label).clicked() {
                            self.response.change =
                                Some(ProjectChange::ReorderItem(self.id, id, offset));
                            ui.close();
                        }
                    }
                    if ui.button("Remove reference").clicked() {
                        self.response.change = Some(ProjectChange::Remove(self.id, id));
                        ui.close();
                    }
                });
            });
            state.store(ui.ctx());
            if folder && state.is_open() && depth < 128 {
                self.rows(ui, Some(id), depth + 1, color);
            }
        }
    }
}

fn parse_color(color: &str) -> Option<egui::Color32> {
    let rgb = u32::from_str_radix(color.strip_prefix('#')?, 16).ok()?;
    Some(egui::Color32::from_rgb(
        (rgb >> 16) as u8,
        (rgb >> 8) as u8,
        rgb as u8,
    ))
}

fn fields(ui: &mut egui::Ui, options: &mut Map<String, Value>, folder: bool) {
    egui::Grid::new("project-option-fields").show(ui, |ui| {
        for (key, label, default) in [
            ("rate", "Sample rate", json!(0)),
            ("channels", "Channels", json!("keep")),
            ("format", "Format", json!("keep")),
            ("normalize", "Normalize to −1 dBFS", json!(false)),
            ("gate_trim", "Gate trim", json!(false)),
            ("gate_trim_db", "Gate threshold (dBFS)", json!(-60.0)),
            ("perfect_sample", "Perfect sample", json!(false)),
            ("rename", "Number folder samples", json!(false)),
            ("grid", "Grid", json!(false)),
        ] {
            ui.label(label);
            if folder {
                let mut mode = match options.get(key) {
                    None => 0,
                    Some(Value::Null) => 1,
                    _ => 2,
                };
                let old = mode;
                egui::ComboBox::from_id_salt((key, "mode"))
                    .selected_text(["Inherit", "Ignore", "Custom"][mode])
                    .show_ui(ui, |ui| {
                        for (index, name) in ["Inherit", "Ignore", "Custom"].into_iter().enumerate()
                        {
                            ui.selectable_value(&mut mode, index, name);
                        }
                    });
                if mode != old {
                    match mode {
                        0 => {
                            options.remove(key);
                        }
                        1 => {
                            options.insert(key.into(), Value::Null);
                        }
                        _ => {
                            options.insert(key.into(), default.clone());
                        }
                    }
                }
                if mode != 2 {
                    ui.end_row();
                    continue;
                }
            }
            let mut value = options.get(key).cloned().unwrap_or(default);
            let changed = match key {
                "rate" => {
                    let mut rate = value.as_u64().unwrap_or(0);
                    let mut original = rate == 0;
                    let switched = ui.checkbox(&mut original, "Source").changed();
                    if switched {
                        rate = if original { 0 } else { 48000 };
                    }
                    let edited = !original
                        && ui
                            .add(egui::DragValue::new(&mut rate).range(8000..=192000))
                            .changed();
                    value = json!(rate);
                    switched || edited
                }
                "gate_trim_db" => {
                    let mut db = value.as_f64().unwrap_or(-60.0);
                    let changed = ui
                        .add(
                            egui::DragValue::new(&mut db)
                                .range(-120.0..=0.0)
                                .speed(0.25),
                        )
                        .changed();
                    value = json!(db);
                    changed
                }
                "format" | "channels" => {
                    let values: &[&str] = if key == "format" {
                        &[
                            "keep",
                            "WAV · PCM 16",
                            "WAV · PCM 24",
                            "WAV · Float 32",
                            "FLAC · PCM 16",
                            "FLAC · PCM 24",
                        ]
                    } else {
                        &["keep", "mono", "stereo"]
                    };
                    let mut selected = value.as_str().unwrap_or("keep").to_string();
                    let old = selected.clone();
                    egui::ComboBox::from_id_salt(key)
                        .selected_text(&selected)
                        .show_ui(ui, |ui| {
                            for &name in values {
                                ui.selectable_value(&mut selected, name.into(), name);
                            }
                        });
                    value = json!(selected);
                    selected != old
                }
                _ => {
                    let mut on = value.as_bool().unwrap_or(false);
                    let changed = ui.checkbox(&mut on, "").changed();
                    value = json!(on);
                    changed
                }
            };
            if changed {
                options.insert(key.into(), value);
            }
            ui.end_row();
        }
    });
}
