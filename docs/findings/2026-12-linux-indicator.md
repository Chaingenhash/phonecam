# Linux bar widget and tray — findings

## Omarchy shell plugin (2026-12-01)

- User plugins live in `~/.config/omarchy/plugins/<id>/`; the shell only sees a
  new folder after `omarchy-shell shell rescanPlugins`, so
  `omarchy plugin enable` right after copying says "plugin not known".
  `install.sh` rescans first.
- IPC: `omarchy-shell <plugin-id> <method>` (e.g. `omarchy-shell phonecam.camera open`).
- A plugin property named `settings` shadows the shell's own `Panel.settings`
  (the manifest defaults): the controls went blank and the refresh intervals
  were ignored. Renamed `camSettings`; a node test guards it.
- The shell's PATH has no `~/.cargo/bin`; the widget runs
  `sh -c 'PATH="$PATH:$HOME/.cargo/bin" exec "$0" "$@"' phonecam …`.
- Shell log: `/run/user/$UID/quickshell/by-id/<id>/log.log`.
- Glyphs (Nerd Font): webcam U+F05A0, webcam-off U+F1737, alert U+F0026.

## Tray (ksni 0.3)

- `assume_sni_available(true)` and `watcher_offline → true` keep the icon
  waiting for a tray host that starts after it.
- Checked over D-Bus without a tray host: `busctl --user call … GetLayout` for
  the menu and `Event` for a click; the 2.0 s smoothing click applied, Quit
  ended the process.

## Daemon restart on settings change

- `phonecam set size=1080p` while idle: the daemon re-exec'd itself (same pid)
  and came back at 1920x1080. `cargo install` replaces the binary under a
  running daemon, so `/proc/self/exe` reads "… (deleted)": the re-exec strips
  that suffix.
- Validating before saving matters: with the README's 1440x1080 capture,
  1920x1080 output is refused ("not saved: …") instead of writing a config the
  daemon cannot start with.

## Indicator

- A missing phone is Problem only while an app wants the camera (user
  decision 2026-12-03): away from the phone with no app open the icon stays
  plain.
- Searching and connecting count as one "missing" state for the 5 s timer, so
  connect retries do not flip the icon between Starting and Problem.

## Real-desktop check

- Laptop (Omarchy, 2026-12-02): binary, unit and widget installed; the bar
  shows the warning sign because the phone rejects this PC (it is paired with
  the Windows VM) — correct. Panel opens with the four settings.
- Still to do with the phone: pair from the widget, live/starting states in a
  real call, a size change mid-call ("Applies at the next call"), the tray in
  Omarchy's tray drawer.
