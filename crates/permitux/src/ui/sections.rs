//! Profiles, PermiTux's own settings, and what needs attention.

use super::Ui;
use super::page::{Button, Group, Page, Row};
use permitux_core::overrides::describe;

impl Ui {
    pub(super) fn section_page(&self) -> Page {
        let page = match self.section.as_str() {
            "network" => self.network_page(),
            "files" => self.files_page(),
            "graphics" => self.graphics_page(),
            "hardware" => self.hardware_page(),
            "resources" => self.resources_page(),
            "profiles" => self.profiles_page(),
            "settings" => self.settings_page(),
            _ => self.apps_page(),
        };
        Page { id: format!("section:{}", self.section), ..page }
    }

    /// Problems that make PermiTux do less than it should. Usually empty.
    pub(super) fn attention(&self) -> Group {
        let mut g = Group::new("Needs attention", "");
        if let Err(e) = &self.caps.bwrap {
            g.add(Row::warning("Network, file and hardware permissions are not available", e));
        }
        if let Err(e) = &self.caps.systemd_run {
            g.add(Row::warning("Resource limits are not available", e));
        }
        if self.caps.bwrap.is_ok() && self.caps.dbus_proxy.is_none() {
            g.add(Row::warning(
                "Restricted apps run without notifications and other desktop services",
                "Install the package xdg-dbus-proxy to give them safe access",
            ));
        }
        for e in &self.store.apps().1 {
            g.add(Row::warning("Saved settings cannot be read", &e.to_string()));
        }
        for p in &self.problems {
            g.add(Row::warning("A launcher was not updated", p));
        }
        g
    }

    fn profiles_page(&self) -> Page {
        let note = "Choose a profile on an app's page. Changing a profile changes every app that uses it.";
        let mut g = Group::new("", note);
        match self.store.profiles() {
            Ok(profiles) => {
                let (apps, _) = self.store.apps();
                for p in profiles {
                    let users = apps.iter().filter(|a| a.profile.as_deref() == Some(&p.id)).count();
                    let used = if users > 0 { format!("Used by {users}") } else { String::new() };
                    let text =
                        if p.description.is_empty() { describe(&p.policy, &self.caps.gpus).join(", ") } else { p.description };
                    g.add(Row::link(&format!("profile:{}", p.id), &p.name, &text, &used));
                }
            }
            Err(e) => g.add(Row::warning("Profiles cannot be read", &e.to_string())),
        }
        Page {
            title: "Profiles".into(),
            buttons: vec![Button::new("new-profile", "New Profile", "list-add")],
            groups: vec![g],
            ..Page::default()
        }
    }

    fn settings_page(&self) -> Page {
        let mut page = Page { title: "Settings".into(), ..Page::default() };
        let s = match self.store.settings() {
            Ok(s) => s,
            Err(e) => {
                let mut g = Group::default();
                g.add(Row::warning("Settings cannot be read", &e.to_string()));
                page.groups.push(g);
                return page;
            }
        };
        let mut g = Group::new(
            "Right-click menu",
            "Extra entries when you right-click an app in the app menu or task bar. Apps with their own settings \
             always have them.",
        );
        g.add(Row::switch(
            "set:menu_for_all",
            "Show for all applications",
            "Creates a personal copy of each app's launcher. The originals are not changed",
            s.menu_for_all,
        ));
        if self.caps.gpus.len() > 1 {
            g.add(Row::switch("set:menu_gpu", "Graphics card entries", "", s.menu_gpu));
        }
        g.add(Row::switch("set:menu_network", "Internet entries", "", s.menu_network));
        g.add(Row::switch("set:menu_files", "File access entries", "", s.menu_files));
        g.add(Row::switch("set:menu_profiles", "Profile entries", "", s.menu_profiles));
        if self.caps.is_kde() {
            g.add(Row::switch(
                "set:kde_submenu",
                "PermiTux submenu in Dolphin and on the desktop",
                "For launcher and AppImage files",
                s.kde_submenu,
            ));
        }
        page.groups.push(g);

        let mut g = Group::new("Settings of apps that are not installed", "");
        for c in self.store.apps().0.iter().filter(|c| self.app(&c.app_id).is_none()) {
            g.add(Row { remove: format!("remove-app:{}", c.app_id), ..Row::info(&c.app_id, "") });
        }
        if !g.rows.is_empty() {
            page.groups.push(g);
        }

        let caps = &self.caps;
        let mut g = Group::new("What this computer supports", "");
        let mut add = |title: &str, state: Result<String, String>| {
            let (image, text) = match state {
                Ok(t) => ("data-success", t),
                Err(t) => ("data-warning", t),
            };
            g.add(Row { icon: image.into(), ..Row::info(title, &text) });
        };
        let works = |r: &Result<_, String>, text: &str| r.as_ref().map(|_| text.to_owned()).map_err(Clone::clone);
        add("App isolation", works(&caps.bwrap, "Network, file and hardware permissions work"));
        let proxy = caps.dbus_proxy.as_ref().ok_or("Install the package xdg-dbus-proxy");
        add("Desktop services for restricted apps", proxy.map(|_| "Filtered access".into()).map_err(Into::into));
        add("Resource limits", works(&caps.systemd_run, "Processor, memory and process limits"));
        if caps.gpus.len() > 1 {
            add("Graphics card choice", Ok(format!("{} cards found", caps.gpus.len())));
        }
        page.groups.push(g);

        let mut g = Group::new("Removal", "");
        g.add(Row {
            icon: "edit-delete".into(),
            ..Row::link("remove-launchers", "Remove all launchers and menu entries", "Your settings are kept", "")
        });
        page.groups.push(g);
        page
    }
}
