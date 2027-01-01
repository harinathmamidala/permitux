use std::path::PathBuf;
use std::process::Command;

struct Qt {
    include: Vec<PathBuf>,
    lib: Vec<PathBuf>,
}

const LIBS: [&str; 3] = ["Qt6Widgets", "Qt6Gui", "Qt6Core"];

fn main() {
    let qt = from_pkg_config().or_else(from_qmake).expect(
        "the development files of Qt 6.2 or newer are needed: qt6-base on Arch, qt6-base-dev on Debian and Ubuntu, \
         qt6-qtbase-devel on Fedora, qt6-widgets-devel on openSUSE",
    );
    cxx_build::bridge("src/backend.rs")
        .file("src/window.cpp")
        .includes(&qt.include)
        .std("c++20")
        .compile("permitux-window");
    // After the C++ part, which needs them.
    for dir in &qt.lib {
        println!("cargo:rustc-link-search=native={}", dir.display());
    }
    for lib in LIBS {
        println!("cargo:rustc-link-lib=dylib={lib}");
    }
    for file in ["build.rs", "src/backend.rs", "src/window.cpp", "src/window.h"] {
        println!("cargo:rerun-if-changed={file}");
    }
}

fn from_pkg_config() -> Option<Qt> {
    let found = pkg_config::Config::new().atleast_version("6.2").cargo_metadata(false).probe("Qt6Widgets").ok()?;
    Some(Qt { include: found.include_paths, lib: found.link_paths })
}

/// Ubuntu 22.04 has no pkg-config files for Qt 6.
fn from_qmake() -> Option<Qt> {
    ["qmake6", "qmake-qt6", "/usr/lib/qt6/bin/qmake", "qmake"].iter().find_map(|qmake| {
        let ask = |what: &str| {
            let out = Command::new(qmake).args(["-query", what]).output().ok().filter(|o| o.status.success())?;
            Some(String::from_utf8_lossy(&out.stdout).trim().to_owned())
        };
        let version = ask("QT_VERSION")?;
        let mut parts = version.split('.').map(|n| n.parse::<u32>().unwrap_or(0));
        if parts.next()? != 6 || parts.next()? < 2 {
            return None;
        }
        let headers = PathBuf::from(ask("QT_INSTALL_HEADERS")?);
        let mut include = vec![headers.clone()];
        include.extend(["QtWidgets", "QtGui", "QtCore"].map(|m| headers.join(m)));
        Some(Qt { include, lib: vec![ask("QT_INSTALL_LIBS")?.into()] })
    })
}
