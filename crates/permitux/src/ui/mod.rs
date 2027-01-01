//! Everything the window shows and does, as plain data.
//!
//! `window.cpp` only draws a [`Page`] and reports what was clicked. Nothing here
//! needs a display, so all of it can be tested.

mod editor;
mod lists;
mod page;
mod sections;
#[cfg(test)]
mod tests;

pub use page::Page;
use page::{Button, Question};

use permitux_core::caps::Capabilities;
use permitux_core::discovery::{self, App};
use permitux_core::integration::{self, Programs, Report};
use permitux_core::paths::Paths;
use permitux_core::policy::{GpuChoice, Policy};
use permitux_core::store::{AppConfig, Profile, Settings, Store};
use serde::Serialize;
use serde_json::Value;
use std::collections::HashSet;
use std::path::Path;

pub const SECTIONS: [&str; 8] =
    ["apps", "network", "files", "graphics", "hardware", "resources", "profiles", "settings"];

/// Something the window has to do besides showing the page.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(tag = "do", content = "with")]
pub enum Effect {
    Notify(String),
    Ask(Question),
    PickFolder,
    /// Start an application through the launcher.
    Launch(String),
    Quit,
}

/// What a page is editing, if anything.
enum View {
    App(Box<AppEdit>),
    /// Facts about the application below it in the stack.
    Details,
    Profile(Box<ProfileEdit>),
}

struct AppEdit {
    app: App,
    profile: Option<String>,
    custom: Policy,
    /// Why the saved settings could not be read.
    damaged: Option<String>,
    configured: bool,
}

struct ProfileEdit {
    profile: Profile,
}

#[derive(Debug, Clone, PartialEq)]
enum Go {
    Section(String),
    App(String),
    Back,
    Quit,
}

/// The question on screen, and what the answer is about.
enum Pending {
    Unsaved(Go),
    RemoveApp(String),
    RemoveProfile(String),
    RemoveLaunchers,
    NewProfile,
}

pub struct Ui {
    paths: Paths,
    store: Store,
    caps: Capabilities,
    apps: Vec<App>,
    /// Files that could not be updated the last time.
    problems: Vec<String>,
    section: String,
    stack: Vec<View>,
    dirty: bool,
    pending: Option<Pending>,
    /// Expanded parts of the page.
    open: HashSet<String>,
    search: String,
    filter: usize,
    folder: usize,
    effects: Vec<Effect>,
}

impl Ui {
    pub fn new(paths: Paths, caps: Capabilities) -> Self {
        let mut ui = Self {
            store: Store::new(&paths),
            apps: discovery::discover(&paths),
            caps,
            paths,
            problems: Vec::new(),
            section: "apps".into(),
            stack: Vec::new(),
            dirty: false,
            pending: None,
            open: HashSet::new(),
            search: String::new(),
            filter: 0,
            folder: lists::DOCUMENTS,
            effects: Vec::new(),
        };
        ui.paths.remove_old_history();
        // Launchers may have become outdated through updates since last time.
        ui.sync();
        ui
    }

    pub fn take_effects(&mut self) -> Vec<Effect> {
        std::mem::take(&mut self.effects)
    }

    fn notify(&mut self, text: impl Into<String>) {
        self.effects.push(Effect::Notify(text.into()));
    }

    fn app(&self, id: &str) -> Option<&App> {
        self.apps.iter().find(|a| a.id == id)
    }

    /// Updates launchers and menu entries after a change.
    fn sync(&mut self) {
        self.problems = match Programs::locate() {
            Ok(programs) => {
                describe(&integration::sync(&self.paths, &self.apps, &self.caps, &self.store, &programs))
            }
            Err(e) => vec![e.to_string()],
        };
    }

    /// The page to draw now.
    pub fn page(&self) -> Page {
        let mut page = match self.stack.last() {
            None => self.section_page(),
            Some(View::App(edit)) => self.app_page(edit),
            Some(View::Profile(edit)) => self.profile_page(edit),
            Some(View::Details) => self.details_page(),
        };
        page.section = self.section.clone();
        page.hidden = self.hidden_sections();
        page.back = !self.stack.is_empty();
        page.dirty = self.dirty;
        page
    }

    /// One graphics card leaves nothing to choose.
    fn hidden_sections(&self) -> Vec<&'static str> {
        if self.caps.gpus.len() > 1 { Vec::new() } else { vec!["graphics"] }
    }

    // Navigation

    pub fn show_section(&mut self, name: &str) {
        if SECTIONS.contains(&name) && !self.hidden_sections().contains(&name) {
            self.go(Go::Section(name.into()));
        }
    }

    pub fn open_app(&mut self, id: &str) {
        if self.app(id).is_some() {
            self.go(Go::App(id.into()));
        } else {
            self.notify("This application is not installed any more");
        }
    }

    pub fn back(&mut self) {
        self.go(Go::Back);
    }

    /// The window wants to close.
    pub fn close(&mut self) {
        self.go(Go::Quit);
    }

    fn go(&mut self, to: Go) {
        // Details lie on top of the editor, which stays as it is.
        if matches!(self.stack.last(), Some(View::Details)) && to == Go::Back {
            self.stack.pop();
            return;
        }
        if !self.dirty {
            self.arrive(to);
            return;
        }
        let name = self.stack.iter().find_map(|v| match v {
            View::App(e) => Some(e.app.name.clone()),
            View::Profile(e) => Some(e.profile.name.clone()),
            _ => None,
        });
        self.ask(
            Pending::Unsaved(to),
            Question {
                title: "Save changes?".into(),
                text: format!(
                    "The new settings for {} have not been saved and do not apply yet.",
                    name.unwrap_or_default()
                ),
                buttons: vec![
                    Button::new("save", "Save", "document-save"),
                    Button::new("discard", "Discard", "edit-delete"),
                    Button::new("cancel", "Cancel", "dialog-cancel"),
                ],
                ..Question::default()
            },
        );
    }

    fn arrive(&mut self, to: Go) {
        self.dirty = false;
        match to {
            Go::Quit => self.effects.push(Effect::Quit),
            Go::Back => {
                self.stack.pop();
            }
            Go::Section(name) => {
                self.stack.clear();
                if self.section != name {
                    self.search.clear();
                    self.filter = 0;
                    self.open.clear();
                }
                self.section = name;
            }
            Go::App(id) => {
                let Some(app) = self.app(&id).cloned() else { return };
                let saved = self.store.app(&id);
                let damaged = saved.as_ref().err().map(ToString::to_string);
                let saved = saved.ok().flatten();
                self.stack.clear();
                self.open.clear();
                if saved.as_ref().is_some_and(|c| !c.policy.files.folders.is_empty()) {
                    self.open.insert("folders".into());
                }
                self.stack.push(View::App(Box::new(AppEdit {
                    configured: saved.is_some() || damaged.is_some(),
                    profile: saved.as_ref().and_then(|c| c.profile.clone()),
                    custom: saved.map(|c| c.policy).unwrap_or_default(),
                    damaged,
                    app,
                })));
            }
        }
    }

    fn ask(&mut self, pending: Pending, question: Question) {
        self.pending = Some(pending);
        self.effects.push(Effect::Ask(question));
    }

    /// The button pressed in the last question. Closing it counts as "cancel".
    pub fn answer(&mut self, button: &str, text: &str) {
        match (self.pending.take(), button) {
            (None, _) | (_, "cancel") => {}
            (Some(Pending::Unsaved(to)), "save") => {
                // A failed save keeps the page, so nothing is lost.
                if self.save() {
                    self.arrive(to);
                }
            }
            (Some(Pending::Unsaved(to)), "discard") => self.arrive(to),
            (Some(Pending::RemoveApp(id)), "remove") => {
                let result = self.store.remove_app(&id);
                self.finish_removal(result.map_err(|e| e.to_string()));
            }
            (Some(Pending::RemoveProfile(id)), "remove") => {
                let result = self.store.remove_profile(&id);
                self.finish_removal(result.map_err(|e| e.to_string()));
            }
            (Some(Pending::RemoveLaunchers), "remove") => {
                let report = integration::remove_all(&self.paths);
                self.problems = describe(&report);
                self.notify(format!("{} files removed", report.removed.len()));
            }
            (Some(Pending::NewProfile), "create") => self.create_profile(text.trim()),
            _ => {}
        }
    }

    fn finish_removal(&mut self, result: Result<(), String>) {
        match result {
            Ok(()) => {
                self.sync();
                self.dirty = false;
                self.stack.clear();
            }
            Err(e) => self.notify(e),
        }
    }

    fn create_profile(&mut self, name: &str) {
        if name.is_empty() {
            self.notify("The profile needs a name");
            return;
        }
        if self.store.profiles().unwrap_or_default().iter().any(|p| p.name == name) {
            self.notify(format!("There is already a profile called {name}"));
            return;
        }
        let profile = Profile::new(name, Policy::default());
        match self.store.save_profile(&profile) {
            Ok(()) => self.edit_profile(profile),
            Err(e) => self.notify(e.to_string()),
        }
    }

    fn edit_profile(&mut self, profile: Profile) {
        self.open.clear();
        if !profile.policy.files.folders.is_empty() {
            self.open.insert("folders".into());
        }
        self.stack = vec![View::Profile(Box::new(ProfileEdit { profile }))];
    }

    /// Writes the changes on the page. Returns whether that worked.
    pub fn save(&mut self) -> bool {
        let result = match self.stack.iter().find(|v| !matches!(v, View::Details)) {
            Some(View::App(e)) => self.store.save_app(&match &e.profile {
                Some(p) => AppConfig::with_profile(&e.app.id, p),
                None => AppConfig::custom(&e.app.id, e.custom.clone()),
            }),
            Some(View::Profile(e)) => self.store.save_profile(&e.profile),
            _ => return true,
        };
        if let Err(e) = result {
            self.notify(e.to_string());
            return false;
        }
        for v in &mut self.stack {
            if let View::App(e) = v {
                e.configured = true;
                e.damaged = None;
            }
        }
        self.dirty = false;
        self.sync();
        self.notify("Saved. Applies the next time the app starts");
        true
    }

    // Input

    /// A control changed. Unknown keys and impossible values are ignored.
    pub fn change(&mut self, key: &str, value: &Value) {
        if let Some(part) = key.strip_prefix("open:") {
            if !self.open.remove(part) {
                self.open.insert(part.into());
            }
            return;
        }
        match key {
            "search" => self.search = value.as_str().unwrap_or_default().into(),
            "filter" => self.filter = value.as_u64().unwrap_or(0) as usize,
            "folder" => self.folder = value.as_u64().unwrap_or(0) as usize,
            // For all applications. Every card is how things are without PermiTux.
            "card" => {
                let card = value.as_u64().and_then(|n| editor::card_choices(&self.caps.gpus).into_iter().nth(n as usize));
                if let Some((gpu, _)) = card {
                    self.update_settings(|s| s.gpu = if gpu == GpuChoice::Both { GpuChoice::Default } else { gpu });
                }
            }
            _ if key.starts_with("set:") => self.change_setting(&key[4..], value.as_bool().unwrap_or(false)),
            _ => self.edit(key, value),
        }
    }

    /// A row or button was clicked.
    pub fn activate(&mut self, key: &str) {
        let (verb, arg) = key.split_once(':').unwrap_or((key, ""));
        match verb {
            "app" => self.open_app(arg),
            "section" => self.show_section(arg),
            "open" => self.change(key, &Value::Null),
            "launch" => {
                if let Some(View::App(e)) = self.stack.first() {
                    self.effects.push(Effect::Launch(e.app.id.clone()));
                }
            }
            "details" if matches!(self.stack.last(), Some(View::App(_))) => self.stack.push(View::Details),
            "profile" => match self.store.profile(arg) {
                Ok(p) => self.edit_profile(p),
                Err(e) => self.notify(e.to_string()),
            },
            "add-folder" => self.effects.push(Effect::PickFolder),
            "drop-folder" => self.drop_folder(arg),
            "new-profile" => self.ask(
                Pending::NewProfile,
                Question {
                    title: "New profile".into(),
                    field: "Name".into(),
                    buttons: vec![
                        Button::new("create", "Create", "list-add"),
                        Button::new("cancel", "Cancel", "dialog-cancel"),
                    ],
                    ..Question::default()
                },
            ),
            "remove-app" => self.ask(
                Pending::RemoveApp(arg.into()),
                Question::removal(
                    "Remove these settings?",
                    "The app will start without any restrictions. Files it saved in its private folder are kept.",
                    "Remove",
                ),
            ),
            "remove-profile" => self.ask_remove_profile(),
            "remove-launchers" => self.ask(
                Pending::RemoveLaunchers,
                Question::removal(
                    "Remove all launchers and menu entries?",
                    "Apps will start without PermiTux's restrictions. Your settings are kept, and opening PermiTux \
                     again brings the launchers back.",
                    "Remove",
                ),
            ),
            _ => {}
        }
    }

    fn ask_remove_profile(&mut self) {
        let Some(View::Profile(e)) = self.stack.last() else { return };
        let (id, builtin) = (e.profile.id.clone(), e.profile.builtin);
        let users = self.store.apps().0.iter().filter(|a| a.profile.as_deref() == Some(&id)).count();
        if !builtin && users > 0 {
            // Deleting it would leave those apps unable to start.
            self.notify(format!("Still used by {users} app(s). Choose something else for them first"));
            return;
        }
        let question = if builtin {
            Question::removal("Restore this profile?", "Your changes to it are lost.", "Restore")
        } else {
            Question::removal("Delete this profile?", "", "Delete")
        };
        self.ask(Pending::RemoveProfile(id), question);
    }

    fn change_setting(&mut self, name: &str, on: bool) {
        self.update_settings(|s| {
            *match name {
                "menu_for_all" => &mut s.menu_for_all,
                "menu_gpu" => &mut s.menu_gpu,
                "menu_network" => &mut s.menu_network,
                "menu_files" => &mut s.menu_files,
                "menu_profiles" => &mut s.menu_profiles,
                "kde_submenu" => &mut s.kde_submenu,
                _ => return,
            } = on;
        });
    }

    fn update_settings(&mut self, change: impl FnOnce(&mut Settings)) {
        let mut s = match self.store.settings() {
            Ok(s) => s,
            Err(e) => return self.notify(e.to_string()),
        };
        change(&mut s);
        match self.store.save_settings(&s) {
            Ok(()) => self.sync(),
            Err(e) => self.notify(e.to_string()),
        }
    }

    /// A folder was chosen for the application or profile being edited.
    pub fn add_folder(&mut self, path: &Path) {
        // The real location is stored, so a later swap can be noticed.
        let Ok(path) = std::fs::canonicalize(path) else { return };
        if let Err(e) = permitux_core::sandbox::verify_custom(&path, &self.paths) {
            return self.notify(e);
        }
        self.push_folder(path);
    }
}

fn describe(report: &Report) -> Vec<String> {
    let skipped = report.skipped.iter().map(|f| {
        format!("{} was changed by you or another program, so PermiTux left it alone", f.display())
    });
    skipped.chain(report.errors.iter().cloned()).collect()
}
