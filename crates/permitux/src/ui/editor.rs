//! The controls for one policy, used for applications and for profiles.
//!
//! Controls that cannot be enforced are not shown. They are listed with the
//! reason at the end instead.

use super::page::{Button, Control, Group, Page, Row, icon};
use super::{AppEdit, ProfileEdit, Ui, View};
use permitux_core::discovery::{App, Kind};
use permitux_core::flatpak::Permissions;
use permitux_core::folders::Folder;
use permitux_core::gpu::{self, Gpu};
use permitux_core::integration;
use permitux_core::policy::*;
use permitux_core::sandbox::existing_app_data;
use permitux_core::store::Profile;
use permitux_core::support::{Feature, Support, required, support};
use serde_json::Value;
use std::path::{Path, PathBuf};

const HOME: [HomeAccess; 3] = [HomeAccess::Full, HomeAccess::ReadOnly, HomeAccess::Private];
const FOLDER: [Option<Access>; 4] = [None, Some(Access::None), Some(Access::ReadOnly), Some(Access::ReadWrite)];
const CUSTOM: [Access; 3] = [Access::None, Access::ReadOnly, Access::ReadWrite];
const PRIORITY: [Priority; 3] = [Priority::Low, Priority::Normal, Priority::High];

const ALL: [Feature; 16] = {
    use Feature::*;
    [
        NetworkBlock, Files, Gpu, Camera, Audio, Bluetooth, Usb, Printers, ScreenCapture, Keyring, X11, Cpu, Memory,
        Processes, Priority, Background,
    ]
};

fn position<T: PartialEq>(list: &[T], item: &T) -> usize {
    list.iter().position(|x| x == item).unwrap_or(0)
}

fn total_memory_mb() -> u64 {
    std::fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|t| t.lines().next()?.split_whitespace().nth(1)?.parse::<u64>().ok())
        .map_or(8192, |kb| kb / 1024)
}

/// Lowest, highest, step and suggested value of a limit.
fn limit_range(f: Feature) -> [u64; 4] {
    let memory = total_memory_mb();
    match f {
        Feature::Cpu => [1, 100, 5, 50],
        Feature::Memory => [64, memory.max(1024), 256, (memory / 2).max(512)],
        _ => [8, 100_000, 50, 500],
    }
}

fn limit_slot(r: &mut Resources, key: &str, value: Option<u64>) {
    match key {
        "cpu" => r.cpu_percent = value.map(|v| v as u32),
        "memory" => r.memory_mb = value,
        _ => r.max_processes = value,
    }
}

fn limit_feature(key: &str) -> Option<Feature> {
    match key {
        "cpu" => Some(Feature::Cpu),
        "memory" => Some(Feature::Memory),
        "processes" => Some(Feature::Processes),
        _ => None,
    }
}

fn switch_slot<'a>(p: &'a mut Policy, key: &str) -> Option<&'a mut bool> {
    Some(match key {
        "keep" => &mut p.files.keep_app_data,
        "camera" => &mut p.hardware.camera,
        "audio" => &mut p.hardware.audio,
        "bluetooth" => &mut p.hardware.bluetooth,
        "usb" => &mut p.hardware.usb,
        "printers" => &mut p.hardware.printers,
        "screen" => &mut p.hardware.screen_capture,
        "keyring" => &mut p.privacy.keyring,
        "x11" => &mut p.privacy.x11,
        "background" => &mut p.resources.background,
        _ => return None,
    })
}

/// The only things there are to choose: each card alone, or all of them.
pub(super) fn card_choices(gpus: &[Gpu]) -> Vec<(GpuChoice, String)> {
    let alone = |(g, name): (&Gpu, String)| (GpuChoice::Specific(g.pci.clone()), format!("Only {name}"));
    let mut list: Vec<_> = gpu::choices(gpus).into_iter().map(alone).collect();
    list.push((GpuChoice::Both, gpu::all_label(gpus).to_owned()));
    list
}

/// A choice as it stands in that list. Profiles may ask for "the faster card",
/// which is the card that means here.
fn in_list(choice: &GpuChoice, gpus: &[Gpu]) -> GpuChoice {
    match gpu::resolve(choice, gpus) {
        Ok(None) => GpuChoice::Both,
        Ok(Some(g)) => GpuChoice::Specific(g.pci.clone()),
        Err(_) => choice.clone(),
    }
}

/// The list of cards with `chosen` selected. A card that is gone stays visible
/// as such, so that nothing changes unasked.
pub(super) fn card_row(key: &str, title: &str, text: &str, chosen: &GpuChoice, gpus: &[Gpu]) -> Row {
    let choices = card_choices(gpus);
    let mut labels: Vec<&str> = choices.iter().map(|(_, name)| name.as_str()).collect();
    let gone = gpu::choice_label(chosen, gpus);
    let chosen = in_list(chosen, gpus);
    let index = choices.iter().position(|(c, _)| *c == chosen).unwrap_or_else(|| {
        labels.push(&gone);
        labels.len() - 1
    });
    Row::choice(key, title, text, &labels, index)
}

/// Builds the groups for one policy.
struct Editor<'a> {
    ui: &'a Ui,
    /// `None` when editing a profile, which is not tied to one application.
    app: Option<&'a App>,
    policy: &'a Policy,
}

impl Editor<'_> {
    fn support(&self, f: Feature) -> Support {
        self.app.map_or(Support::Full, |app| support(app, &self.ui.caps, f))
    }

    fn ok(&self, f: Feature) -> bool {
        self.support(f).available()
    }

    fn note(&self, f: Feature, otherwise: &str) -> String {
        match self.support(f) {
            Support::Partial(note) => note,
            _ => otherwise.to_owned(),
        }
    }

    fn open(&self, part: &str) -> bool {
        self.ui.open.contains(part)
    }

    fn groups(&self) -> Vec<Group> {
        [self.network(), self.files(), self.graphics(), self.hardware(), self.resources(), self.unavailable()]
            .into_iter()
            .filter(|g| !g.rows.is_empty())
            .collect()
    }

    fn network(&self) -> Group {
        let mut g = Group::new("Network", "");
        if self.ok(Feature::NetworkBlock) {
            g.add(Row::switch(
                "network",
                "Internet and network access",
                "Off: the app cannot reach the internet, your local network or other programs on this computer",
                !self.policy.restricts_network(),
            ));
        }
        g
    }

    fn files(&self) -> Group {
        let mut g = Group::new("Files and folders", &self.note(Feature::Files, ""));
        if !self.ok(Feature::Files) {
            return g;
        }
        let p = &self.policy.files;
        let explain = match p.home {
            HomeAccess::Full => "The app can read and change your files",
            HomeAccess::ReadOnly => "The app can read your files. Its changes are not kept",
            HomeAccess::Private => "The app sees an empty home folder of its own, plus the folders you allow below",
        };
        g.add(Row::choice(
            "home",
            "Your personal files",
            explain,
            &["Full access", "Read only", "Private"],
            position(&HOME, &p.home),
        ));

        let home = &self.ui.paths.home;
        let data: Vec<String> = self
            .app
            .iter()
            .filter(|a| !matches!(a.kind, Kind::Flatpak { .. }))
            .flat_map(|a| existing_app_data(a, &self.ui.paths))
            .map(|d| match d.strip_prefix(home) {
                Ok(rest) => format!("~/{}", rest.display()),
                Err(_) => d.display().to_string(),
            })
            .collect();
        let text = if data.is_empty() {
            "The app can still use its own settings folders".to_owned()
        } else {
            format!("The app can still use: {}", data.join(", "))
        };
        let useful = self.app.is_none() || !data.is_empty();
        g.add(
            Row::switch("keep", "Keep existing app settings", &text, p.keep_app_data)
                .shown(useful && p.home == HomeAccess::Private),
        );

        let open = self.open("folders");
        g.add(Row::expander("folders", "Individual folders", "Make exceptions for single folders", open));
        for (i, f) in Folder::ALL.iter().enumerate() {
            let chosen = position(&FOLDER, &p.folders.get(f).copied());
            let options = ["Same as personal files", "No access", "Read only", "Read and write"];
            g.add(Row::choice(&format!("folder:{i}"), f.label(), "", &options, chosen).indented().shown(open));
        }
        for c in &p.custom {
            let path = c.path.display().to_string();
            let options = ["No access", "Read only", "Read and write"];
            g.add(Row {
                remove: format!("drop-folder:{path}"),
                ..Row::choice(&format!("custom:{path}"), &path, "", &options, position(&CUSTOM, &c.access))
            });
        }
        g.add(Row { icon: "folder-add".into(), ..Row::link("add-folder", "Add another folder", "", "") });
        g
    }

    fn graphics(&self) -> Group {
        let mut g = Group::new("Graphics", "");
        let gpus = &self.ui.caps.gpus;
        if !self.ok(Feature::Gpu) || gpus.len() < 2 {
            return g;
        }
        let set = &self.policy.gpu;
        let (chosen, own) = self.ui.card(set);
        let text = match (gpu::resolve(&chosen, gpus), own) {
            (_, false) => "The same as for all applications",
            (Ok(None), true) => "The app can use every card and decides by itself",
            (_, true) => "Most apps follow this, but an app can still look for another card by itself",
        };
        g.add(card_row("gpu", "Graphics card", text, &chosen, gpus));
        g
    }

    fn hardware(&self) -> Group {
        let mut g = Group::new("Hardware and privacy", "");
        let sound = "Linux sound systems do not separate speakers from the microphone";
        for (f, key, text) in [
            (Feature::Camera, "camera", ""),
            (Feature::Audio, "audio", sound),
            (Feature::Bluetooth, "bluetooth", ""),
            (Feature::Usb, "usb", "Security keys, phones and serial adapters"),
            (Feature::Printers, "printers", ""),
            (Feature::ScreenCapture, "screen", ""),
            (Feature::Keyring, "keyring", "Passwords stored in the desktop keyring"),
            (Feature::X11, "x11", ""),
        ] {
            if self.ok(f) {
                let on = switch_slot(&mut self.policy.clone(), key).is_some_and(|v| *v);
                g.add(Row::switch(key, f.label(), &self.note(f, text), on));
            }
        }
        g
    }

    fn resources(&self) -> Group {
        let mut g = Group::new("Resources", "");
        let p = &self.policy.resources;
        for (key, unit, current) in [
            ("cpu", "Percent of the whole processor", p.cpu_percent.map(u64::from)),
            ("memory", "Megabytes", p.memory_mb),
            ("processes", "Processes and threads together", p.max_processes),
        ] {
            let Some(f) = limit_feature(key).filter(|f| self.ok(*f)) else { continue };
            let [min, max, step, suggested] = limit_range(f);
            g.add(Row::switch(&format!("limit:{key}"), f.label(), &self.note(f, ""), current.is_some()));
            g.add(Row {
                control: Control::Number,
                key: format!("amount:{key}"),
                value: current.unwrap_or(suggested),
                min,
                max: max.max(current.unwrap_or(0)),
                step,
                indent: true,
                visible: current.is_some(),
                ..Row::info(unit, "")
            });
        }
        if self.ok(Feature::Priority) {
            g.add(Row::choice(
                "priority",
                "Processor priority",
                "Who goes first when the processor is busy",
                &["Low", "Normal", "High"],
                position(&PRIORITY, &p.priority),
            ));
        }
        if self.ok(Feature::Background) {
            let note = self.note(Feature::Background, "Off: everything ends when the main process ends");
            g.add(Row::switch("background", "May keep running in the background", &note, p.background));
        }
        g
    }

    fn unavailable(&self) -> Group {
        let mut g = Group::new("Not available for this app", "");
        if self.app.is_none() {
            return g;
        }
        let missing: Vec<(Feature, String)> = ALL
            .into_iter()
            .filter_map(|f| match self.support(f) {
                Support::Unavailable(why) => Some((f, why)),
                _ => None,
            })
            .collect();
        let Some((_, first)) = missing.first() else { return g };
        // One sentence is enough when everything fails for the same reason.
        if missing.len() == ALL.len() && missing.iter().all(|(_, why)| why == first) {
            g.add(Row::info("No controls", first));
            return g;
        }
        let open = self.open("missing");
        let title = format!("{} controls", missing.len());
        g.add(Row::expander("missing", &title, "PermiTux only offers what it can enforce", open));
        for (f, why) in &missing {
            g.add(Row::info(f.label(), why).indented().shown(open));
        }
        g
    }
}

impl Ui {
    /// Profiles that need something this app cannot have are not offered.
    fn usable_profiles(&self, e: &AppEdit) -> Vec<Profile> {
        let fits = |p: &Profile| {
            e.profile.as_deref() == Some(&p.id)
                || required(&p.policy).iter().all(|f| {
                    support(&e.app, &self.caps, *f).available() || f.is_preference() || f.covered_by_platform(&e.app)
                })
        };
        self.store.profiles().unwrap_or_default().into_iter().filter(fits).collect()
    }

    pub(super) fn app_page(&self, e: &AppEdit) -> Page {
        let mut page = Page { id: format!("app:{}", e.app.id), title: e.app.name.clone(), ..Page::default() };
        let mut head = Group::default();
        head.add(Row { icon: icon(e.app.icon.as_deref()), ..Row::info(&e.app.name, &e.app.description) });
        if let Some(why) = &e.damaged {
            head.add(Row::warning("The saved settings cannot be read, so this app will not start", why));
        }
        page.groups.push(head);

        let none = Policy::default();
        let mut policy = &none;
        let profiles = self.usable_profiles(e);
        let mut locked = false;
        if !matches!(e.app.kind, Kind::Indirect { .. }) {
            page.editable = true;
            page.buttons.push(Button::new("launch", "Open", "media-playback-start"));
            let chosen = e.profile.as_ref().and_then(|id| profiles.iter().position(|p| &p.id == id));
            let mut names = vec!["Custom"];
            names.extend(profiles.iter().map(|p| p.name.as_str()));
            locked = chosen.is_some();
            policy = chosen.map_or(&e.custom, |i| &profiles[i].policy);
            let text = if locked {
                "The profile decides. Choose Custom to set each permission yourself"
            } else {
                "Set each permission below"
            };
            let mut g = Group::new("Profile", "");
            g.add(Row::choice("profile", "Use a profile", text, &names, chosen.map_or(0, |i| i + 1)));
            page.groups.push(g);
        }
        page.buttons.push(Button::new("details", "Details", "documentinfo"));
        for mut g in (Editor { ui: self, app: Some(&e.app), policy }).groups() {
            if locked {
                for r in &mut g.rows {
                    // What is hidden in folded parts can still be looked at.
                    r.enabled = matches!(r.control, Control::Expander | Control::None) && r.key != "add-folder";
                    r.remove.clear();
                }
                g.rows.retain(|r| r.key != "add-folder");
            }
            page.groups.push(g);
        }
        page
    }

    pub(super) fn profile_page(&self, e: &ProfileEdit) -> Page {
        let mut groups = Editor { ui: self, app: None, policy: &e.profile.policy }.groups();
        let mut g = Group::default();
        let title = if e.profile.builtin { "Restore original settings" } else { "Delete profile" };
        g.add(Row { icon: "edit-delete".into(), ..Row::link("remove-profile", title, "", "") });
        groups.push(g);
        Page {
            id: format!("profile:{}", e.profile.id),
            title: e.profile.name.clone(),
            editable: true,
            groups,
            ..Page::default()
        }
    }

    pub(super) fn details_page(&self) -> Page {
        let Some(View::App(e)) = self.stack.first() else { return Page::default() };
        let app = &e.app;
        let mut g = Group::new("Application", "");
        let mut add = |title: &str, value: &str| g.add(Row::info(title, value));
        add("Type", app.kind.label());
        add("Source", app.source(&self.paths));
        if let Some(f) = &app.program {
            add("Program", &f.display().to_string());
        }
        add("Command", &app.argv.join(" "));
        if let Some(f) = &app.desktop_file {
            add("Launcher file", &f.display().to_string());
        }
        add("ID", &app.id);
        let mut groups = vec![g];

        if let (Kind::Flatpak { app_id }, Some(flatpak)) = (&app.kind, &self.caps.flatpak) {
            let note = "PermiTux's settings are applied on top of these";
            let mut g = Group::new("Permissions the Flatpak itself asks for", note);
            let lines = Permissions::query(flatpak, app_id).map_or_else(|why| vec![why], |p| p.describe());
            for line in lines {
                g.add(Row::info(&line, ""));
            }
            groups.push(g);
        }
        if e.configured {
            let mut g = Group::new("Starting this app", "");
            let text = if integration::is_companion(app, &self.paths) {
                "This app's own launcher is in your personal folder, where PermiTux changes nothing. Use the \
                 additional launcher marked (PermiTux). The original one starts the app without restrictions"
            } else {
                "The app menu, file associations and the task bar use your settings. Starting the app from a terminal \
                 or from another program does not"
            };
            g.add(Row::info("When the settings apply", text));
            let key = format!("remove-app:{}", app.id);
            g.add(Row { icon: "edit-delete".into(), ..Row::link(&key, "Remove PermiTux settings", "", "") });
            groups.push(g);
        }
        Page { id: "details".into(), title: format!("{}: Details", app.name), groups, ..Page::default() }
    }

    fn policy_mut(&mut self) -> Option<&mut Policy> {
        match self.stack.last_mut()? {
            // A profile's own settings are changed on the profile's page.
            View::App(e) if e.profile.is_none() => Some(&mut e.custom),
            View::Profile(e) => Some(&mut e.profile.policy),
            _ => None,
        }
    }

    pub(super) fn edit(&mut self, key: &str, value: &Value) {
        if key == "profile" {
            return self.choose_profile(value.as_u64().unwrap_or(0) as usize);
        }
        let cards = card_choices(&self.caps.gpus);
        let general = in_list(&self.general_card(), &self.caps.gpus);
        let Some(p) = self.policy_mut() else { return };
        let before = p.clone();
        let (on, n) = (value.as_bool().unwrap_or(false), value.as_u64().unwrap_or(0) as usize);
        let (verb, arg) = key.split_once(':').unwrap_or((key, ""));
        match verb {
            "network" => p.network.access = if on { NetworkAccess::Allowed } else { NetworkAccess::Blocked },
            "home" => {
                if let Some(h) = HOME.get(n) {
                    p.files.home = *h;
                }
            }
            "folder" => {
                let folder = arg.parse().ok().and_then(|i: usize| Folder::ALL.get(i));
                match (folder, FOLDER.get(n)) {
                    (Some(f), Some(Some(a))) => {
                        p.files.folders.insert(*f, *a);
                    }
                    (Some(f), Some(None)) => {
                        p.files.folders.remove(f);
                    }
                    _ => {}
                }
            }
            "custom" => {
                let entry = p.files.custom.iter_mut().find(|c| c.path == Path::new(arg));
                if let (Some(c), Some(a)) = (entry, CUSTOM.get(n)) {
                    c.access = *a;
                }
            }
            // The entry for a card that is not there keeps what is set.
            "gpu" => {
                if let Some((choice, _)) = cards.into_iter().nth(n) {
                    // The same as everywhere means following it from now on.
                    p.gpu = if choice == general { GpuChoice::Default } else { choice };
                }
            }
            "limit" => {
                if let Some(f) = limit_feature(arg) {
                    limit_slot(&mut p.resources, arg, on.then(|| limit_range(f)[3]));
                }
            }
            "amount" => {
                if let Some(f) = limit_feature(arg) {
                    limit_slot(&mut p.resources, arg, Some((n as u64).max(limit_range(f)[0])));
                }
            }
            "priority" => {
                if let Some(v) = PRIORITY.get(n) {
                    p.resources.priority = *v;
                }
            }
            _ => {
                if let Some(slot) = switch_slot(p, key) {
                    *slot = on;
                }
            }
        }
        self.dirty |= self.policy_mut().is_some_and(|p| *p != before);
    }

    fn choose_profile(&mut self, n: usize) {
        let Some(View::App(e)) = self.stack.last() else { return };
        let id = n.checked_sub(1).and_then(|i| self.usable_profiles(e).get(i).map(|p| p.id.clone()));
        if let Some(View::App(e)) = self.stack.last_mut()
            && e.profile != id
        {
            e.profile = id;
            self.dirty = true;
        }
    }

    pub(super) fn push_folder(&mut self, path: PathBuf) {
        let Some(p) = self.policy_mut() else { return };
        if !p.files.custom.iter().any(|c| c.path == path) {
            p.files.custom.push(CustomFolder { path, access: Access::ReadOnly });
            self.dirty = true;
        }
    }

    pub(super) fn drop_folder(&mut self, path: &str) {
        let Some(p) = self.policy_mut() else { return };
        let before = p.files.custom.len();
        p.files.custom.retain(|c| c.path != Path::new(path));
        self.dirty |= p.files.custom.len() != before;
    }
}

impl Ui {
    /// What is set for all applications.
    pub(super) fn general_card(&self) -> GpuChoice {
        self.store.settings().map(|s| s.gpu).unwrap_or_default()
    }

    /// The choice that counts for a policy, and whether it differs from the one
    /// for all applications.
    pub(super) fn card(&self, set: &GpuChoice) -> (GpuChoice, bool) {
        let general = self.general_card();
        if *set == GpuChoice::Default {
            return (general, false);
        }
        let own = in_list(set, &self.caps.gpus) != in_list(&general, &self.caps.gpus);
        (set.clone(), own)
    }
}
