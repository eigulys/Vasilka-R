use crate::catalog::{ClapSettings, Workspace};
use eframe::egui;
use std::{
    path::Path,
    sync::mpsc::{self, Receiver},
    thread,
};
use vasilka_catalog::{Catalog, Result, bundle};

enum Update {
    Progress(String, f32),
    Complete(std::result::Result<u64, String>),
}
struct Job {
    events: Receiver<Update>,
    candidate: Option<ClapSettings>,
    name: String,
}
#[derive(Default)]
pub struct Panel {
    job: Option<Job>,
    status: String,
    size: u64,
    progress: Option<f32>,
    error: Option<String>,
    valid: bool,
}
fn label(model: &ClapSettings) -> String {
    if bundle::root().is_ok_and(|base| model.folder == base.join(bundle::FOLDER)) {
        "CLAP HTSAT unfused · bundled".into()
    } else {
        model
            .folder
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    }
}

impl Panel {
    pub fn start(&mut self, prefs: &Workspace, path: &Path, ctx: &egui::Context) {
        self.valid = false;
        self.size = 0;
        if let Some(model) = prefs.clap() {
            self.check(model, false, false, path, ctx);
        } else {
            self.status = if prefs.recognition_disabled {
                "Disabled"
            } else {
                "No model configured"
            }
            .into();
        }
    }

    fn check(
        &mut self,
        model: ClapSettings,
        change: bool,
        repair: bool,
        path: &Path,
        ctx: &egui::Context,
    ) {
        let (tx, events) = mpsc::channel();
        let db = Catalog::new(path);
        let ui = ctx.clone();
        let name = label(&model);
        self.error = None;
        self.status = if repair {
            "Checking files…"
        } else {
            "Validating…"
        }
        .into();
        self.progress = None;
        self.job = Some(Job {
            events,
            name,
            candidate: change.then(|| model.clone()),
        });
        thread::spawn(move || {
            let run = || -> Result<u64> {
                if repair {
                    bundle::repair(
                        &bundle::root()?,
                        &|file, n, total| {
                            let sent = tx
                                .send(Update::Progress(
                                    format!(
                                        "{file} · {:.1} / {:.1} MiB",
                                        n as f64 / 1048576.,
                                        total as f64 / 1048576.
                                    ),
                                    n as f32 / total as f32,
                                ))
                                .is_ok();
                            ui.request_repaint();
                            sent
                        },
                        |stage| {
                            let mut staged = model.clone();
                            staged.folder = stage.to_owned();
                            staged.open(&db).map(drop)
                        },
                    )?;
                } else {
                    model.open(&db)?;
                }
                Ok(bundle::model_size(&model.folder))
            };
            let _ = tx.send(Update::Complete(run().map_err(|e| e.to_string())));
            ui.request_repaint();
        });
    }

    pub fn poll(&mut self, prefs: &mut Workspace) -> bool {
        let Some(job) = self.job.as_ref() else {
            return false;
        };
        let result = loop {
            match job.events.try_recv() {
                Ok(Update::Progress(text, fraction)) => {
                    self.status = text;
                    self.progress = Some(fraction);
                }
                Ok(Update::Complete(result)) => break result,
                Err(mpsc::TryRecvError::Empty) => return false,
                Err(_) => break Err("Model check interrupted".into()),
            }
        };
        let job = self.job.take().unwrap();
        self.progress = None;
        match result {
            Ok(bytes) => {
                self.size = bytes;
                self.valid = true;
                self.status = "Ready".into();
                if let Some(model) = job.candidate {
                    prefs.recognition_disabled = false;
                    prefs.recognition_model = (model.folder
                        != bundle::root().unwrap_or_default().join(bundle::FOLDER))
                    .then_some(model.folder);
                    prefs.onnx_runtime = model.runtime;
                    return true;
                }
            }
            Err(error) => {
                self.error = Some(format!("{} · {error}", job.name));
                self.status = if self.valid {
                    "Previous model retained"
                } else {
                    "Unavailable"
                }
                .into();
                if let Some(active) = prefs.clap() {
                    self.size = bundle::model_size(&active.folder);
                }
            }
        }
        false
    }

    pub fn options(
        &mut self,
        ui: &mut egui::Ui,
        prefs: &mut Workspace,
        db: &Path,
        indexing: bool,
    ) -> bool {
        let ctx = ui.ctx().clone();
        let active = prefs.clap();
        let mut changed = false;
        if let Some(model) = &active {
            ui.strong(label(model));
            ui.weak(model.folder.display().to_string());
            if let Some(runtime) = model.runtime.clone().or_else(vasilka_catalog::onnx_runtime) {
                ui.weak(runtime.display().to_string());
            }
        }
        ui.label(format!(
            "{} · {:.1} MiB",
            self.status,
            self.size as f64 / 1048576.
        ));
        if let Some(fraction) = self.progress {
            ui.add(egui::ProgressBar::new(fraction).show_percentage());
        }
        if let Some(error) = &self.error {
            ui.colored_label(ui.visuals().warn_fg_color, error);
        }
        if !self.valid {
            ui.weak("DSP and filename tags remain available.");
        }
        let busy = self.job.is_some();
        let base = bundle::root().unwrap_or_default();
        let folder = base.join(bundle::FOLDER);
        ui.add_enabled_ui(!busy && !indexing, |ui| {
            let mut selected = None;
            let mut repair = false;
            ui.horizontal_wrapped(|ui| {
                if ui.button("CLAP model folder…").clicked() {
                    selected = rfd::FileDialog::new().pick_folder();
                }
                if ui.button("Use bundled model").clicked() {
                    selected = Some(folder.clone());
                }
                if prefs.recognition_disabled {
                    if ui.button("Enable CLAP").clicked() {
                        prefs.recognition_disabled = false;
                        self.start(prefs,db,&ctx);
                        changed = true;
                    }
                } else if ui.add_enabled(active.is_some(), egui::Button::new("Disable CLAP")).clicked() {
                    prefs.recognition_disabled = true;
                    self.valid = false;
                    self.status = "Disabled".into();
                    self.error = None;
                    self.size = 0;
                    changed = true;
                }
            });
            if cfg!(windows) && (!self.valid || self.error.is_some() || !folder.is_dir()) {
                let action = if folder.is_dir() { "Repair" } else { "Download CLAP model" };
                if ui.button(action)
                    .on_hover_text("Check bundled files and download damaged or missing ones. Retry to resume.")
                    .clicked()
                {
                    selected = Some(folder.clone());
                    repair = true;
                }
            }
            if let Some(path) = selected {
                let mut candidate = prefs.clone();
                candidate.recognition_disabled = false;
                if path == folder { candidate.onnx_runtime = None; }
                candidate.recognition_model = Some(path);
                if let Some(model) = candidate.clap() {
                    self.check(model,true,repair,db,&ctx);
                }
            }
            if ui.button("ONNX Runtime…")
                .on_hover_text("Choose a trusted native library. Restart to use a different runtime.")
                .clicked() && let Some(path) = rfd::FileDialog::new().pick_file()
            {
                prefs.onnx_runtime = Some(path);
                self.valid = false;
                self.status = "Restart Vasilka to use the selected runtime".into();
                changed = true;
            }
            if ui.add_enabled(active.is_some(),egui::Button::new("Validate model")).clicked() {
                self.start(prefs,db,&ctx);
            }
            let robust = egui::Checkbox::new(&mut prefs.recognition_robust,
                "Trim quiet edges and normalize for CLAP");
            if ui.add_enabled(active.is_some(), robust)
                .on_hover_text("Robust-v1 · Keeps 20 ms of padding at each end and normalizes the peak level.")
                .changed()
            {
                changed = true;
                self.start(prefs,db,&ctx);
            }
            ui.weak("Only the copy used for recognition changes. Your files and playback stay the same.");
        });
        changed
    }

    pub fn ready(&self) -> bool {
        self.valid && self.job.is_none()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn disabled_and_custom_choices_round_trip() {
        let mut prefs: Workspace =
            serde_json::from_str(r#"{"recognition_model":"custom"}"#).unwrap();
        assert_eq!(prefs.clap().unwrap().folder, Path::new("custom"));
        prefs.recognition_disabled = true;
        let restored: Workspace =
            serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
        assert!(restored.clap().is_none());
        assert_eq!(prefs.recognition_model, restored.recognition_model);
    }
    #[test]
    fn invalid_candidate_preserves_selected_model() {
        let mut prefs = Workspace {
            recognition_model: Some("working".into()),
            ..Default::default()
        };
        let mut candidate = prefs.clap().unwrap();
        candidate.folder = "broken".into();
        let (tx, events) = mpsc::channel();
        let mut panel = Panel {
            valid: true,
            job: Some(Job {
                events,
                name: label(&candidate),
                candidate: Some(candidate),
            }),
            ..Default::default()
        };
        tx.send(Update::Complete(Err("invalid".into()))).unwrap();
        assert!(!panel.poll(&mut prefs));
        assert_eq!(prefs.clap().unwrap().folder, Path::new("working"));
        assert!(panel.ready());
    }
    #[test]
    #[ignore = "requires extracted package and VASILKA_TEST_MODEL"]
    fn switch_custom_then_restore_bundle() {
        let temp = tempfile::tempdir().unwrap();
        let path = temp.path().join("db.sqlite");
        let ctx = egui::Context::default();
        let custom = std::env::var_os("VASILKA_TEST_MODEL").unwrap();
        let mut prefs = Workspace::default();
        let mut panel = Panel::default();
        for folder in [
            std::path::PathBuf::from(&custom),
            bundle::root().unwrap().join(bundle::FOLDER),
        ] {
            let mut candidate = prefs.clap().unwrap();
            candidate.folder = folder.clone();
            panel.check(candidate, true, false, &path, &ctx);
            let start = std::time::Instant::now();
            while panel.job.is_some() {
                panel.poll(&mut prefs);
                assert!(start.elapsed().as_secs() < 180);
                std::thread::sleep(std::time::Duration::from_millis(50));
            }
            assert!(panel.ready(), "{:?}", panel.error);
            prefs = serde_json::from_str(&serde_json::to_string(&prefs).unwrap()).unwrap();
            assert_eq!(prefs.clap().unwrap().folder, folder);
        }
        assert!(prefs.recognition_model.is_none());
    }
}
