//! Application lists: all of them, and one kind of permission across all.

use super::Ui;
use super::editor::card_row;
use super::page::{Group, Page, Row};
use permitux_core::discovery::{App, Kind};
use permitux_core::folders::Folder;
use permitux_core::gpu::{self, GpuKind};
use permitux_core::overrides::{describe, folder_access};
use permitux_core::policy::*;
use permitux_core::support::{Feature, support};

pub const DOCUMENTS: usize = 1;
const FILTERS: [&str; 7] = ["All", "Configured", "Native", "Flatpak", "Snap", "AppImage", "Hidden"];

impl Ui {
    /// What an application's saved settings amount to, in a few words.
    pub(super) fn summary(&self, app: &App) -> String {
        const DAMAGED: &str = "Settings damaged: the app will not start";
        match (self.store.app(&app.id), self.store.effective_policy(&app.id)) {
            (Err(_), _) | (_, Err(_)) => DAMAGED.into(),
            (Ok(None), _) => String::new(),
            (Ok(Some(c)), Ok(p)) => match c.profile.and_then(|id| self.store.profile(&id).ok()) {
                Some(profile) => profile.name,
                None => {
                    let d = describe(&p, &self.caps.gpus);
                    if d.is_empty() { "No restrictions".into() } else { d.join(", ") }
                }
            },
        }
    }

    pub(super) fn visible_apps(&self) -> impl Iterator<Item = &App> {
        self.apps.iter().filter(|a| !a.hidden)
    }

    pub(super) fn apps_page(&self) -> Page {
        let search = self.search.trim().to_lowercase();
        let mut g = Group::default();
        for app in &self.apps {
            let state = self.summary(app);
            let configured = !state.is_empty();
            let kind_ok = match self.filter {
                1 => configured,
                2 => matches!(app.kind, Kind::Native | Kind::Indirect { .. }),
                3 => matches!(app.kind, Kind::Flatpak { .. }),
                4 => matches!(app.kind, Kind::Snap { .. }),
                5 => matches!(app.kind, Kind::AppImage { .. }),
                _ => true,
            };
            // Handlers and settings modules stay out of the way unless asked for.
            let hidden_ok = if self.filter == 6 { app.hidden } else { !app.hidden || configured };
            let found = || format!("{} {} {}", app.name, app.description, app.id).to_lowercase().contains(&search);
            if kind_ok && hidden_ok && found() {
                g.add(Row::app(app, &state));
            }
        }
        let empty = if g.rows.is_empty() { "No applications found" } else { "" };
        Page {
            title: "Applications".into(),
            search: true,
            query: self.search.clone(),
            filters: FILTERS.to_vec(),
            filter: self.filter.min(FILTERS.len() - 1),
            empty: empty.into(),
            groups: [self.attention(), g].into_iter().filter(|g| !g.rows.is_empty()).collect(),
            ..Page::default()
        }
    }

    /// Splits the applications into those where this permission is restricted
    /// and the rest. `state` gives the text and whether it counts as restricted.
    fn split(&self, feature: Feature, titles: [&str; 2], state: impl Fn(&Policy) -> (String, bool)) -> Vec<Group> {
        let mut groups = titles.map(|t| Group::new(t, ""));
        for app in self.visible_apps().filter(|a| support(a, &self.caps, feature).available()) {
            let (text, restricted) = match self.store.effective_policy(&app.id) {
                Ok(p) => state(&p),
                Err(_) => ("Settings damaged".into(), true),
            };
            groups[usize::from(!restricted)].add(Row::app(app, &text));
        }
        let mut out: Vec<Group> = groups.into_iter().filter(|g| !g.rows.is_empty()).collect();
        if out.is_empty() {
            let why = self.visible_apps().find_map(|a| support(a, &self.caps, feature).note().map(str::to_owned));
            let mut g = Group::default();
            g.add(Row::info("Not available on this computer", &why.unwrap_or_default()));
            out.push(g);
        }
        out
    }

    pub(super) fn network_page(&self) -> Page {
        let groups = self.split(Feature::NetworkBlock, ["No internet", "Internet allowed"], |p| {
            (String::new(), p.restricts_network())
        });
        Page { title: "Network".into(), groups, ..Page::default() }
    }

    pub(super) fn files_page(&self) -> Page {
        let index = self.folder.min(Folder::ALL.len() - 1);
        let names: Vec<&str> = Folder::ALL.iter().map(|f| f.label()).collect();
        let mut g = Group::new("", "Flatpak apps may have less access than shown, as decided by their makers.");
        g.add(Row::choice("folder", "Who can access", "", &names, index));
        let mut groups = vec![g];
        groups.extend(self.split(Feature::Files, ["Restricted", "Can read and change files here"], |p| {
            match folder_access(&p.files, Folder::ALL[index]) {
                Access::None => ("No access".into(), true),
                Access::ReadOnly => ("Read only".into(), true),
                Access::ReadWrite => (String::new(), false),
            }
        }));
        Page { title: "Files and Folders".into(), groups, ..Page::default() }
    }

    pub(super) fn graphics_page(&self) -> Page {
        let gpus = &self.caps.gpus;
        let mut g = Group::new("Graphics cards in this computer", "");
        for card in gpus {
            let text = match card.kind {
                GpuKind::Integrated => "Part of the processor. Saves power",
                GpuKind::Dedicated => "Separate card. Faster, uses more power",
            };
            g.add(Row { icon: "video-display".into(), ..Row::info(&gpu::label(card, gpus), text) });
        }
        let mut groups = vec![g];

        let mut g = Group::new("All applications", "");
        let text = "For apps opened from the app menu, the task bar or a file, from their next start on. A \
                    different choice on an app's own page comes first";
        g.add(card_row("card", "Graphics card", text, &self.general_card(), gpus));
        groups.push(g);
        groups.extend(self.split(Feature::Gpu, ["With their own choice", "As set for all applications"], |p| {
            let (chosen, own) = self.card(&p.gpu);
            (if own { gpu::choice_label(&chosen, gpus) } else { String::new() }, own)
        }));
        Page { title: "Graphics".into(), groups, ..Page::default() }
    }

    pub(super) fn hardware_page(&self) -> Page {
        let groups = self.split(Feature::Camera, ["Restricted", "Everything allowed"], |p| {
            let only = Policy { hardware: p.hardware.clone(), privacy: p.privacy.clone(), ..Policy::default() };
            let text = describe(&only, &[]).join(", ");
            let restricted = !text.is_empty();
            (text, restricted)
        });
        Page { title: "Hardware".into(), groups, ..Page::default() }
    }

    pub(super) fn resources_page(&self) -> Page {
        let groups = self.split(Feature::Cpu, ["Adjusted", "No limits"], |p| {
            let only = Policy { resources: p.resources.clone(), ..Policy::default() };
            let text = describe(&only, &[]).join(", ");
            let restricted = !text.is_empty();
            (text, restricted)
        });
        Page { title: "Resources".into(), groups, ..Page::default() }
    }
}
