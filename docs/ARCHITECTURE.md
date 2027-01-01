# Architecture

```
crates/permitux-core     the engine; no windows, no exec
crates/permitux-launch   starts one app with its settings, then becomes that app
crates/permitux          the window: logic in Rust (src/ui), drawing in C++ (src/window.cpp)
```

The window only edits files. The launcher only reads them. Neither needs the
other to be running.

## What happens when an app starts

1. The desktop runs the launcher PermiTux generated:
   `permitux-launch run --app ID -- FILES`.
2. `discovery` finds the *original* desktop entry again, so application updates
   are picked up. `store` loads the policy. A damaged file stops the launch.
3. `overrides` applies one-time changes and lists every protection they give up.
   If there are any, the user must agree first.
4. `plan` turns the policy into an exact command. If a protection cannot be
   delivered on this computer, planning fails and nothing starts.
5. `exec` starts the D-Bus filter, applies Landlock and seccomp to itself, and
   calls `exec`. The PermiTux process no longer exists; it is now the app.

```
systemd-run --scope     limits (CPU, memory, processes)
  bwrap                 files, devices, network, process list
    the application     with Landlock and seccomp inherited from the launcher
```

### Processes that exist while an app runs

* `xdg-dbus-proxy`, one per sandboxed app. It ends with the app. Flatpak does the same.
* For Flatpaks with limits, a helper that sets the limits, checks them, and exits.

There is no PermiTux daemon.

## Decisions and their cost

**bubblewrap instead of our own sandbox code.** It is small, audited and already
on most desktops because Flatpak uses it. Cost: a run-time dependency.

**Any restriction means the full sandbox.** Blocking only the network would be
pointless if the app could ask systemd to start `curl`. So every sandbox filters
D-Bus and replaces `/run` and `/tmp`. CPU, memory and process limits use the
sandbox too: Chrome moves itself to a new unit at start, and a test showed any
app could raise its own limit. Cost: even lightly restricted apps lose some
desktop integration and share no temporary files with others.

**`support.rs` decides what is offered.** The window and the planner ask the same
function, so a control cannot be shown and then ignored.

**GPU choice and processor priority are preferences.** When they cannot be honoured the app
starts anyway with a note. Everything else refuses. With the integrated card
selected *and* a sandbox active, other cards' devices are hidden, which makes it
binding. The reverse is not possible, because the integrated card usually drives
the screen.

**One card or both, nothing in between.** With a single card the graphics libraries offer
only that one. With both, PermiTux removes any earlier choice and leaves the decision to
the app. Version 0.3.0 had an order of priority; apps are free to ignore one, so it was
removed, and a saved order now means both. The choice for all apps is stored in
PermiTux's settings and applied by the launcher to apps without one of their own. One
card for all apps therefore needs a generated launcher for every app; no variables are
set for the session. None of this is shown with a single card.

**Cards are chosen by name, for OpenGL and Vulkan together.** NVIDIA's own driver
and Mesa use different variables, and PermiTux sets those of the chosen card's
driver. Between Mesa cards (AMD, Intel, nouveau) it uses `DRI_PRIME` with the slot,
which both APIs read, and hides the other cards from Vulkan's list. AMD cards are
named from libdrm's table. Without the NVIDIA card an app gets no CUDA either. Programs
that look for a card on their own, video decoding and ROCm/OpenCL are not affected. Saved profiles may say "the faster card", so
that they work on other computers.

**The window uses Qt Widgets.** Version 0.1 used GTK 4 and libadwaita (259 MB, mostly
graphics drivers), version 0.2 Kirigami drawn by the processor (55 to 70 MB). That way of
drawing left remains of hovered parts behind the page title, which looked like flicker,
and with graphics drivers Kirigami takes far more memory. Widgets repaint
cleanly and take about 30 MB. Where the desktop leaves window frames to the app (GNOME on
Wayland), older Qt versions load a graphics driver for them, and it is about 65 MB. Cost: one hand-written C++ file, which only
draws. Every page is plain data made in Rust, so the window's behaviour is tested without
a display.

**Simple instead of complete.** The network is on or off; rules for ports are a firewall's
job. Launches are not recorded. Where version 0.2 had limited an app's network in part,
the network is now blocked for it, because an update must never open something up.

**The AppArmor profile is for bubblewrap alone.** Ubuntu and relatives let only programs
with a profile create sandboxes. The .deb brings one that no program gets by itself. The
launcher asks for it when it starts bubblewrap, and a line of shell inside the sandbox
gives it up again before the app starts. A profile attached to the launcher would be
simpler, but a test showed that every app started through PermiTux then gains a right
Ubuntu withholds from it. Where the system restricts switching profiles (Ubuntu 26.04) it
has a profile for bubblewrap of its own, and the launcher leaves that in place.

**One build for all distributions.** The .deb, .rpm and .tar.gz hold the same programs,
built on Ubuntu 22.04. Qt 6 and glibc keep working with programs built for older versions.
Icons are looked up under the names KDE, GNOME and others use, and one-colour icons are
drawn in the colour of the text, because only KDE's themes do that themselves.

**Generated files carry a digest.** PermiTux replaces or deletes a file only if it
carries the marker and has not been edited since. Anything else is reported and
left alone. The digest detects edits; it is not a signature.

**Helper programs are not looked up in `$PATH`,** which often starts with a folder
any program can write to.

**AppImages are unpacked for restricted launches,** because they normally mount
themselves through a set-user-ID helper. Unpacking runs offline in a sandbox.
Cost: disk space. Copies of older versions are removed.

**Custom folders are stored resolved and checked again at launch,** so that an app
cannot swap a shared folder for a link to something else.

## Known limits

These are properties of the design, not bugs.

* Only launches through the desktop entry are governed. Terminal commands, other
  programs and D-Bus activation start the app unrestricted.
* With **full** access to the home folder, an app can still change files that
  other programs trust. Common start-up files are read-only, but a list cannot be
  complete, and a missing one cannot be protected without creating it. For
  programs you distrust, use private files.
* With X11 allowed, an app can watch other X11 windows and reach abstract sockets.
  X11 libraries fail if those are refused, so both rules cannot be combined.
* With private files, the file dialog shows only what the app may see. Files
  opened from the file manager are shared one by one, read-only.
* "Keep existing app settings" finds folders by name. The window lists them.
  Single-file settings (such as KDE's `katerc`) are not included.
* 32-bit programs can create Bluetooth sockets through an old system call that
  filters cannot inspect, unless the network is blocked as well.
* The accessibility bus is not passed into sandboxes, so screen readers cannot
  read restricted apps yet. This is the most important gap to close.
* Flatpak limits are set a moment after start, on the app's slice. They last until
  the next start through PermiTux or until logout.

## Tests

* Unit tests beside the code: parsing, policy, planning, the seccomp program
  (run through a small simulator), ownership of generated files.
* `crates/permitux-launch/tests/enforcement.rs` runs the real launcher in a
  temporary home and attacks the sandbox from inside.
* `crates/permitux/src/ui/tests.rs` operates the window's logic; `tests/window.rs`
  checks that the real window loads every page without errors.
