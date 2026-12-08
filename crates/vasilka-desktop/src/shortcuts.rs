use eframe::egui::{self, Key};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chord {
    pub key: Key,
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

impl Chord {
    fn new(key: Key, ctrl: bool, shift: bool, alt: bool) -> Self {
        Self {
            key,
            ctrl,
            shift,
            alt,
        }
    }
    fn from_event(event: &egui::Event) -> Option<Self> {
        if let egui::Event::Key {
            key,
            pressed: true,
            repeat: false,
            modifiers,
            ..
        } = event
        {
            Some(Self::new(
                *key,
                modifiers.ctrl,
                modifiers.shift,
                modifiers.alt,
            ))
        } else {
            None
        }
    }

    fn label(self) -> String {
        format!(
            "{}{}{}{}",
            if self.ctrl { "Ctrl+" } else { "" },
            if self.shift { "Shift+" } else { "" },
            if self.alt { "Alt+" } else { "" },
            self.key.name()
        )
    }

    fn parse(value: &str) -> Option<Self> {
        let mut parts = value.split('+').peekable();
        let mut modifiers = (false, false, false);
        while let Some(part) = parts.next() {
            if parts.peek().is_none() {
                let key = Key::from_name(if part.is_empty() { "Plus" } else { part })?;
                return Some(Self::new(key, modifiers.0, modifiers.1, modifiers.2));
            }
            match part {
                "Ctrl" => modifiers.0 = true,
                "Shift" => modifiers.1 = true,
                "Alt" => modifiers.2 = true,
                "" => return Some(Self::new(Key::Plus, modifiers.0, modifiers.1, modifiers.2)),
                _ => return None,
            }
        }
        None
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Shortcuts {
    overrides: BTreeMap<String, Option<String>>,
    templates: BTreeMap<String, BTreeMap<String, Option<String>>>,
}

#[derive(Default)]
pub struct ShortcutUi {
    edit: Option<&'static str>,
    template: String,
    conflict: Option<String>,
}

struct Binding {
    id: &'static str,
    label: &'static str,
    scope: &'static str,
    chord: Chord,
}

fn bindings() -> &'static [Binding] {
    static ACTIONS: std::sync::OnceLock<Vec<Binding>> = std::sync::OnceLock::new();
    ACTIONS.get_or_init(|| {
        use Key::*;
        let window = [
            ("library", "Add library", N, true, false, false),
            ("explore", "Explore folder", O, true, false, false),
            ("new_project", "New project", Insert, true, true, false),
            ("export", "Export project", E, true, false, false),
            ("prefs", "Preferences", Comma, true, false, false),
            ("quit", "Quit", Q, true, false, false),
            ("search", "Focus search", F, true, false, false),
            ("results", "Focus results", K, true, false, false),
            ("shuffle", "Shuffle", S, true, true, false),
            (
                "history_back",
                "Previous search",
                ArrowLeft,
                false,
                false,
                true,
            ),
            (
                "history_forward",
                "Next search",
                ArrowRight,
                false,
                false,
                true,
            ),
            ("reset_search", "Clear filters", Delete, false, false, true),
            ("add", "Add to project", D, true, false, false),
            ("add_new", "Add to new project", D, true, false, true),
            ("copy_refs", "Copy references", C, true, false, false),
            ("paste_refs", "Paste into project", P, true, false, false),
            ("favorite", "Favorite", F, false, true, false),
            ("unfavorite", "Unfavorite", C, false, true, false),
            ("hide", "Hide sample", D, false, true, false),
            ("unhide", "Unhide sample", U, false, true, false),
            ("play", "Play / stop", Space, false, false, false),
            ("loop_play", "Loop this audition", Space, false, true, false),
            ("retrigger", "Retrigger", Enter, false, false, false),
            (
                "from_start",
                "Play from range start",
                Enter,
                true,
                false,
                false,
            ),
            (
                "similar_source",
                "Audition Similar source",
                Enter,
                false,
                false,
                true,
            ),
            ("random", "Random", Space, true, true, false),
            ("loop", "Toggle loop", L, true, false, false),
            ("stop", "Stop", Escape, false, false, false),
            ("record", "Record", R, true, false, false),
            ("punch", "Arm / save", R, true, true, false),
            ("libraries", "Libraries", L, true, true, false),
            ("projects", "Projects", C, true, true, false),
            ("favorites", "Favorites", F, true, true, false),
            ("sidebar", "Toggle sidebar", B, true, false, false),
            ("fullscreen", "Full screen", F11, false, false, false),
            ("font_up", "Increase font", Plus, true, true, false),
            ("font_down", "Decrease font", Minus, true, true, false),
            ("exit_similar", "Exit Similar", Escape, false, true, false),
            ("reveal", "Show in folder", R, false, true, true),
            ("rename", "Rename sample", F2, false, false, false),
            ("trash", "Move sample to trash", Delete, false, false, false),
            ("seek_back", "Seek backward", ArrowLeft, false, false, false),
            (
                "seek_forward",
                "Seek forward",
                ArrowRight,
                false,
                false,
                false,
            ),
            ("mark_all", "Mark all samples", A, true, false, false),
        ];
        let editor = [
            ("undo", "Undo", Z, true, false, false),
            ("redo", "Redo", Z, true, true, false),
            ("cut", "Cut audio", X, true, false, false),
            ("copy", "Copy audio", C, true, false, false),
            ("paste", "Paste audio", V, true, false, false),
            ("delete", "Delete range", Delete, false, false, false),
            ("select", "Select entire sample", A, true, false, false),
            ("save", "Save new version", S, true, false, false),
        ];
        let mut bindings = Vec::new();
        for (scope, items) in [
            ("Window", window.as_slice()),
            ("Sample View", editor.as_slice()),
        ] {
            bindings.extend(
                items
                    .iter()
                    .map(|&(id, label, key, ctrl, shift, alt)| Binding {
                        id,
                        label,
                        scope,
                        chord: Chord::new(key, ctrl, shift, alt),
                    }),
            );
        }
        bindings
    })
}

impl Shortcuts {
    fn chord(&self, binding: &Binding) -> Option<Chord> {
        self.overrides
            .get(binding.id)
            .map_or(Some(binding.chord), |value| {
                value.as_deref().and_then(Chord::parse)
            })
    }

    pub fn hit(
        &self,
        ctx: &egui::Context,
        scope: &str,
        key: Key,
        ctrl: bool,
        shift: bool,
        alt: bool,
    ) -> bool {
        let events = ctx.input(|input| {
            input
                .events
                .iter()
                .filter_map(Chord::from_event)
                .collect::<Vec<_>>()
        });
        if events.is_empty() {
            return false;
        }
        let default = Chord::new(key, ctrl, shift, alt);
        let target = bindings()
            .iter()
            .find(|action| action.scope == scope && action.chord == default)
            .map_or(Some(default), |action| self.chord(action));
        events.into_iter().any(|event| Some(event) == target)
    }

    pub fn show(&mut self, ui: &mut egui::Ui, state: &mut ShortcutUi) -> bool {
        let before = self.clone();
        let actions = bindings();
        if let Some(id) = state.edit
            && let Some(chord) = ui
                .ctx()
                .input(|input| input.events.iter().find_map(Chord::from_event))
        {
            if chord.key == Key::Escape && !(chord.ctrl || chord.shift || chord.alt) {
                state.edit = None;
            } else if let Some(action) = actions.iter().find(|action| action.id == id) {
                if let Some(conflict) = actions.iter().find(|other| {
                    other.scope == action.scope
                        && other.id != id
                        && self.chord(other) == Some(chord)
                }) {
                    state.conflict = Some(format!(
                        "{} is assigned to {}",
                        chord.label(),
                        conflict.label
                    ));
                } else {
                    self.overrides.insert(id.into(), Some(chord.label()));
                    state.edit = None;
                    state.conflict = None;
                }
            }
        }
        ui.horizontal_wrapped(|ui| {
            ui.add(
                egui::TextEdit::singleline(&mut state.template)
                    .hint_text("Template name")
                    .desired_width(120.0),
            );
            if ui
                .add_enabled(
                    !state.template.trim().is_empty(),
                    egui::Button::new("Save template"),
                )
                .clicked()
            {
                self.templates
                    .insert(state.template.trim().into(), self.overrides.clone());
            }
            ui.menu_button("Load template", |ui| {
                for (name, values) in &self.templates {
                    if ui.button(name).clicked() {
                        self.overrides = values.clone();
                        ui.close();
                    }
                }
            });
            if ui.button("Restore defaults").clicked() {
                self.overrides.clear();
            }
        });
        if let Some(conflict) = &state.conflict {
            ui.colored_label(egui::Color32::LIGHT_RED, conflict);
        }
        egui::ScrollArea::vertical()
            .id_salt("shortcuts")
            .max_height(280.0)
            .show(ui, |ui| {
                egui::Grid::new("shortcut-rows")
                    .striped(true)
                    .show(ui, |ui| {
                        for action in actions {
                            ui.label(action.scope);
                            ui.label(action.label);
                            let label = if state.edit == Some(action.id) {
                                "Press keys…".into()
                            } else {
                                self.chord(action)
                                    .map_or_else(|| "Unassigned".into(), Chord::label)
                            };
                            if ui.button(label).clicked() {
                                state.edit = Some(action.id);
                                state.conflict = None;
                            }
                            if ui.small_button("Clear").clicked() {
                                self.overrides.insert(action.id.into(), None);
                                state.edit = None;
                            }
                            if ui.small_button("Default").clicked() {
                                self.overrides.remove(action.id);
                                state.edit = None;
                            }
                            ui.end_row();
                        }
                    });
            });
        *self != before
    }
}

impl ShortcutUi {
    pub fn editing(&self) -> bool {
        self.edit.is_some()
    }
}
