# phonecam — Linux bar indicator and settings menu

Status: draft for approval · 2026-11-29

## Intent

On Linux the only way to see what phonecam is doing is `phonecam status`, and the
only way to change a setting is editing `~/.config/phonecam/config.toml` and
restarting the service. The user wants two things, in their words:

1. **See at a glance if the camera is live.**
2. **Change settings through a context menu** — one that looks like the menus
   Omarchy uses, and, for compatibility, one that works on other distros and
   window managers.

The original design parked a "Waybar status indicator" as a later phase. The
user's desktop no longer runs Waybar: Omarchy's bar is now its own Quickshell
shell (`omarchy-shell`), with user plugins in `~/.config/omarchy/plugins/`
(the user already has two: `guilhermearsenio.vpn`, `guilherme.sysmon`).

## Goals

- An always-visible camera icon on the Omarchy bar that shows the state
  (live / starting / idle / problem); click opens an Omarchy-style panel with
  the settings and a short live status.
- A standard tray icon (StatusNotifierItem) with the same state and a menu with
  the same settings, for KDE, GNOME (AppIndicator extension), XFCE, Waybar,
  sway/Hyprland with a tray, etc.
- The same settings and apply rules as the Windows tray app:
  picture size (1280×720 / 1920×1080), horizon lock on/off, smoothing,
  quality (Lower 2 / Normal 4 / High 8 Mbps). Smoothing applies live; the
  rest applies now if the camera is idle, else "at the next call".
- Pairing from both menus.

## Non-goals

- Phone address (advanced) in the menus — Linux finds the phone via mDNS; the
  rare manual address stays in the config file.
- Forget phone, camera tuning (edge/noise/sharpness), grace time, ports — config
  file only.
- Translations beyond English (Omarchy falls back to `en.json`; more can be
  added later as single files).
- Packaging for distros (PKGBUILD etc.); install stays `cargo install` plus
  documented copy steps.
- Running both UIs on Omarchy: Omarchy users use the plugin, not the tray.

## Anti-goals

- An indicator that says "idle" while an app is using the camera, or "live"
  when nothing is — the one thing it must get right.
- Changing a setting mid-call that cuts the call (size/quality/level must wait
  until the camera is free, exactly like Windows).
- The bar plugin slowing or freezing the shell (it runs inside the user's
  long-lived, unsandboxed shell).
- Settings that silently don't stick (a change the daemon ignores must say why).

## Constraints

- Linux daemon runs as the `phonecam.service` systemd user unit
  (`Restart=on-failure`), talking to clients over the 0600 Unix status socket
  (`StatusRequest`: `status`, `pair`, `forget`, `start`). `phonecam status --json`
  already prints the raw `StatusSnapshot`.
- The loopback device's format is set when the daemon starts; a size change
  needs a daemon restart while no app holds the device.
- `desktop.rs` already has the portable pieces: `Settings::{from_config,
  apply_to}`, `Quality`, `SIZES`, `MAX_SMOOTH_S`, `apply_plan`, `tray_line`,
  `camera_maybe_in_use`. Reuse them; don't fork the rules.
- Daemon CLI flags (`--width`, `--height`, `--port`) override the config; a
  menu change to something a flag pins must say it is overridden.
- Omarchy plugin rules (from Omarchy's plugin guide): never edit
  `/usr/share/omarchy/`; plugin text bound with `Text.PlainText`; animation
  via `Style.duration`; strings in `i18n/en.json`; build on `qs.Ui`
  (`KeyboardPanel`/`PopupCard`, `Toggle`, `PanelSlider`, `ButtonGroup`, …);
  validate with `omarchy plugin validate`.
- phonecam is not installed on the user's laptop right now (no binary, no
  unit); the work ends with it installed and running again.

## Approaches considered

- **A. One standard tray icon everywhere.** One `phonecam tray` program; Omarchy's
  tray even renders SNI menus in Omarchy's style. Rejected: Omarchy hides tray
  icons in a drawer revealed on hover, so "see at a glance if live" fails on the
  user's own desktop; menus also allow no sliders.
- **B. Native Omarchy bar plugin + the standard tray icon for other desktops.**
  **Picked by the user.** Always-visible state on Omarchy with a native panel;
  everyone else gets the tray. Cost: two front-ends to keep in step.
- C. Waybar custom module: works only where Waybar runs; not the user's bar.

## The design

### 1. Daemon: settings over the status socket (shared by both UIs)

New `StatusRequest`s:

- `get_settings` → `StatusReply::Settings { settings, pending, overridden }`
  - `settings`: the saved settings (`desktop::Settings` minus nothing — the
    phone field is carried but not shown).
  - `pending`: true when saved changes are waiting for the camera to be free.
  - `overridden`: names of settings a daemon CLI flag pins (e.g. `"size"`).
- `set_settings { settings }` → `StatusReply::Applied { when }` with `when` =
  `"live"` / `"now"` / `"next_call"` / `"none"`, or `Error { msg }`.
  The daemon validates (`apply_to`), saves `config.toml` atomically, applies
  smoothing live (`DaemonInput::SetSmoothing` already exists), and for the rest
  uses `apply_plan` with the daemon's own knowledge of camera use (consumer
  count — more reliable than any client's guess).

Restart: when a restart is due and no consumer holds the device (immediately, or
after the 10 s grace once the last app leaves), the daemon **re-executes itself**
(`exec` of `/proc/self/exe` with its original arguments) after closing the
socket and device. This works with or without systemd and needs no unit change.
`pending` is in-memory: if the daemon is restarted by other means, the new
process reads the config anyway, so nothing is lost.

New CLI subcommands (thin socket clients, used by the Omarchy plugin):

- `phonecam settings --json` — prints the `get_settings` reply.
- `phonecam set <key>=<value>…` — keys `size` (`720p`|`1080p`), `level`
  (`on`|`off`), `smoothing` (seconds, 0–5), `quality` (`lower`|`normal`|`high`);
  prints the outcome as one line ("Applied", "Applies at the next call", or the
  error), exit code non-zero on error.

The menus read settings via `get_settings`. `StatusSnapshot` gains one field,
`indicator` (next section).

### 2. State shown by both UIs

The daemon decides the state, so both UIs agree and neither re-implements the
rules: `StatusSnapshot` gains `indicator: String` (`"live"`, `"starting"`,
`"idle"`, `"problem"`; `#[serde(default)]` so old clients still parse it),
computed by one function in `desktop.rs` (unit tested) from the snapshot plus
how long the connection has been in its current state, which the daemon tracks.
Clients show **Off** when the daemon can't be reached (CLI exits non-zero or bad
JSON). The rows are checked **in this order**, first match wins
(Claude's call, from the builder check):

| # | State | When | Icon |
|---|---|---|---|
| 1 | Problem | `usage_watch_lost` (consumer info can't be trusted), unpaired, rejected, camera blocked, or searching/connecting for more than 5 s while an app wants the camera (with no app a missing phone is Idle; user decision 2026-12-03) | camera with warning mark |
| 2 | Live | `consumer_active && streaming` | camera, accent/red dot |
| 3 | Starting | `consumer_active && !streaming` (connected, phone starting) | camera, amber dot |
| 4 | Idle | anything else, including the 10 s grace after the last app leaves (`streaming && !consumer_active`) | plain camera |
| — | Off | daemon not reachable (client-side) | dimmed camera with slash |

So an app waiting on the camera while the phone can't be reached shows
Problem, not an endless amber. The tooltip / panel header uses the existing
`tray_line` text.

### 3. Omarchy bar plugin

- Folder `packaging/omarchy/phonecam.camera/` in the repo (id `phonecam.camera`),
  `manifest.json` (kind `bar-widget`, default section `right`), `Panel.qml`
  (bar icon + panel), `i18n/en.json`. Modelled on the user's existing VPN plugin.
- Polling: `phonecam status --json` every 2 s while the panel is open,
  every 5 s while closed (manifest settings, like the VPN plugin's), each run with
  a timeout; non-zero exit / bad JSON ⇒ "Off". `phonecam settings --json`
  when the panel opens and after each change.
- Panel (Omarchy kit): header with state + `tray_line`; picture size
  (two-choice button group); horizon lock (toggle); smoothing (slider 0.1–5.0 s,
  sent on release); quality (three-choice button group); a status line for the
  outcome ("Applies at the next call", errors, "set by a command-line flag");
  live details (latency p50/p95, fps, kbps, temperature); **Pair…** button.
- Pair in the panel: runs `phonecam pair`, reads its output, shows the code in
  the panel with the instruction to type it on the phone, then the result.
  Several phones found ⇒ show the list `phonecam pair` prints and re-run with
  `--phone <id>` on click.
- Install: copy (or symlink) the folder to `~/.config/omarchy/plugins/`, then
  `omarchy plugin enable phonecam.camera`. Documented in the README; a
  `packaging/omarchy/install.sh` helper does both.

### 4. Standard tray icon (other desktops)

- New subcommand `phonecam tray` (Linux only), StatusNotifierItem via the
  `ksni` crate (pure Rust, D-Bus; no GTK).
- Icon: drawn in code as ARGB pixmaps per state (no icon-theme dependency);
  tooltip = `tray_line`.
- Menu: state line (disabled item); Picture size ▸ (radio 1280×720 / 1920×1080);
  Keep the picture level (checkbox); Smoothing ▸ (radio presets 0.5 / 1 / 2 /
  3 / 5 s, plus the current value if it is something else); Quality ▸ (radio);
  Pair…; Status (notification with the status text); Quit tray.
- Feedback: outcome and pairing code through desktop notifications
  (`org.freedesktop.Notifications`); the pairing code notification stays until
  pairing finishes.
- Polls the socket every 2 s (same cost as the Windows tray).
- Autostart: a `phonecam-tray.desktop` file for `~/.config/autostart/`,
  documented as "not on Omarchy".
- If no tray host is running, it logs that and keeps retrying (hosts appear
  late at login).

### 5. Install on the laptop again

`cargo install --path receiver`, the systemd unit, then the Omarchy plugin;
verify on the real bar with the phone.

## Testing

- Unit: state derivation (all rows of the table), `set` key parsing,
  get/set settings round-trip through the socket, apply outcomes
  (live / now / next_call / none / error / overridden), restart-when-idle trigger.
- e2e (existing fake phone): change size while a consumer streams ⇒ outcome
  `next_call`, daemon re-execs after the consumer leaves and grace ends, new
  size in effect.
- Manual: Omarchy plugin on the user's bar (states, each setting, pair);
  tray icon checked under a non-Omarchy tray host (e.g. Waybar or KDE in a VM
  or container) — exact host left to the builder.

## Left to the builder

- Icon artwork (simple camera glyph; Omarchy plugin uses the shell's icon font
  if it has a camera glyph).
- Exact poll timeouts, debounce of the smoothing slider.
- How the plugin parses `phonecam pair` output (stable prefix lines are fine;
  a `--json` mode for `pair` is acceptable if simpler).
- Notification crate choice (`notify-rust` or raw D-Bus via `ksni`'s zbus).
