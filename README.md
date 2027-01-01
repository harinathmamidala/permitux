# PermiTux

**App permissions for Linux, like on your phone.** Choose for each application whether it
may use the internet, your files, the camera, the sound or the graphics card.

Works with apps from your distribution, Flatpaks and AppImages, on KDE Plasma, GNOME, XFCE,
Cinnamon, MATE, LXQt and Budgie. No root, no background service.

![The list of applications, with what each one is denied](docs/images/applications.png)

## Features

### One page per app

Turn things off with a switch. What is off is blocked by the Linux kernel, not just hidden.

![The page of an app: internet, camera and sound are turned off](docs/images/app.png)

| | What you can decide |
|---|---|
| **Internet** | On or off |
| **Files** | Full access, read only (changes are not kept), or a private home folder. Exceptions for single folders |
| **Hardware** | Camera, sound and microphone, Bluetooth, USB, printers, screen capture |
| **Graphics card** | Only one card, or both |
| **Resources** | Limits for processor, memory and number of processes |
| **Privacy** | Saved passwords, and other windows under X11 |

### Choose the graphics card

On computers with two cards: only the first, only the second, or both. For all apps at once,
and differently for single ones. Cards are shown by name, for OpenGL, Vulkan and CUDA.

![The graphics page with its three choices](docs/images/graphics.png)

### Right-click for just this once

Open an app without internet or with another graphics card one time, straight from the app
menu. Your saved settings stay as they are.

<img src="docs/images/menu.png" width="640" alt="PermiTux entries in the right-click menu of an app in KDE Plasma">

### And also

* **Profiles** such as *Strict Privacy* or *Battery Saver*, or your own.
* **Honest.** If a restriction cannot be enforced, the app does not start and you are told
  why. Switches that would do nothing on your computer are not shown.
* **Leaves your system alone.** It changes no system files and no files of other apps, and
  one command removes everything it made.
* **Small.** About 30 MB of memory while the window is open, nothing once it is closed.

## Install

There are no ready-made packages yet. You need Rust 1.92 or newer, a C++ compiler and the
development files of Qt 6.

```sh
git clone https://github.com/harinathmamidala/permitux
cd permitux
```

**Arch, CachyOS, Manjaro, EndeavourOS**

```sh
cd packaging/arch && makepkg -si
```

**Debian 12+, Ubuntu 22.04+, Mint, Pop!_OS**

```sh
sudo apt install g++ pkg-config qt6-base-dev dpkg-dev
packaging/build-packages.sh
sudo apt install ./dist/permitux_*_amd64.deb
```

**Any other, for your user only**

```sh
cargo build --release
target/release/permitux-launch install
```

This needs `bubblewrap`, `xdg-dbus-proxy` and Qt's SVG module at run time. On Ubuntu 24.04
and its relatives use the .deb: it brings the AppArmor profile without which that system
does not allow sandboxes.

### Remove

Run `permitux-launch uninstall` **first**, as your normal user. It deletes the launchers
PermiTux made in your home folder and keeps your settings. Then remove the package as usual.
In the other order, launchers are left that point to a missing program.

## Use

Open **PermiTux**, pick an app, set its permissions, press **Save**. From then on the app
menu, the dock and "Open with" start it with those settings, also while PermiTux is closed.

There is a command line as well:

```sh
permitux-launch doctor                                  # what this computer supports
permitux-launch list
permitux-launch run --app org.kde.kate --network off    # one time
permitux-launch run --app blender --dry-run             # show the exact command
```

## How it works

PermiTux puts a launcher of its own in front of the app, in your home folder. When you open
the app, that launcher reads your settings, builds a sandbox from what Linux offers already
(namespaces through [bubblewrap](https://github.com/containers/bubblewrap), Landlock,
seccomp, systemd limits) and then turns into the app. Nothing stays running.

## Please know

* An app started from a terminal or by another program is **not** restricted.
* Linux cannot block the microphone and leave the speakers on, so they share one switch.
* For Snap apps only the graphics card can be chosen.
* The graphics card is a preference that apps normally follow, not a barrier.
* Under X11 apps can watch each other. Wayland does not have this problem.
* Without systemd (Devuan, Void, Artix) there are no resource limits.

It was tested on CachyOS, Debian, Ubuntu, Fedora, Mint, Devuan, openSUSE Tumbleweed and
AlmaLinux. [What was tested where](docs/FEASIBILITY.md#distributions-and-desktops), and
what was not, such as AMD cards and Snap.

More: [design and known limits](docs/ARCHITECTURE.md) ·
[what Linux can and cannot enforce](docs/FEASIBILITY.md) · [roadmap](docs/ROADMAP.md)

## License

[GPL-3.0-or-later](LICENSE). Run the tests with `cargo test`.

The pictures show the real program with sample apps.
