# kone-tool

Backs up and inspects the onboard memory of a ROCCAT Kone XP Air on Linux.
Not affiliated with ROCCAT or Turtle Beach. No warranty; use at your own risk.

Only the applet, the settings window and `profile`, `auto`, `write-macro`,
`bind`, `restore-buttons` and `restore-settings` change anything saved in the
mouse. `write-macro` replaces the macro in its slot, which can't be read
first, so rescue it with `watch` before. To verify it, start the macro and run
`write-macro` again with `--check`. The button commands save the old button table to a file first, read the new one back, and restore
the old one if it differs. Everything else only reads.

The tool stops if the mouse doesn't answer plain reads as expected. Writing sets
a temporary "software is running" flag, cleared on exit. If you interrupt a
write, replug the mouse and run `restore-buttons` or `restore-settings`.

## Setup

Connect the mouse with its cable; the wireless receiver isn't supported yet.

    sudo cp udev/70-kone-tool.rules /etc/udev/rules.d/
    sudo udevadm control --reload

Then replug the mouse.

## Use

    cargo run -- find              # doesn't send anything
    cargo run -- info              # plain reads
    cargo run -- backup mine.json  # never overwrites a file
    cargo run -- show mine.json --events
    cargo run -- watch             # save macros as buttons are pressed

## Macro files

`write-macro` takes one of three kinds, see `examples/`:

- `timers`: keys that repeat, each at its own pace
- `events`: an exact sequence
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

    cargo install --locked --path .
    cp systemd/kone-tool.service ~/.config/systemd/user/
    systemctl --user enable --now kone-tool

Backups contain your macros, which are keystrokes. Don't publish them.

## Panel applet and settings window

`applet/` is a COSMIC panel applet. It shows the active profile, and clicking it
switches profiles and shows the battery level. `settings/` is a window that shows
what every button does and changes it, builds and writes macros, and sets the
sensor and the lights. Building them needs `libxkbcommon-devel` (Fedora's name) and downloads several hundred
packages:

    cargo install --locked --path applet
    cargo install --locked --path settings
    cp applet/data/*.desktop settings/data/*.desktop ~/.local/share/applications/

Then add "Mouse Profile" in Settings > Desktop > Panel > Configure panel applets.

The mouse announces its own profile button. A switch made by another program
shows up within a minute, or when the applet is opened.

The window changes nothing until you press "Apply to mouse". It first saves the
old values to `~/.local/share/kone-tool/backups/`, reads the new ones back, and
restores the old ones if they differ. The lift-off distance is only read back. It won't save a profile without a left
click.

Macros are kept in `~/.local/share/kone-tool/macros/`, because the mouse can't
list the ones it holds. The files are the same as for `write-macro`; `.bin`
records read from a mouse work too, but can't be edited. To save one from the
mouse, start it with its button and press "Save from mouse".

The mouse doesn't tell which macro a button holds either. The window remembers
it for macros it has written or saved, and shows "name unknown" for others. If
another program replaces a macro, save it again to correct the name.

Later ideas are in [docs/IDEAS.md](docs/IDEAS.md).

## Protocol

- https://github.com/Keksuccino/Kone-XP-Air-Manager-MacOS (public domain; macro
  format; tested on the Turtle Beach IDs)
- https://github.com/cakebomb999/konexp/pull/2 (tested on `1e7d:2cb2`)

Over the cable the target byte is 0. With 1, meant for the receiver, the mouse
refuses everything with status `0x0c`.

Seen on a real `1e7d:2cb2`, USB release 0051, over the cable:

- Reading a macro ignores the requested slot and returns the last macro that
  was started. Pressing a macro button loads that button's record, with a valid
  checksum, so `watch` can collect them one by one.
- Bytes 3 and 4 of a loaded record are its real profile and slot.
- All captured looping macros have loop bytes `01 00 00 00`, and their buttons
  use mode `0x0702` (start and stop). `0x0701` (while held) and `0x0700` (once,
  with loop bytes `00 00 01 00`) come from the first project above.
- Pauses run in ticks of 1/512 s, not in the milliseconds Swarm assumes. See
  `Pause` in `src/decode.rs`. Swarm's 150 ms pauses really last 119 ms.
- The settings record (`0x46`) holds the five DPI values twice, at bytes 7 and
  17, probably one set for each direction. The first project above describes the
  second set as unused. The window always writes both.
- The record has seven lights. The first and the last don't light up anything;
  `LIGHTS` in `src/settings.rs` says where the others are.
- The DPI buttons change the stage in use, which the mouse announces, but
  apparently not the stage in the settings record.
- After a write the new macro can be read back only once it has been started.
