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

Download the file for your system from the **[latest release](https://github.com/harinathmamidala/permitux/releases/latest)**, open a
terminal in the folder it is in, and run the command.

| System | File | Command |
|---|---|---|
| Arch, CachyOS, Manjaro, EndeavourOS | `.pkg.tar.zst` | `sudo pacman -U ./permitux-*.pkg.tar.zst` |
| Debian 12+, Ubuntu 22.04+, Mint 21+, Pop!_OS, Zorin | `.deb` | `sudo apt install ./permitux_*_amd64.deb` |
| Fedora | `.rpm` | `sudo dnf install ./permitux-*.x86_64.rpm` |
| AlmaLinux, Rocky Linux, RHEL 9 | `.rpm` | `sudo dnf install epel-release`, then as for Fedora |
| openSUSE Tumbleweed | `.rpm` | `sudo zypper install --allow-unsigned-rpm ./permitux-*.x86_64.rpm` |
| Any other, or without root | `.tar.gz` | see below |

The packages are for 64-bit Intel and AMD processors. To check a download, put `SHA256SUMS`
beside it and run `sha256sum -c --ignore-missing SHA256SUMS`.

**Any other system, for your user only.** Install `bubblewrap`, `xdg-dbus-proxy`, Qt 6 and its
SVG module from your distribution, then:

```sh
tar -xf permitux-*-x86_64.tar.gz
cd permitux-*/
./permitux-launch install
```

It needs glibc 2.34 or newer. On Ubuntu 24.04 and its relatives use the .deb: it brings the
AppArmor profile without which that system does not allow sandboxes.

## Compile it yourself

Three steps: install the tools, compile, install the package that comes out. Compiling needs
Rust 1.93 or newer.

<details>
<summary><b>Arch, CachyOS, Manjaro, EndeavourOS</b></summary>

```sh
sudo pacman -S --needed base-devel git rust
git clone https://github.com/harinathmamidala/permitux
cd permitux/packaging/arch
makepkg -si
```

`makepkg -si` also installs what PermiTux needs, runs the tests and installs the package.
</details>

<details>
<summary><b>Debian 12 and 13, Ubuntu 22.04 and 24.04, Mint, Pop!_OS, Zorin</b></summary>

Their own Rust is too old, so it comes from [rustup.rs](https://rustup.rs), the official
installer. It puts Rust into your home folder.

```sh
sudo apt install git curl g++ pkg-config qt6-base-dev libgl-dev
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh
. "$HOME/.cargo/env"
git clone https://github.com/harinathmamidala/permitux
cd permitux
packaging/build-packages.sh
sudo apt install ./dist/permitux_*_amd64.deb
```
</details>

<details>
<summary><b>Ubuntu 26.04</b></summary>

```sh
sudo apt install git cargo g++ pkg-config qt6-base-dev libgl-dev
git clone https://github.com/harinathmamidala/permitux
cd permitux
packaging/build-packages.sh
sudo apt install ./dist/permitux_*_amd64.deb
```
</details>

<details>
<summary><b>Fedora</b></summary>

```sh
sudo dnf install git cargo gcc-c++ qt6-qtbase-devel rpm-build
git clone https://github.com/harinathmamidala/permitux
cd permitux
packaging/build-packages.sh
sudo dnf install ./dist/permitux-*.x86_64.rpm
```
</details>

<details>
<summary><b>AlmaLinux, Rocky Linux, RHEL 9</b></summary>

```sh
sudo dnf install epel-release
sudo dnf install --enablerepo=crb git cargo gcc-c++ qt6-qtbase-devel rpm-build
git clone https://github.com/harinathmamidala/permitux
cd permitux
packaging/build-packages.sh
sudo dnf install ./dist/permitux-*.x86_64.rpm
```
</details>

<details>
<summary><b>openSUSE Tumbleweed</b></summary>

```sh
sudo zypper install git cargo gcc-c++ qt6-base-devel rpm-build
git clone https://github.com/harinathmamidala/permitux
cd permitux
packaging/build-packages.sh
sudo zypper install --allow-unsigned-rpm ./dist/permitux-*.x86_64.rpm
```
</details>

<details>
<summary><b>Any other system</b></summary>

Install Rust, a C++ compiler, `pkg-config` and the development files of Qt 6, and for running
it `bubblewrap`, `xdg-dbus-proxy` and Qt's SVG module. Then, for your user only:

```sh
git clone https://github.com/harinathmamidala/permitux
cd permitux
cargo build --release
target/release/permitux-launch install
```
</details>

`cargo test` runs the tests. They check from inside a restricted app what it can still reach.

## Remove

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

[GPL-3.0-or-later](LICENSE).

The pictures show the real program with sample apps.
