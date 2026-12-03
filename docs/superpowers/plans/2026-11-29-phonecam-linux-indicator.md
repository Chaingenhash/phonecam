# Linux Indicator and Settings Menu Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development (recommended) or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Show phonecam's state (live / starting / idle / problem / off) on the Linux desktop and change its settings from a menu: a native Omarchy bar widget, plus a standard tray icon for other desktops.

**Architecture:** The daemon gains settings requests on its status socket and decides the indicator state itself; saved changes that need a restart make the daemon re-exec itself once the camera is free. Two thin front-ends read that: an Omarchy Quickshell plugin (QML, polls the `phonecam` CLI) and `phonecam tray` (Rust, StatusNotifierItem via `ksni`, notifications via `notify-rust`).

**Tech Stack:** Rust (receiver crate, serde, clap, ksni 0.3 `blocking`, notify-rust 4), Quickshell/QML + plain JS (Omarchy plugin), node for the plugin's JS tests.

**Spec:** `docs/superpowers/specs/2026-11-29-phonecam-linux-indicator-design.md`

## Global Constraints

- Settings and rules are the Windows ones, reused from `receiver/src/desktop.rs`: sizes `SIZES = [(1280,720),(1920,1080)]`; smoothing 0–`MAX_SMOOTH_S` (5.0) s, live; quality Lower 2 / Normal 4 / High 8 Mbps; size/level/quality apply now when the camera is idle, else at the next call (`apply_plan`).
- Phone address, forget, camera tuning, ports: not in either menu (config file only). Saving must keep every other config key (`Settings::apply_to` already does).
- Indicator rows checked in order, first match wins: 1 Problem (`usage_watch_lost`, unpaired, rejected, camera blocked, or searching/connecting > 5 s); 2 Live (`consumer_active && streaming`); 3 Starting (`consumer_active && !streaming`); 4 Idle (anything else, incl. grace). Off = daemon unreachable (client side).
- The Windows build must keep compiling and behaving: `packaging/windows/build.sh check` passes after every Rust task.
- Omarchy plugin: never edit `/usr/share/omarchy/`; all dynamic text `textFormat: Text.PlainText`; durations via `Style.duration`; strings in `i18n/en.json` (English only); build on `qs.Ui`; must pass `omarchy plugin validate`.
- Tray autostart is documented "not on Omarchy".
- Commit messages: Conventional Commits, as in the repo history.

## Review Focus

1. **Restart during the grace period or a live call** — a size change saved mid-call must not restart the daemon until no app uses the camera *and* the phone stream has stopped (after the 10 s grace). Pinned in Task 2 (`restart_waits_for_grace_end`).
2. **An older daemon still running after `cargo install`** — `phonecam settings/set` against it gets `bad request: unknown variant …`; the user must see "the running phonecam daemon is older than this command; restart it: systemctl --user restart phonecam", and the plugin must show Off-with-reason, not crash. Pinned in Task 4 (`old_daemon_message`) and Task 6 (`parseSettings` cases).
3. **Broken or unreadable `config.toml` at save time** — the change is refused with the parse error and the file is left untouched. Pinned in Task 3 (`set_settings_bad_config_untouched`).
4. **Size pinned by `--width/--height`** — saving another size is still written to the file, but the reply says it is overridden, and no restart is scheduled for it. Pinned in Task 3 (`set_settings_pinned_size`).
5. **Markup-shaped phone name** (e.g. `<img src=…>`) reaching QML or a notification — shown as plain text. Pinned in Task 6 (`statusLine` markup case) and by `PlainText` on every `Text`; tray notifications use plain bodies (Task 5 `notification_body_is_plain`).

---

### Task 1: Portable pieces in `desktop.rs` (indicator, settings change, `set` parsing)

**Files:**
- Modify: `receiver/src/desktop.rs`
- Test: `receiver/src/desktop.rs` (`mod tests`)

**Interfaces:**
- Produces:
  - `#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)] #[serde(rename_all = "snake_case")] pub enum Indicator { Live, Starting, Idle, Problem }` with `pub fn as_str(self) -> &'static str`.
  - `pub const PROBLEM_AFTER: Duration = Duration::from_secs(5);`
  - `pub fn indicator(s: &StatusSnapshot, in_state_for: Duration) -> Indicator` — rows as in Global Constraints; `in_state_for` = time `s.connection` has held its value.
  - `Settings` and `Quality` gain `Serialize, Deserialize` (`Quality` as `"lower"|"normal"|"high"`).
  - `#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)] pub struct SettingsChange { pub size: Option<(u32,u32)>, pub level: Option<bool>, pub smooth_s: Option<f32>, pub quality: Option<Quality> }` with `pub fn applied_to(&self, s: &Settings) -> Settings` and `pub fn is_empty(&self) -> bool`.
  - `pub fn parse_set_args(args: &[String]) -> anyhow::Result<SettingsChange>` — keys `size` (`720p`|`1080p`), `level` (`on`|`off`), `smoothing` (seconds, 0..=5, finite), `quality` (`lower`|`normal`|`high`); a repeated key, unknown key, missing `=`, or empty list is an error naming the bad item.

- [ ] **Step 1: Write the failing tests**

```rust
#[test]
fn indicator_rows_in_order() {
    let mut s = snap("connected");
    assert_eq!(indicator(&s, Duration::ZERO), Indicator::Idle);
    s.consumer_active = true;
    assert_eq!(indicator(&s, Duration::ZERO), Indicator::Starting);
    s.streaming = true;
    assert_eq!(indicator(&s, Duration::ZERO), Indicator::Live);
    s.usage_watch_lost = true; // row 1 beats live
    assert_eq!(indicator(&s, Duration::ZERO), Indicator::Problem);
}

#[test]
fn indicator_problem_cases() {
    for c in ["unpaired", "rejected"] {
        assert_eq!(indicator(&snap(c), Duration::ZERO), Indicator::Problem, "{c}");
    }
    let mut b = snap("connected");
    b.camera_blocked = true;
    assert_eq!(indicator(&b, Duration::ZERO), Indicator::Problem);
    for c in ["searching", "connecting"] {
        let mut s = snap(c);
        s.consumer_active = true;
        assert_eq!(indicator(&s, Duration::from_secs(4)), Indicator::Starting, "{c} 4 s");
        assert_eq!(indicator(&s, Duration::from_secs(6)), Indicator::Problem, "{c} 6 s");
        s.consumer_active = false;
        assert_eq!(indicator(&s, Duration::from_secs(6)), Indicator::Problem, "{c} idle 6 s");
    }
}

#[test]
fn indicator_grace_is_idle() {
    let mut s = snap("connected");
    s.streaming = true; // last app left, phone still streaming for the grace
    assert_eq!(indicator(&s, Duration::ZERO), Indicator::Idle);
}

#[test]
fn settings_change_applies_only_given_fields() {
    let base = Settings { size: SIZES[0], level: true, smooth_s: 1.0, quality: Quality::Normal, phone: "10.0.0.2".into() };
    let ch = SettingsChange { size: Some(SIZES[1]), smooth_s: Some(2.5), ..Default::default() };
    let n = ch.applied_to(&base);
    assert_eq!((n.size, n.smooth_s, n.level, n.quality, n.phone.as_str()), (SIZES[1], 2.5, true, Quality::Normal, "10.0.0.2"));
    assert!(SettingsChange::default().is_empty());
}

#[test]
fn parse_set_args_accepts_all_keys() {
    let a: Vec<String> = ["size=1080p", "level=off", "smoothing=0.5", "quality=high"].map(String::from).into();
    assert_eq!(parse_set_args(&a).unwrap(), SettingsChange {
        size: Some((1920, 1080)), level: Some(false), smooth_s: Some(0.5), quality: Some(Quality::High),
    });
}

#[test]
fn parse_set_args_rejects_bad_input() {
    for bad in [&[][..], &["size"], &["size=4k"], &["level=maybe"], &["smoothing=6"],
                &["smoothing=NaN"], &["quality=best"], &["colour=red"], &["level=on", "level=off"]] {
        let a: Vec<String> = bad.iter().map(|s| s.to_string()).collect();
        assert!(parse_set_args(&a).is_err(), "{bad:?}");
    }
}

#[test]
fn quality_serializes_lowercase() {
    assert_eq!(serde_json::to_string(&Quality::Lower).unwrap(), "\"lower\"");
}
```

- [ ] **Step 2: Run to verify they fail**

Run: `cd receiver && cargo test --lib desktop::`
Expected: compile errors (`indicator`, `SettingsChange`, `parse_set_args` not found).

- [ ] **Step 3: Implement** the Interfaces items in `receiver/src/desktop.rs`.

- [ ] **Step 4: Run to verify they pass**

Run: `cd receiver && cargo test --lib desktop::`
Expected: all `desktop::tests` pass.

- [ ] **Step 5: Commit**

```bash
git add receiver/src/desktop.rs
git commit -m "feat(desktop): indicator state, settings change, set parsing"
```

---

### Task 2: Daemon core — `indicator` in the snapshot, restart when idle

**Files:**
- Modify: `receiver/src/status.rs` (`StatusSnapshot`), `receiver/src/daemon.rs` (`DaemonCore`, `DaemonInput`, `Action`)
- Test: `receiver/tests/daemon_e2e.rs`, `receiver/src/status.rs` tests

**Interfaces:**
- Consumes: `desktop::{indicator, Indicator}` (Task 1).
- Produces:
  - `StatusSnapshot.indicator: Option<Indicator>` with `#[serde(default)]` (absent from older daemons ⇒ `None`).
  - `DaemonCore` tracks `conn_since: Instant`, reset whenever `connection()` changes value (check in `step`); `status()` fills `indicator: Some(indicator(&snap, now - conn_since))`.
  - `DaemonInput::RestartWhenIdle` — sets `restart_pending`.
  - `Action::Restart` — emitted once, from `step`, when `restart_pending && !od.consumer_active() && !streaming`.
  - `pub fn restart_pending(&self) -> bool` on `DaemonCore`.

- [ ] **Step 1: Write the failing tests** (in `tests/daemon_e2e.rs`, using its `core`, `connected`, `started`, `s()` helpers)

```rust
#[test]
fn snapshot_carries_indicator() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    assert_eq!(status(&c).indicator, Some(Indicator::Idle));
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    c.handle(started(7), t0 + s(2));
    assert_eq!(status(&c).indicator, Some(Indicator::Live));
}

#[test]
fn searching_turns_problem_after_5_s() {
    let (mut c, t0) = core(Some(pairing()));
    c.handle(DaemonInput::Usage(1), t0);
    c.tick(t0 + s(4));
    assert_eq!(status(&c).indicator, Some(Indicator::Starting));
    c.tick(t0 + s(6));
    assert_eq!(status(&c).indicator, Some(Indicator::Problem));
}

#[test]
fn restart_now_when_idle() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    let acts = c.handle(DaemonInput::RestartWhenIdle, t0 + s(1));
    assert!(acts.contains(&Action::Restart));
}

#[test]
fn restart_waits_for_grace_end() {
    let (mut c, t0) = connected("192.168.1.83:5005");
    c.handle(DaemonInput::Usage(1), t0 + s(1));
    c.handle(started(7), t0 + s(2));
    assert!(!c.handle(DaemonInput::RestartWhenIdle, t0 + s(3)).contains(&Action::Restart));
    assert!(!c.handle(DaemonInput::Usage(0), t0 + s(4)).contains(&Action::Restart)); // grace: still streaming
    assert!(!c.tick(t0 + s(10)).contains(&Action::Restart));
    c.tick(t0 + s(15)); // grace over → Stop sent
    let acts = c.handle(session(SessionEvent::Stopped { reason: "requested".into() }), t0 + s(15));
    assert!(acts.contains(&Action::Restart));
    assert!(c.restart_pending());
}
```

Plus in `status.rs` tests: a snapshot JSON without `"indicator"` parses with `indicator: None`.

- [ ] **Step 2: Run to verify they fail**

Run: `cd receiver && cargo test --test daemon_e2e indicator restart && cargo test --lib status::`
Expected: compile errors (`indicator` field, `RestartWhenIdle`, `Action::Restart`).

- [ ] **Step 3: Implement** per Interfaces. `Shell::apply` gets an `Action::Restart` arm that only logs for now (Task 3 wires it). The Windows tray (`receiver/src/win/`) never sends `RestartWhenIdle`; any exhaustive `match` on `Action` there gets a no-op arm.

- [ ] **Step 4: Run to verify they pass**

Run: `(cd receiver && cargo test) && packaging/windows/build.sh check` (from the repo root)
Expected: all tests pass; Windows check builds.

- [ ] **Step 5: Commit**

```bash
git add receiver/src/status.rs receiver/src/daemon.rs receiver/tests/daemon_e2e.rs
git commit -m "feat(daemon): indicator state and restart-when-idle in the core"
```

---

### Task 3: Settings over the status socket; daemon exits for restart

**Files:**
- Modify: `receiver/src/status.rs` (requests/replies), `receiver/src/daemon.rs` (`DaemonConfig`, `Shell::request`, `Shell::apply`, `DaemonHandle::wait`, `run`), `receiver/src/daemon_cfg.rs` (fill new fields), `receiver/src/win/app.rs` (adapt to `wait`'s new type if used)
- Test: `receiver/tests/status_socket.rs`, `receiver/tests/daemon_e2e.rs` (constructors gain the new fields)

**Interfaces:**
- Consumes: Task 1 `Settings`, `SettingsChange`, `apply_plan`, `ApplyWhen`; Task 2 `DaemonInput::RestartWhenIdle`, `Action::Restart`, `restart_pending()`.
- Produces:
  - `StatusRequest::GetSettings` (`{"cmd":"get_settings"}`), `StatusRequest::SetSettings { change: SettingsChange }` (`{"cmd":"set_settings","change":{…}}`).
  - `StatusReply::Settings { settings: Settings, pending: bool, pinned: Vec<String> }`; `StatusReply::Applied { when: Applied }` with `#[serde(rename_all="snake_case")] pub enum Applied { Live, Now, NextCall, None }`.
  - `DaemonConfig.settings_file: Option<PathBuf>` (None ⇒ settings requests answer `Error { msg: "settings are not available in this daemon" }`) and `DaemonConfig.pinned: Vec<String>` (`"size"` when `--width` or `--height` was given). `daemon_cfg::daemon_config` gains a `settings_file: Option<&Path>` parameter.
  - Shell `SetSettings` flow: load config (error ⇒ reply error, file untouched) → `old = Settings::from_config` → `new = change.applied_to(&old)` → `new.apply_to(&mut cfg)` → `save_config` → `(smooth, when) = apply_plan(&old, &new_effective, core.consumer_active())` where a size change is ignored for the plan when `"size"` is pinned → smoothing ⇒ `DaemonInput::SetSmoothing` → `Now`/`WhenIdle` ⇒ `DaemonInput::RestartWhenIdle` → reply `Applied` (`NextCall` if `WhenIdle`, `Now` if `Now`, else `Live` if smoothing changed, else `None`).
  - `pub enum Exit { Restart }`; `DaemonHandle::wait(self) -> anyhow::Result<Exit>` — on `Action::Restart` the control loop stops everything (same path as an ended thread) and `wait` returns `Ok(Exit::Restart)`; any other end stays an `Err`. `daemon::run` returns `anyhow::Result<Exit>`.

- [ ] **Step 1: Write the failing tests** (in `tests/status_socket.rs`; reuse its `daemon_cfg`/fake-phone setup, with `settings_file: Some(tmp.join("config.toml"))` pre-filled with `phone = "…"`, `[camera] sharpness = 4`)

```rust
#[test] fn get_settings_reads_file()            // reply Settings{settings.size==(1280,720), pending:false, pinned:[]}
#[test] fn set_settings_idle_restarts_now()      // change size=1080p, no consumer → Applied{Now}; file has width=1920, height=1080, keeps [camera] sharpness=4 and phone; handle.wait() == Ok(Exit::Restart) within 2 s
#[test] fn set_settings_in_use_waits()           // Usage(1) first → Applied{NextCall}; get_settings → pending:true; wait() not returned after 1 s
#[test] fn set_smoothing_is_live()               // smoothing=2.5 → Applied{Live}; no restart; status level smoothing 2.5 (or VideoCtl observed)
#[test] fn set_settings_bad_config_untouched()   // file contains "width = \"x\"" → Error mentioning the file; bytes unchanged
#[test] fn set_settings_pinned_size()            // pinned:["size"], change size=1080p → file updated, reply Applied{None}, no restart; get_settings.pinned == ["size"]
#[test] fn settings_unavailable_without_file()   // settings_file: None → Error "settings are not available in this daemon"
```

Each body: connect `StatusClient`, send the request, assert on the reply/file/`wait` as in the comment.

- [ ] **Step 2: Run to verify they fail**

Run: `cd receiver && cargo test --test status_socket settings`
Expected: compile errors (new variants/fields).

- [ ] **Step 3: Implement** per Interfaces. Update every `DaemonConfig { … }` literal (tests and `daemon_cfg.rs`) with `settings_file`, `pinned`.

- [ ] **Step 4: Run to verify they pass**

Run: `cd receiver && cargo test && cargo clippy --all-targets -- -D warnings` and, from the repo root, `packaging/windows/build.sh check`
Expected: all pass, 0 warnings, Windows builds.

- [ ] **Step 5: Commit**

```bash
git add receiver/src receiver/tests
git commit -m "feat(daemon): get/set settings on the status socket, restart when idle"
```

---

### Task 4: CLI — `phonecam settings`, `phonecam set`, re-exec on restart

**Files:**
- Modify: `receiver/src/unix_main.rs`, `receiver/src/cli.rs`
- Test: `receiver/src/unix_main.rs` tests, `receiver/src/cli.rs` tests

**Interfaces:**
- Consumes: Task 1 `parse_set_args`; Task 3 requests/replies, `Exit`, `daemon_config(…, settings_file)`.
- Produces:
  - `phonecam settings [--json]` — `--json` prints the `Settings` reply as `{"settings":{…},"pending":bool,"pinned":[…]}`; without it, four lines: `Picture size: 1280x720`, `Horizon lock: on`, `Smoothing: 1.0 s`, `Quality: normal`, plus `(changes waiting for the next call)` when pending and `(size set by a command-line flag)` when pinned.
  - `phonecam set <key=value>…` — prints one line: `Applied.` (Live/Now), `Saved. Applies at the next call.` (NextCall), `Saved; the size is set by a command-line flag.` (pinned size, None), `No change.` (None otherwise); errors exit 1.
  - `pub fn friendly_error(msg: &str) -> String` in `cli.rs`: a daemon reply starting `bad request: unknown variant` becomes `the running phonecam daemon is older than this command; restart it: systemctl --user restart phonecam`; anything else unchanged.
  - `phonecam daemon` passes `Some(config_path()?)` as `settings_file`; on `Ok(Exit::Restart)` it logs `restarting to apply settings` and calls `std::os::unix::process::CommandExt::exec` on `std::env::current_exe()` with `std::env::args_os().skip(1)`; an exec failure is returned as an error (systemd restarts it).

- [ ] **Step 1: Write the failing tests**

```rust
// unix_main.rs
#[test] fn settings_and_set_parse() // Cli::try_parse_from(["phonecam","settings","--json"]) ok; ["phonecam","set","size=1080p","level=off"] ok; ["phonecam","set"] is an error
#[test] fn pinned_size_from_flags()  // args(&["--width","1920","--height","1080"]) → daemon_config(...).pinned == ["size"]; no flags → []
// cli.rs
#[test] fn old_daemon_message()      // friendly_error("bad request: unknown variant `get_settings`, expected one of …") contains "systemctl --user restart phonecam"; friendly_error("x") == "x"
#[test] fn settings_text()           // format_settings(&settings, pending=true, pinned=["size"]) has the four lines and both notes
#[test] fn applied_text()            // format_applied(Applied::NextCall, false) == "Saved. Applies at the next call."; (Applied::None, true) == "Saved; the size is set by a command-line flag."
```

(`pub fn format_settings(s: &Settings, pending: bool, pinned: &[String]) -> String` and `pub fn format_applied(a: Applied, size_pinned_and_changed: bool) -> String` live in `cli.rs`.)

- [ ] **Step 2: Run to verify they fail**

Run: `cd receiver && cargo test --bin phonecam && cargo test --lib cli::`
Expected: compile errors.

- [ ] **Step 3: Implement** per Interfaces.

- [ ] **Step 4: Run to verify they pass, then a real check**

Run: `cd receiver && cargo test`, then with the dev daemon on a spare loopback (`cargo run -- daemon --device /dev/video10` if the module is loaded): `cargo run -- settings`, `cargo run -- set smoothing=2`, `cargo run -- set size=1080p` and watch the daemon log `restarting to apply settings` and come back at 1920x1080.
Expected: tests pass; the daemon re-execs and `phonecam status` shows `1920x1080@30`.

- [ ] **Step 5: Commit**

```bash
git add receiver/src/unix_main.rs receiver/src/cli.rs
git commit -m "feat(cli): settings and set commands; daemon re-execs to apply"
```

---

### Task 5: `phonecam tray` (StatusNotifierItem for non-Omarchy desktops)

**Files:**
- Create: `receiver/src/tray_model.rs` (portable, tested), `receiver/src/tray.rs` (Linux only: ksni + notifications), `packaging/linux/phonecam-tray.desktop`
- Modify: `receiver/Cargo.toml` (linux deps `ksni = { version = "0.3", features = ["blocking"] }`, `notify-rust = "4"`), `receiver/src/lib.rs`, `receiver/src/unix_main.rs` (`Tray` subcommand)
- Test: `receiver/src/tray_model.rs` tests

**Interfaces:**
- Consumes: Task 1 `Indicator`, `Settings`, `SettingsChange`, `tray_line`; Task 3 replies; Task 4 `format_applied`, `friendly_error`.
- Produces (in `tray_model.rs`):
  - `pub const SMOOTH_PRESETS: [f32; 5] = [0.5, 1.0, 2.0, 3.0, 5.0];`
  - `pub enum TrayState { Off, Ready(StatusSnapshot, Option<(Settings, bool /*pending*/, Vec<String> /*pinned*/)>) }`
  - `pub fn icon_state(t: &TrayState) -> IconState` where `pub enum IconState { Off, Idle, Starting, Live, Problem }` (from `snapshot.indicator`, `None` ⇒ Idle).
  - `pub fn icon_argb(state: IconState, size: u32) -> Vec<u8>` — ARGB32 (network byte order, as SNI wants) camera glyph; Live adds a red dot (`#e53935`), Starting an amber dot (`#ffb300`), Problem a warning mark, Off is dimmed with a slash.
  - `pub enum MenuItem { Label(String), Separator, Radio { group: &'static str, label: String, checked: bool, change: SettingsChange }, Check { label: String, checked: bool, change: SettingsChange }, Submenu(String, Vec<MenuItem>), Action(TrayAction, String) }`, `pub enum TrayAction { Pair, Status, Quit }`.
  - `pub fn menu(t: &TrayState) -> Vec<MenuItem>` — order: state `Label` (`tray_line`), `Separator`, `Submenu("Picture size", radios 1280 × 720 / 1920 × 1080)`, `Check("Keep the picture level")`, `Submenu("Smoothing", radios for SMOOTH_PRESETS as "0.5 s"… plus the current value if not a preset)`, `Submenu("Quality", radios Lower/Normal/High)`, `Separator`, `Action(Pair,"Pair…")`, `Action(Status,"Status")`, `Action(Quit,"Quit tray")`. `Off` ⇒ only the label `phonecam is not running` and the three actions.
  - `pub fn notification_body(text: &str) -> String` — strips `<`, `>`, `&` (notification servers may render markup).
- `tray.rs`: `pub fn run() -> anyhow::Result<()>` — ksni blocking service; poll the socket every 2 s (`status` + `get_settings`), rebuild icon/menu/tooltip on change; menu clicks send `SetSettings` and notify `format_applied`/errors; Pair runs `cli::pair`'s request flow on a thread and shows the code in a notification kept until the result; Status notifies `format_status`. No tray host ⇒ log and retry every 5 s.

- [ ] **Step 1: Write the failing tests** (`tray_model.rs`)

```rust
#[test] fn off_menu_has_only_label_and_actions()
#[test] fn ready_menu_order_and_checks()        // 1080p + level off + 2.0 s + high → the matching radios/check are checked, others not
#[test] fn smoothing_adds_custom_value()        // smooth_s 1.7 → a checked "1.7 s" radio in addition to the 5 presets
#[test] fn radio_changes_carry_one_field()      // the 1920 × 1080 radio's change == SettingsChange{size:Some((1920,1080)),..Default}
#[test] fn icon_states_from_indicator()        // Off, and snapshot.indicator Live/Starting/Idle/Problem/None → matching IconState
#[test] fn icons_differ_per_state()            // icon_argb(s, 22) has len 22*22*4 and all five buffers differ
#[test] fn notification_body_is_plain()        // notification_body("<b>A&B</b>") == "bAB/b"
```

- [ ] **Step 2: Run to verify they fail**

Run: `cd receiver && cargo test --lib tray_model::`
Expected: compile errors.

- [ ] **Step 3: Implement** `tray_model.rs`, then `tray.rs`, the `tray` subcommand (Linux only), and `packaging/linux/phonecam-tray.desktop` (`Exec=phonecam tray`, `X-GNOME-Autostart-enabled=true`, comment "Not needed on Omarchy: use the bar widget").

- [ ] **Step 4: Run to verify they pass, then a real check**

Run: `cd receiver && cargo test && cargo clippy --all-targets -- -D warnings`; then `cargo run -- tray` on this machine (Omarchy's tray is a StatusNotifierItem host): the icon appears in the tray drawer, the menu opens, changing Smoothing notifies "Applied.".
Expected: tests pass; icon and menu work in Omarchy's tray.

- [ ] **Step 5: Commit**

```bash
git add receiver/Cargo.toml receiver/Cargo.lock receiver/src/tray_model.rs receiver/src/tray.rs receiver/src/lib.rs receiver/src/unix_main.rs packaging/linux/phonecam-tray.desktop
git commit -m "feat(linux): phonecam tray (StatusNotifierItem) with settings menu"
```

---

### Task 6: Omarchy bar plugin `phonecam.camera`

**Files:**
- Create: `packaging/omarchy/phonecam.camera/manifest.json`, `Panel.qml`, `Model.js`, `i18n/en.json`, `packaging/omarchy/tests/model.test.mjs`, `packaging/omarchy/install.sh`
- Reference (read only): `~/.config/omarchy/plugins/guilhermearsenio.vpn/` (manifest, `Panel.qml` structure, `Process` usage), `/usr/share/omarchy/shell/Ui/` (`BarIconButton`, `KeyboardPanel`, `PopupCard`, `Toggle`, `PanelSlider`, `ButtonGroup`, `PanelSectionHeader`), `/usr/share/omarchy/shell/plugins/bar/README.md`

**Interfaces:**
- Consumes: CLI from Task 4 (`phonecam status --json`, `phonecam settings --json`, `phonecam set k=v`, `phonecam pair [--phone ID]`), the `indicator` field (Task 2).
- Produces:
  - `manifest.json`: `"id": "phonecam.camera"`, `"kinds": ["bar-widget"]`, `"entryPoints": {"barWidget": "Panel.qml"}`, `barWidget.defaultSection: "right"`, defaults `{"refreshIntervalSec": 5, "openRefreshIntervalSec": 2}` with a schema like the VPN plugin's.
  - `Model.js` pure functions (no QML types):
    - `parseStatus(text, exitCode)` → `{state: "off"|"live"|"starting"|"idle"|"problem", line: string, details: {...}|null, reason: string}`; non-zero exit or bad JSON ⇒ `off` with `reason` = trimmed stderr/text (≤200 chars); missing `indicator` ⇒ `idle`.
    - `statusLine(snapshot)` — same wording as Rust `tray_line` for the common states (`"<phone> · live"`, `"… · idle"`, `"not paired"`, `"phone not found"`), plain text.
    - `parseSettings(text, exitCode)` → `{ok: true, settings, pending, pinned}` or `{ok: false, error}` (the CLI's friendly message passes through).
    - `setArgs(key, value)` → argv array, e.g. `["phonecam","set","smoothing=2.5"]`; smoothing rounded to 0.1 and clamped 0.1–5.0.
    - `parsePairLine(line)` → `{kind: "code", code}` for `Enter this code on the phone: N`, `{kind: "phones"}` for `Several phones found on the network:`, `{kind: "phone", id, name, ip}` for the indented rows, `{kind: "paired", name}` for `Paired with N.`, else `null`.
  - `Panel.qml`: `BarIconButton` with a camera glyph; colour by state (live = theme accent/red, starting = amber, problem = warning glyph, off = dimmed). Click opens the panel: header (state + `statusLine`), Picture size (`ButtonGroup` 1280 × 720 / 1920 × 1080), Horizon lock (`Toggle`), Smoothing (`PanelSlider` 0.1–5.0, sent on release), Quality (`ButtonGroup` Lower/Normal/High), outcome line (CLI stdout or error), details (latency p50/p95, fps, kbps, °C), **Pair…** (runs `phonecam pair`, shows the code big with "Type this code on the phone", then the result; several phones ⇒ list, click re-runs with `--phone ID`). Every `Text` uses `textFormat: Text.PlainText`. Controls disabled while `off` or while a `set` is running; size row shows "set by a command-line flag" when pinned.
  - `install.sh`: copies `phonecam.camera/` to `~/.config/omarchy/plugins/phonecam.camera/` (replacing an older copy) and runs `omarchy plugin enable phonecam.camera`.

- [ ] **Step 1: Write the failing JS tests** (`packaging/omarchy/tests/model.test.mjs`, `node:test`; load `Model.js` with `vm.runInNewContext` on its source)

```js
test('off when the CLI fails or prints junk', ...)            // parseStatus("", 1).state === "off"; parseStatus("{", 0).state === "off"
test('states from indicator', ...)                            // live/starting/idle/problem; missing indicator → idle
test('status line is plain for markup names', ...)            // phone "<img src=x>" → line contains "<img src=x>" literally (no stripping needed, PlainText renders it) and parseStatus never throws
test('old daemon error passes through', ...)                  // parseSettings("the running phonecam daemon is older…", 1) → {ok:false, error: contains "systemctl --user restart phonecam"}
test('settings parse', ...)                                   // parseSettings(JSON of a Task 4 reply, 0) → ok, settings.size [1920,1080], pinned ["size"]
test('set args', ...)                                         // setArgs("smoothing", 7) → [...,"smoothing=5"]; setArgs("smoothing", 0.04) → "smoothing=0.1"; setArgs("size","1080p")
test('pair lines', ...)                                       // the four line kinds and null for others
```

- [ ] **Step 2: Run to verify they fail**

Run: `node --test packaging/omarchy/tests/`
Expected: FAIL (Model.js missing).

- [ ] **Step 3: Implement** `Model.js`, then `Panel.qml`, `manifest.json`, `i18n/en.json`, `install.sh`.

- [ ] **Step 4: Verify**

Run: `node --test packaging/omarchy/tests/` → all pass; `qmllint packaging/omarchy/phonecam.camera/Panel.qml` → no errors other than unresolved `qs.*` imports; `omarchy plugin validate packaging/omarchy/phonecam.camera` → valid.

- [ ] **Step 5: Commit**

```bash
git add packaging/omarchy
git commit -m "feat(omarchy): phonecam.camera bar widget with settings panel"
```

---

### Task 7: Install on the laptop, docs, real-desktop check

**Files:**
- Modify: `README.md` (Linux: bar widget + tray sections, `phonecam settings` / `phonecam set`), `docs/superpowers/specs/2026-11-25-phonecam-design.md` (mark the Waybar later-phase item as done via the Omarchy widget)
- Create: `docs/findings/2026-12-linux-indicator.md`

**Interfaces:**
- Consumes: everything above.

- [ ] **Step 1: Install** — `cargo install --path receiver`, copy `packaging/systemd/phonecam.service` to `~/.config/systemd/user/`, `systemctl --user daemon-reload && systemctl --user enable --now phonecam`, `packaging/omarchy/install.sh`. Expected: `phonecam status` answers; the camera icon is on the bar.
- [ ] **Step 2: Pair** — re-pair the laptop (the phone is paired with the Windows VM): from the widget's **Pair…**. Expected: code shown in the panel, "Paired with …".
- [ ] **Step 3: Check states on the real bar** — idle (no app), live (open the camera in Firefox/Meet), starting (briefly), problem (stop the phone app or block it), off (`systemctl --user stop phonecam`). Expected: icon matches each.
- [ ] **Step 4: Check settings** — smoothing slider (live), size 1080p while idle (daemon restarts, status 1920x1080), size change during a call ("Applies at the next call", applied after the call + grace), quality, horizon lock.
- [ ] **Step 5: Tray check** — `phonecam tray` in Omarchy's tray drawer: menu, a setting change, notification.
- [ ] **Step 6: Write findings and docs; commit**

```bash
git add README.md docs/findings/2026-12-linux-indicator.md docs/superpowers/specs/2026-11-25-phonecam-design.md
git commit -m "docs: Linux bar widget and tray"
```
