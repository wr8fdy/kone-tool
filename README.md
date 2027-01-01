# kone-tool

Sets up the ROCCAT Kone XP Air and Kone Pure Ultra mice on Linux: buttons,
macros, sensor, lights, profiles and backups. There is a settings window and a
panel applet for the COSMIC desktop, a command-line tool, and a library for other
interfaces. Not affiliated with ROCCAT or Turtle Beach. No warranty; use at your
own risk.

![The buttons page, with the list of mice in the title bar](docs/images/buttons.png)

With several mice connected, a list in the title bar chooses which one to set up:

![The same page for a Kone Pure Ultra](docs/images/buttons-ultra.png)

| Macros | Lights | Sensor | Dock |
| --- | --- | --- | --- |
| ![Macros page](docs/images/macros.png) | ![Lights page](docs/images/lights.png) | ![Sensor page](docs/images/sensor.png) | ![Dock page](docs/images/dock.png) |

## Mice

| | Kone XP Air | Kone Pure Ultra |
| --- | --- | --- |
| Connection | Cable or wireless receiver | Cable |
| Buttons, profiles, copying, backups | Yes | Yes |
| Macros: start and stop, while held, once | Yes | Yes |
| Macros read from the mouse | Only the one started last | All |
| Media keys on buttons | Yes | Volume only |
| DPI, polling rate, lights | Yes | Yes |
| Angle snapping, lift-off distance, idle lights | Yes | No |
| Battery level, charging dock | Yes | Has none |
| Command line | Everything | `find`, `backup` and `show` |

The Turtle Beach branded Kone XP Air should work too, but hasn't been tried.

## Safety

Nothing is written to a mouse unless you ask for it. Before each change, the old
settings or buttons are saved to a file. The new ones are read back, and the old
ones restored if they differ.

On the command line, only `profile`, `auto`, `write-macro`, `bind`,
`restore-buttons` and `restore-settings` change anything saved in the mouse, and
`restore-dock` in the dock. `write-macro` replaces the macro in its slot, which
the Kone XP Air can't show first, so rescue it with `watch` before. To verify it,
start the macro and run `write-macro` again with `--check`.

The tool stops if the mouse doesn't answer plain reads as expected. Writing to the
Kone XP Air sets a temporary "software is running" flag, cleared on exit. If you
interrupt a write, replug the mouse and run `restore-buttons` or
`restore-settings`.

## Setup

Connect the mouse. If a Kone XP Air has both its cable and its receiver plugged
in, the cable is used. The receiver must already be paired with the mouse. If the
mouse is asleep, move it first.

    sudo cp udev/70-kone-tool.rules /etc/udev/rules.d/
    sudo udevadm control --reload

Then replug the mouse, the receiver and the dock. If you installed an older copy
of the rules, install them again: they didn't include the dock or the Kone Pure
Ultra.

## Use

    cargo run -- find              # doesn't send anything
    cargo run -- info              # plain reads
    cargo run -- backup mine.json  # never overwrites a file; any mouse
    cargo run -- backup --mouse ultra  # if several are connected
    cargo run -- show mine.json --events
    cargo run -- watch             # save macros as buttons are pressed

Apart from `find`, `backup` and `show`, these commands are for the Kone XP Air.

## Macro files

`write-macro` takes one of three kinds, see `examples/`:

- `timers`: keys that repeat, each at its own pace
- `events`: an exact sequence, with an optional pause at the end (`end_ms`)
- `random`: keys pressed in turn with uneven pauses. The mouse can't pick random
  numbers, so the pauses are picked in advance and the pattern repeats once the
  macro's memory is used up. Change `seed` to get other pauses.

`"play"` says how the button runs it: `"toggle"` (the default) loops from one
press to the next, `"hold"` loops while the button is held, and `"once"` runs one
round. The settings window sets the button to match. After `write-macro`, do that
with `bind` and `macro`, `macro-hold` or `macro-once`.

## Profiles by app

Copy `examples/apps.toml` to `~/.config/kone-tool/apps.toml`, edit it, and run
`kone-tool auto`. It needs the COSMIC desktop. `kone-tool apps` lists the names
of the open apps. Unlisted apps get the default profile or, without a default,
the profile that was active before the listed app. The profile is set when the
active window changes, so the mouse's profile button works until then.

To run it at login:

    cargo install --locked --path cli
    cp systemd/kone-tool.service ~/.config/systemd/user/
    systemctl --user enable --now kone-tool

Backups contain your macros, which are keystrokes. Don't publish them.

## Panel applet and settings window

<img src="docs/images/panel.png" alt="The menu of the panel applet" width="300" align="right">

`cosmic/applet/` is a COSMIC panel applet. It shows the active profile in the
colour of its lights, and the battery level. Its menu switches profiles.
With several mice connected, the menu also chooses which one it shows. The applet
and the window remember that choice.

`cosmic/settings/` is a window that shows what every button does and changes it,
builds and writes macros, sets the sensor and the lights, copies profiles, and
backs up the whole mouse. It also sets the lights of the charging dock.

Building them needs `libxkbcommon-devel` (Fedora's name) and downloads several
hundred packages:

    cargo install --locked --path cosmic/applet
    cargo install --locked --path cosmic/settings
    cp cosmic/*/data/*.desktop ~/.local/share/applications/

Then add "Mouse Profile" in Settings > Desktop > Panel > Configure panel applets.

The mouse announces its own profile button. A switch made by another program
shows up within a minute, or when the applet is opened.

Profiles can have names, which are kept in
`~/.local/share/kone-tool/profile-names.json`, and for the Kone Pure Ultra in
`profile-names-ultra.json`. A profile can be copied to another one: its buttons
with their macros, sensor and lights. Macros of a Kone XP Air that aren't saved on
this PC can't be copied, so their buttons stay as they were.

The backup page saves everything the mouse holds to
`~/.local/share/kone-tool/mouse-backups/` and puts it back: all profiles with
their buttons, sensor and lights, the lift-off distance, the names, and the
macros. It writes only what differs, and backs up the current state first. A Kone
XP Air returns only the macro that was started last, so its macros come from this
PC. Buttons whose macro isn't known here are listed, and it isn't saved. These
backups also work with `show`, and those of a Kone XP Air with `restore-buttons`
and `restore-settings`.

The button, sensor and lights pages change nothing until you press "Apply to
mouse". The window first saves the old values to
`~/.local/share/kone-tool/backups/`, reads the new ones back, and restores the
old ones if they differ. The lift-off distance is only read back. It won't save a
profile without a left click.

The dock page works without the mouse. The dock has four lights, the same for all
profiles, and they are saved with the same care. They aren't part of a
whole-mouse backup. `kone-tool dock` shows them, and `kone-tool restore-dock`
writes a `dock-lights-*.bin` file saved before a change.

The macros page keeps three places apart:

- **On the mouse**: the buttons that run a macro. A Kone Pure Ultra tells which
  ones it holds. A Kone XP Air can't, so the window remembers what it has written
  or saved, and shows "Name unknown" for others. To save one, start it with its
  button and press "Save from mouse". If another program replaces a macro, do that
  again.
- **On this PC**: macros in `~/.local/share/kone-tool/macros/`, which can be
  edited and written to any button, on either mouse. "Runs" chooses whether a
  press starts and stops the macro, whether it loops while the button is held, or
  runs once. The files are the same as for `write-macro`.
  Records read from a mouse (`.bin`) become such files when they are edited.
- **Backups**: a copy in `~/.local/share/kone-tool/macro-backups/`, made before
  a macro is changed, deleted, or replaced on the mouse. A macro on the mouse that
  the window doesn't know can't be backed up; it warns before replacing one.

A macro can be recorded, edited step by step, or written as text:

    press LShift
    tap Q 50
    release LShift
    wait 1.5 s

`tap Q 50` presses Q for 50 ms. Other forms are `1 every 100 ms`, one line per
key, and `random 100 to 150 ms: 1 2`.

Later ideas are in [docs/IDEAS.md](docs/IDEAS.md).

## Building another interface

| Folder | What it is |
| --- | --- |
| `protocol/` | `kone-protocol`: finds the mice and the dock, and speaks their protocols |
| `lib/` | `kone`, a library without any GUI toolkit: all a window or a panel icon does except drawing |
| `cli/` | `kone-tool` |
| `cosmic/` | The applet and the settings window for COSMIC: layout and input only |

A GTK or Qt version needs only `lib/`:

- `kone::app::Session` is the settings window without its looks. Pass it a
  `Message` for each click and for each update from the mouse, then draw what it
  holds. It does undo, unsaved changes, backups, the macro editors, progress and
  the questions to ask first.
- `kone::app::panel::Panel` is the same for a panel icon.
- `kone::link::start` talks to the mouse on its own threads and calls you back.
- `kone::app::drawing` and `kone::app::chart` make the mouse and the macro
  timeline as SVG.

`lib/examples/window.rs` does it in the terminal and only reads from the mouse:

    cargo run -p kone --example window

The interface can still change; there are no releases yet. The library is
GPL-3.0, so programs that use it and are distributed must be too.

## Adding another mouse

Write a module like `protocol/src/air.rs` or `ultra.rs` with a `SPEC`, which says
what the mouse can do, and a `Mouse`, which reads and writes it. Add it to `Model`
in `protocol/src/model.rs`, its picture to `lib/src/app/drawing.rs`, and its USB
number to the udev rule. The programs ask the `SPEC` what to offer.

## Protocol

- https://github.com/Keksuccino/Kone-XP-Air-Manager-MacOS (public domain; macro
  format; tested on the Turtle Beach IDs)
- https://github.com/cakebomb999/konexp/pull/2 (tested on `1e7d:2cb2`)

Over the cable the target byte is 0. With 1, meant for the receiver, the mouse
refuses everything with status `0x0c`.

The receiver (`1e7d:2cb6` or `10f5:5017`) is first asked whether it has a mouse,
with operations 4 and 5 and target 0; byte 13 of the second answer is 1 if so.
Then everything works as over the cable, but with target 1. This comes from the
two projects above, and works on a real `1e7d:2cb6`, USB release 0107. That one
didn't need the "software is running" flag for reading.

The charging dock (`1e7d:2cb8` or `10f5:5019`) is a USB device of its own. Its
lights are the 39-byte feature report 2, described by the first project above:
see `protocol/src/dock.rs`. Other reports, such as the factory reset, are never sent.

The Kone Pure Ultra (`1e7d:2dd2`) speaks the protocol of the Kain 120, described in
https://github.com/crt0512/rockcat-swarm. Seen on a real one with firmware 1.06:
settings have 63 bytes, and the button table has 77, for nine inputs on two layers.
It tells which macros it holds. Their format is the same as on the Kone XP Air,
but not how they loop:

- The button's mode `0x0701` starts and stops a macro, and `0x0702` runs it
  while the button is held: the other way round than on the Air. Both loop any
  macro.
- `0x0700` runs a macro as often as its loop bytes `00 00 n 00` say. With
  `01 00 00 00` or `02 00 00 00` it loops until the next press.
- This tool writes `02 00 00 00` into macros to start and stop, and
  `01 00 00 00` into those to hold, to tell them apart.

Seen on a real `1e7d:2cb2`, USB release 0051, over the cable:

- Reading a macro ignores the requested slot and returns the last macro that
  was started. Pressing a macro button loads that button's record, with a valid
  checksum, so `watch` can collect them one by one.
- Bytes 3 and 4 of a loaded record are its real profile and slot.
- All captured looping macros have loop bytes `01 00 00 00`, and their buttons
  use mode `0x0702` (start and stop). `0x0701` (while held) and `0x0700` (once,
  with loop bytes `00 00 01 00`) work too.
- Pauses run in ticks of 1/512 s, not in the milliseconds Swarm assumes. See
  `Pause` in `protocol/src/decode.rs`. Swarm's 150 ms pauses really last 119 ms.
- The settings record (`0x46`) ends with one more colour, at bytes 73 to 75. The
  mouse shows it for a moment when it switches to the profile.
- The settings record (`0x46`) holds the five DPI values twice, at bytes 7 and
  17, probably one set for each direction. The first project above describes the
  second set as unused. The window always writes both.
- The record has seven lights. The first and the last don't light up anything;
  `SPEC` in `protocol/src/air.rs` says where the others are.
- The DPI buttons change the stage in use, which the mouse announces, but
  apparently not the stage in the settings record.
- After a write the new macro can be read back only once it has been started.
