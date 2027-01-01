//! Operates the window's logic with a temporary home directory and checks what
//! ends up on disk.

use super::page::{Control, Row};
use super::*;
use permitux_core::gpu::{Gpu, GpuKind};
use permitux_core::policy::*;
use permitux_core::store::AppConfig;
use serde_json::json;
use std::fs;
use std::path::PathBuf;

fn card(pci: &str, name: &str, kind: GpuKind, driver: &str) -> Gpu {
    Gpu {
        pci: pci.into(),
        vendor: 0x1002,
        device: 1,
        name: name.into(),
        kind,
        driver: driver.into(),
        render_node: Some("/dev/dri/renderD128".into()),
        card_node: None,
    }
}

fn caps() -> Capabilities {
    Capabilities {
        bwrap: Ok("/usr/bin/bwrap".into()),
        overlay: true,
        dbus_proxy: Some("/usr/bin/xdg-dbus-proxy".into()),
        landlock_abi: 12,
        seccomp: true,
        systemd_run: Ok("/usr/bin/systemd-run".into()),
        controllers: ["cpu", "memory", "pids"].map(String::from).into(),
        flatpak: None,
        snap: None,
        gpus: vec![
            card("0000:01:00.0", "NVIDIA GeForce GTX 1650", GpuKind::Dedicated, "nvidia"),
            card("0000:05:00.0", "AMD Radeon 780M", GpuKind::Integrated, "amdgpu"),
        ],
        wayland: true,
        desktop: "KDE".into(),
    }
}

struct World {
    _dir: tempfile::TempDir,
    home: PathBuf,
    ui: Ui,
}

impl World {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let (home, sys) = (dir.path().join("home"), dir.path().join("sys"));
        fs::create_dir_all(home.join("Projects")).unwrap();
        fs::create_dir_all(sys.join("applications")).unwrap();
        for (id, name) in [("one", "One & Only <b>"), ("two", "Two")] {
            let text = format!("[Desktop Entry]\nType=Application\nName={name}\nExec=/bin/sh\n");
            fs::write(sys.join(format!("applications/{id}.desktop")), text).unwrap();
        }
        let mut paths = Paths::from_lookup(|k| (k == "HOME").then(|| home.clone().into())).unwrap();
        paths.data_dirs = vec![paths.xdg_data.clone(), sys];
        let home = paths.home.clone();
        Self { _dir: dir, home, ui: Ui::new(paths, caps()) }
    }

    fn saved(&self, id: &str) -> Option<AppConfig> {
        self.ui.store.app(id).unwrap()
    }

    /// A control as it is on the page. It must be usable, as in the real window.
    fn row(&self, key: &str) -> Row {
        let page = self.ui.page();
        let row = page.groups.into_iter().flat_map(|g| g.rows).find(|r| r.key == key);
        row.unwrap_or_else(|| panic!("no row \"{key}\""))
    }

    fn set(&mut self, key: &str, value: Value) {
        let row = self.row(key);
        assert!(row.visible && row.enabled, "{key} cannot be used now");
        self.ui.change(key, &value);
    }

    fn question(&mut self) -> Question {
        let found = self.ui.take_effects().into_iter().find_map(|e| match e {
            Effect::Ask(q) => Some(q),
            _ => None,
        });
        found.expect("no question was asked")
    }

    fn choose(&mut self, key: &str, option: &str) {
        let options = self.row(key).options;
        let i = options.iter().position(|o| o == option).unwrap_or_else(|| panic!("{option} not in {options:?}"));
        self.set(key, json!(i));
    }
}

#[test]
fn looking_around_changes_nothing() {
    let mut w = World::new();
    for s in SECTIONS {
        w.ui.show_section(s);
        let page = w.ui.page();
        assert_eq!(page.id, format!("section:{s}"));
        assert!(!page.title.is_empty() && !page.back && (!page.groups.is_empty() || !page.empty.is_empty()), "{s}");
    }
    w.ui.open_app("one");
    w.ui.activate("details");
    assert!(w.ui.page().groups[0].rows.iter().any(|r| r.title == "Command" && r.text == "/bin/sh"));
    w.ui.back();
    assert_eq!(w.ui.page().title, "One & Only <b>");
    w.ui.back();
    assert!(!w.ui.page().back);
    assert!(w.saved("one").is_none() && !w.home.join(".local/share/applications/one.desktop").exists());
}

#[test]
fn changes_take_effect_only_when_saved() {
    let mut w = World::new();
    w.ui.open_app("one");
    w.set("network", json!(false));
    w.choose("home", "Private");
    assert!(w.ui.page().dirty && w.saved("one").is_none());
    assert!(w.ui.save() && !w.ui.page().dirty);
    let p = w.saved("one").unwrap().policy;
    assert_eq!((p.network.access, p.files.home), (NetworkAccess::Blocked, HomeAccess::Private));
    assert!(w.home.join(".local/share/applications/one.desktop").exists());
    assert!(w.saved("two").is_none(), "other apps are unaffected");

    // Details keep the unsaved state below them.
    w.set("camera", json!(false));
    w.ui.activate("details");
    w.ui.back();
    assert!(w.ui.page().dirty && !w.row("camera").on);

    // Leaving asks. "Cancel" stays, "Discard" drops the change.
    w.ui.show_section("network");
    assert_eq!(w.question().buttons.len(), 3);
    w.ui.answer("cancel", "");
    assert!(w.ui.page().id == "app:one" && w.ui.page().dirty);
    w.ui.close();
    w.question();
    w.ui.answer("discard", "");
    assert_eq!(w.ui.take_effects(), [Effect::Quit]);
    assert!(w.saved("one").unwrap().policy.hardware.camera);

    // "Save" keeps it and goes on.
    w.ui.open_app("one");
    w.set("camera", json!(false));
    w.ui.show_section("network");
    w.question();
    w.ui.answer("save", "");
    assert!(!w.saved("one").unwrap().policy.hardware.camera);
    assert_eq!(w.ui.page().section, "network");
    assert!(w.ui.page().groups[0].rows.iter().any(|r| r.key == "app:one"));
}

#[test]
fn cards_are_offered_once_and_by_name() {
    let mut w = World::new();
    w.ui.open_app("one");
    let row = w.row("gpu");
    assert_eq!(row.options, ["Only NVIDIA GeForce GTX 1650", "Only AMD Radeon 780M", "Both graphics cards"]);
    assert_eq!(row.value, 2);
    w.choose("gpu", "Only AMD Radeon 780M");
    assert!(w.ui.save());
    assert_eq!(w.saved("one").unwrap().policy.gpu, GpuChoice::Specific("0000:05:00.0".into()));
    assert_eq!(w.ui.summary(&w.ui.apps[0].clone()), "Only AMD Radeon 780M");

    // A profile that asks for the faster card shows which one that is.
    w.choose("profile", "Performance");
    let row = w.row("gpu");
    assert_eq!(row.options[row.value as usize], "Only NVIDIA GeForce GTX 1650");

    // A card that has been removed stays visible as the current choice.
    w.choose("profile", "Custom");
    w.ui.caps.gpus[1].pci = "0000:09:00.0".into();
    let row = w.row("gpu");
    assert_eq!(row.options[row.value as usize], "Graphics card that is no longer present");
    w.set("gpu", json!(row.value));
    w.ui.save();
    assert_eq!(w.saved("one").unwrap().policy.gpu, GpuChoice::Specific("0000:05:00.0".into()));
}

#[test]
fn a_profile_decides_until_custom_is_chosen_again() {
    let mut w = World::new();
    w.ui.open_app("one");
    w.set("limit:memory", json!(true));
    w.set("amount:memory", json!(700));
    w.choose("profile", "Strict Privacy");
    let camera = w.row("camera");
    assert!(!camera.on && !camera.enabled);
    // Nothing reaches the profile from an app's page.
    w.ui.change("camera", &json!(true));
    assert!(!w.row("camera").on);
    assert!(w.ui.save());
    assert_eq!(w.saved("one").unwrap().profile.as_deref(), Some("strict-privacy"));
    w.choose("profile", "Custom");
    assert!(w.row("camera").on && w.row("amount:memory").value == 700);
    w.ui.save();
    assert!(w.saved("one").unwrap().profile.is_none());
}

#[test]
fn one_card_or_both_for_all_apps_and_for_one() {
    const NVIDIA: &str = "Only NVIDIA GeForce GTX 1650";
    const AMD: &str = "Only AMD Radeon 780M";
    const BOTH: &str = "Both graphics cards";
    let only = |slot: &str| GpuChoice::Specific(format!("0000:{slot}:00.0"));
    let shown = |w: &World, key: &str| w.row(key).options[w.row(key).value as usize].clone();
    let mut w = World::new();
    w.ui.show_section("graphics");
    assert_eq!(shown(&w, "card"), BOTH);
    w.choose("card", NVIDIA);
    assert_eq!(w.ui.store.settings().unwrap().gpu, only("01"));
    assert_eq!(shown(&w, "card"), NVIDIA);
    // It works through the launchers, for apps without settings too.
    assert!(w.home.join(".local/share/applications/two.desktop").exists() && w.saved("two").is_none());

    // An app shows what it gets, and can differ.
    w.ui.open_app("one");
    assert_eq!((shown(&w, "gpu").as_str(), w.row("gpu").text.as_str()), (NVIDIA, "The same as for all applications"));
    for (name, saved) in [(AMD, only("05")), (BOTH, GpuChoice::Both), (NVIDIA, GpuChoice::Default), (BOTH, GpuChoice::Both)] {
        w.choose("gpu", name);
        assert!(w.ui.save());
        assert_eq!((w.saved("one").unwrap().policy.gpu, shown(&w, "gpu").as_str()), (saved, name));
    }
    w.ui.show_section("graphics");
    let own = &w.ui.page().groups[2];
    assert!(own.title == "With their own choice" && own.rows[0].state == BOTH);

    w.choose("card", BOTH);
    assert_eq!(w.ui.store.settings().unwrap().gpu, GpuChoice::Default);
    assert!(!w.home.join(".local/share/applications/two.desktop").exists());
    assert!(w.ui.page().groups.iter().all(|g| g.title != "With their own choice"));

    // Computers with one card never see any of this.
    w.ui.show_section("apps");
    w.ui.caps.gpus.truncate(1);
    w.ui.show_section("graphics");
    assert!(w.ui.page().section == "apps" && w.ui.page().hidden == ["graphics"]);
    w.ui.open_app("one");
    assert!(w.ui.page().groups.iter().flat_map(|g| &g.rows).all(|r| r.key != "gpu"));
}

#[test]
fn folders_can_be_added_changed_and_removed() {
    let mut w = World::new();
    w.ui.open_app("one");
    w.ui.activate("add-folder");
    assert_eq!(w.ui.take_effects(), [Effect::PickFolder]);
    let projects = w.home.join("Projects");
    w.ui.add_folder(&projects);
    w.ui.add_folder(&projects);
    let key = format!("custom:{}", projects.display());
    w.choose(&key, "Read and write");
    w.ui.activate("open:folders");
    w.choose("folder:1", "No access");
    w.ui.save();
    let f = w.saved("one").unwrap().policy.files;
    assert_eq!(f.custom, [CustomFolder { path: projects.clone(), access: Access::ReadWrite }]);
    assert_eq!(f.folders.values().collect::<Vec<_>>(), [&Access::None]);
    // The whole home folder would undo everything else.
    let home = w.home.clone();
    w.ui.take_effects();
    w.ui.add_folder(&home);
    assert!(matches!(&w.ui.take_effects()[..], [Effect::Notify(_)]) && !w.ui.page().dirty);
    w.ui.activate(&w.row(&key).remove);
    w.ui.save();
    assert!(w.saved("one").unwrap().policy.files.custom.is_empty());
}

#[test]
fn profiles_can_be_made_used_and_deleted() {
    let mut w = World::new();
    w.ui.show_section("profiles");
    w.ui.activate("new-profile");
    assert!(!w.question().field.is_empty());
    w.ui.answer("create", " Work ");
    assert_eq!(w.ui.page().title, "Work");
    w.set("network", json!(false));
    w.ui.save();
    w.ui.open_app("one");
    w.choose("profile", "Work");
    w.ui.save();
    assert_eq!(w.ui.store.effective_policy("one").unwrap().network.access, NetworkAccess::Blocked);

    let id = w.saved("one").unwrap().profile.unwrap();
    w.ui.activate(&format!("profile:{id}"));
    w.ui.take_effects();
    w.ui.activate("remove-profile");
    assert!(matches!(&w.ui.take_effects()[..], [Effect::Notify(t)] if t.contains("Still used")));
    w.ui.activate("remove-app:one");
    w.question();
    w.ui.answer("remove", "");
    assert!(w.saved("one").is_none());
    w.ui.activate(&format!("profile:{id}"));
    w.ui.activate("remove-profile");
    w.question();
    w.ui.answer("remove", "");
    assert!(w.ui.store.profile(&id).is_err());
}

#[test]
fn search_filter_and_settings() {
    let mut w = World::new();
    w.ui.show_section("apps");
    let count = |w: &World| w.ui.page().groups[0].rows.len();
    assert_eq!(count(&w), 2);
    w.ui.change("search", &json!(" TWO "));
    assert_eq!(count(&w), 1);
    assert_eq!(w.ui.page().query, " TWO ");
    w.ui.change("search", &json!("nothing like this"));
    assert!(!w.ui.page().empty.is_empty() && w.ui.page().groups.is_empty());
    w.ui.change("search", &json!(""));
    w.ui.change("filter", &json!(1));
    assert!(w.ui.page().groups.is_empty());

    w.ui.show_section("settings");
    w.set("set:menu_files", json!(false));
    assert!(!w.ui.store.settings().unwrap().menu_files && !w.row("set:menu_files").on);

    // Settings left behind by a removed app can be deleted.
    w.ui.store.save_app(&AppConfig::custom("gone", Policy::default())).unwrap();
    let left = w.ui.page().groups.into_iter().flat_map(|g| g.rows).find(|r| r.title == "gone").unwrap();
    w.ui.activate(&left.remove);
    w.question();
    w.ui.answer("remove", "");
    assert!(w.saved("gone").is_none());
}

#[test]
fn damaged_settings_are_reported_and_can_be_removed() {
    let mut w = World::new();
    fs::create_dir_all(w.home.join(".config/permitux/apps")).unwrap();
    fs::write(w.home.join(".config/permitux/apps/one.toml"), "nonsense").unwrap();
    w.ui.show_section("apps");
    assert_eq!(w.ui.page().groups[0].title, "Needs attention");
    w.ui.open_app("one");
    assert!(w.ui.page().groups[0].rows[1].title.contains("will not start"));
    w.ui.activate("details");
    w.ui.activate("remove-app:one");
    w.question();
    w.ui.answer("remove", "");
    assert!(w.saved("one").is_none());
}

#[test]
fn nonsense_from_the_page_is_ignored() {
    let mut w = World::new();
    w.ui.open_app("one");
    for key in ["", ":", "home", "gpu", "folder:99", "folder:x", "custom:/nope", "limit:x", "amount:x", "priority", "x"] {
        w.ui.change(key, &json!(99));
        w.ui.activate(key);
    }
    assert!(!w.ui.page().dirty);
    w.ui.answer("remove", "");
    w.ui.open_app("missing");
    w.ui.show_section("missing");
    assert_eq!(w.ui.page().id, "app:one");
    assert!(w.ui.page().groups.iter().flat_map(|g| &g.rows).all(|r| r.control == Control::None || !r.key.is_empty()));
}
