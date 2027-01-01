# PermiTux technical feasibility

What Linux lets an unprivileged program control per application, without a
daemon and without touching system files. Findings marked **[tested]** were
checked by experiment on the development machine (CachyOS, kernel 7.4, KDE
Plasma on Wayland, Intel + NVIDIA, bubblewrap 0.13, systemd 263, Flatpak 1.18).
Everything else is from documentation and is labelled as such.

## The central idea

Linux has no per-application permission store that the system consults on its
own. Without a daemon or root, the only moment PermiTux can act is **when the
application starts**. So PermiTux is two programs:

* a GUI that only edits PermiTux's own configuration files, and
* a launcher that reads that configuration, builds a sandbox from existing
  kernel features, and then *replaces itself* with the application.

Everything after that is enforced by the kernel, not by PermiTux.

**Unavoidable consequence:** an application started some other way (typed in a
terminal, started by another program, D-Bus activated) is not restricted.

## Findings by feature

| Feature | Native apps and AppImages | Flatpak | Snap (untested) |
|---|---|---|---|
| Block all network | Yes: network namespace **[tested]** | Yes: `--unshare=network` **[tested]** | No |
| Local network only / no LAN | No | No | No |
| Domain rules | No | No | No |
| One graphics card, or all of them | Preference, by environment variables **[tested]** | Same **[tested]** | Same (untested) |
| Folder access | Yes: mount namespace **[tested]** | Yes: run-time flags **[tested]** | No |
| Camera | Yes: device nodes and PipeWire withheld | Yes | No |
| Audio (speakers **and** microphone together) | Yes | Yes | No |
| Microphone separately | No | No | No |
| Bluetooth, USB, printers, screen capture | Yes or partly, per case | Partly | No |
| CPU, memory, process count | Yes: transient systemd scope **[tested]** | Yes, applied just after start **[tested]** | No |

### Things that look possible but are not

* **systemd `IPAddressDeny=` for a user's own apps.** Accepted, then ignored: in
  our test the connection succeeded and the journal said "unit configures an IP
  firewall, but not running as root". **[tested]** PermiTux does not use it.
* **Hiding files while leaving the session D-Bus open.** A process with a hidden
  home directory asked systemd over D-Bus to run a command, and that command saw
  all 64 entries of the real home. **[tested]** Every PermiTux sandbox therefore
  sits behind `xdg-dbus-proxy`, or gets no session bus at all.
* **Limiting a Flatpak by wrapping it in a scope.** Flatpak moves itself into its
  own scope and leaves the wrapper. **[tested]** Limits are set on Flatpak's own
  unit instead, and then read back.
* **Snap permissions.** `snap connect/disconnect` changes system state and needs
  administrator rights, and snaps cannot be nested in an unprivileged sandbox.
* **Microphone without speakers.** PulseAudio's socket grants both.
* **Domain rules.** Nothing below the application sees domain names reliably.
  A proxy can be bypassed by an app that ignores it.

Rules for single ports are possible with Landlock and were part of version 0.2. They were
removed on purpose: firewalls do that job already.

## Desktop integration

| Mechanism | Where it works | Used |
|---|---|---|
| Desktop-entry *Actions* | The freedesktop standard. Plasma, GNOME Shell, Cinnamon; XFCE through garcon | Yes |
| KDE service menus (`X-KDE-Submenu`) | Dolphin and the Plasma desktop | Yes |
| Nemo actions, Nautilus/Caja scripts | Those file managers | Roadmap |

* The freedesktop standard has **no submenus**. In application launchers, PermiTux
  entries are a flat list with an "PermiTux:" prefix. A true submenu is possible
  only in KDE's file manager and desktop.
* To govern normal launches, PermiTux writes a launcher with the same ID to
  `~/.local/share/applications`. That is the standard per-user override: the
  system file stays untouched. Deleting PermiTux's file restores the original.
* If a launcher **already exists** in that user directory, PermiTux will not touch
  it. It creates a separate "Name (PermiTux)" launcher and says so.

## Distributions and desktops

"All tests" are the 96 tests of this project, including those that check from inside a
restricted app what it can still reach.

| System | How it was tried | Result |
|---|---|---|
| CachyOS, KDE Plasma (Wayland) | the development machine | all tests; right-click menu |
| Ubuntu 24.04, GNOME (Wayland) | virtual machine, .deb | enforcement and engine tests; window, right-click menu |
| Ubuntu 26.04 | virtual machine without a desktop, .deb | enforcement and engine tests |
| Fedora 45, SELinux enforcing | virtual machine without a desktop, .rpm | enforcement and engine tests |
| Debian 13 with XFCE, Cinnamon, MATE, LXQt, Budgie (X11) | virtual machine, .deb | enforcement and engine tests; on each desktop the window, and a normal click in the menu starts the app with its saved restriction |
| Ubuntu 22.04, Debian 12, Devuan 6, Fedora 45, openSUSE Tumbleweed, AlmaLinux 9 | their programs and libraries on the development machine's kernel | all tests |
| Arch, Ubuntu 22.04, 24.04 and 26.04, Debian 12 and 13, Fedora 45, openSUSE Tumbleweed, AlmaLinux 9 | the same way | compiled as the README says; release files installed, started and removed; a restricted app is offline |
| Linux Mint | the same way, on a system with the base of Mint 21 | all tests; compiled; .deb installed, started and removed. Mint 22 has the base of Ubuntu 24.04 |

The release files also run on processors without AVX (tried with an emulated model from 2008).

Not tried: AMD graphics, Snap, openSUSE Leap (its repository was damaged that day), COSMIC,
Hyprland and Sway, NixOS, and systems without glibc such as Alpine.

What differs between them:

* **Ubuntu and relatives** let only programs with an AppArmor profile create sandboxes.
  Version 24.04 has none for bubblewrap, so the .deb brings one. Version 26.04 has its own
  and does not let ordinary programs switch to another; there the system's is used.
  PermiTux *runs* a trivial sandbox to find out instead of checking the distribution's
  name, and reports the reason when it fails.
* **Right-click entries** appear in the menus of Plasma, GNOME, Cinnamon, LXQt and XFCE's
  Whisker menu. The menus of MATE and Budgie have no place for entries of apps, so there
  settings are changed in PermiTux's window; saved ones apply as everywhere.
* **Terminal programs** open in the desktop's own terminal. `xdg-terminal-exec` starts
  terminals through their menu entry and adds arguments, which PermiTux passes on.
* **Without systemd** (Devuan, Void, Artix) there are no resource limits.
* **Kernels older than 6.12** cannot fully separate a sandboxed app from other programs.

## GUI toolkit

| Option | Verdict |
|---|---|
| **Qt Widgets** (cxx) | Chosen. Native on Plasma, about 30 MB, AT-SPI accessibility. Needs a C++ file for drawing; all logic is Rust |
| Qt / Kirigami (cxx-qt) | Used in version 0.2. 55 to 70 MB without graphics drivers, and drawing without them leaves remains behind |
| GTK 4 + libadwaita (gtk4-rs) | Used in version 0.1. Looks like GNOME on Plasma and used 259 MB in practice |
| Slint, iced, egui | Pure Rust, but weaker accessibility and desktop integration |
| libcosmic | Promising, tied to COSMIC |

On GTK desktops the window looks like a plain Qt application with the icons of that desktop.

## Main risks

1. **X11.** Any program with X11 access can watch and control other X11 windows.
   On an X11 session no sandbox fixes that unless X11 is withheld.
2. **Applications with full home access** can edit shell start-up files and act
   later without restrictions. A network block alone is a control on that
   process, not containment of a hostile program.
3. **Already running apps.** Many apps hand a second launch to the running copy,
   so a one-time override would do nothing. PermiTux checks and warns.
4. **Sandboxed browsers and Electron apps** need nested user namespaces.
5. **Moved or removed PermiTux binary** would break generated launchers, so an
   uninstall command removes them all.

## Findings from building it

These came up while testing the working program and changed the design.

* **Resource limits need the sandbox.** Without it, a test program could raise its
  own limit or move to another systemd unit. Hard limits therefore turn the sandbox on.
* **X11 and abstract-socket blocking exclude each other.** libxcb does not fall back
  when Landlock refuses the abstract socket, so that rule applies only when X11 is off.
* **Withholding X11 can stop an app from opening.** VLC 3.0.24 did not open a window
  under Strict Privacy. Its interface uses X11, which is the likely cause; this was
  not confirmed by a run with X11 allowed.
* **Common start-up files are read-only** in a sandbox with full home access, because
  an app could otherwise use them to run code outside the sandbox.

### Tried with real programs (CachyOS, KDE Plasma on Wayland, Intel + NVIDIA)

| Program | Settings | Result |
|---|---|---|
| Kate | private files, opened from its generated launcher | window seen, file shown |
| VS Code | sandboxed | window seen |
| Chrome | Strict Privacy | first-run window seen |
| Blender | dedicated GPU | window seen |
| glxinfo, eglinfo, vulkaninfo | each card by name, with and without sandbox | the chosen card was used every time |
| Firefox (Flatpak) | network blocked | window seen, page failed to load as intended |
| Bruno (AppImage) | Strict Privacy | processes ran, but no window was seen; the same without a sandbox on the test display |
| VLC | Strict Privacy | did not open |
