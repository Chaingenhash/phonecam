// Tests for the plugin's pure functions: node --test packaging/omarchy/tests/
import { test } from "node:test"
import assert from "node:assert/strict"
import { readFileSync } from "node:fs"
import vm from "node:vm"

const src = readFileSync(new URL("../phonecam.camera/Model.js", import.meta.url), "utf8")
const M = {}
vm.runInNewContext(src + "\n;this.M = { parseStatus, statusLine, parseSettings, setArgs, parsePairLine, plain }", M)
const { parseStatus, statusLine, parseSettings, setArgs, parsePairLine, plain } = M.M

const snap = (over) => JSON.stringify(Object.assign({
  phone: "Pixel", phone_ip: "10.0.0.2", paired: true, connection: "connected",
  rtt_ms: 4.2, consumer_active: false, streaming: false, resolution: "1280x720@30",
  latency_ms: null, loss_pct: 0, frames_dropped: 0, phone_fps: null, phone_kbps: null,
  phone_dropped_aus: null, battery_c: null, indicator: "idle",
}, over))

test("off when the CLI fails or prints junk", () => {
  assert.equal(parseStatus("", 1).state, "off")
  assert.equal(parseStatus("{", 0).state, "off")
  assert.equal(parseStatus("null", 0).state, "off")
  const r = parseStatus("phonecam daemon is not running (systemctl --user start phonecam)\n", 1)
  assert.equal(r.reason, "phonecam daemon is not running (systemctl --user start phonecam)")
  assert.ok(parseStatus("x".repeat(500), 1).reason.length <= 200)
})

test("states from indicator", () => {
  for (const s of ["live", "starting", "idle", "problem"]) {
    assert.equal(parseStatus(snap({ indicator: s }), 0).state, s)
  }
  const old = JSON.parse(snap({})); delete old.indicator
  assert.equal(parseStatus(JSON.stringify(old), 0).state, "idle")
  assert.equal(parseStatus(snap({ indicator: "weird" }), 0).state, "idle")
})

test("status line follows the tray wording", () => {
  assert.equal(statusLine(JSON.parse(snap({}))), "Pixel – ready")
  assert.equal(statusLine(JSON.parse(snap({ streaming: true }))), "Pixel – streaming")
  assert.equal(statusLine(JSON.parse(snap({ paired: false }))), "Not paired")
  assert.equal(statusLine(JSON.parse(snap({ connection: "rejected" }))), "Phone rejected this PC – pair again")
  assert.equal(statusLine(JSON.parse(snap({ connection: "searching" }))), "Looking for Pixel…")
  assert.equal(statusLine(JSON.parse(snap({ connection: "connecting" }))), "Connecting to Pixel…")
  assert.equal(statusLine(JSON.parse(snap({ camera_blocked: true }))), "Pixel – camera blocked, open phonecam on the phone")
})

test("status line is plain for markup names", () => {
  const r = parseStatus(snap({ phone: "<img src=x>" }), 0)
  assert.ok(r.line.includes("<img src=x>"), r.line) // PlainText renders it literally
  assert.equal(plain(r.line), "img src=x – ready") // for Omarchy-owned sinks (tooltip)
  assert.equal(plain("<b>A&B</b>"), "bAB/b")
})

test("details", () => {
  const d = parseStatus(snap({ latency_ms: [78.4, 104, 131], phone_fps: 30, phone_kbps: 4012, battery_c: 31 }), 0).details
  assert.equal(d.latency, "78 / 104 ms")
  assert.equal(d.fps, "30")
  assert.equal(d.kbps, "4012 kbps")
  assert.equal(d.temp, "31 °C")
  assert.equal(parseStatus(snap({}), 0).details.latency, "–")
})

test("old daemon error passes through", () => {
  const msg = "the running phonecam daemon is older than this command; restart it: systemctl --user restart phonecam\n"
  const r = parseSettings(msg, 1)
  assert.equal(r.ok, false)
  assert.ok(r.error.includes("systemctl --user restart phonecam"))
  assert.equal(parseSettings("{", 0).ok, false)
})

test("settings parse", () => {
  const text = JSON.stringify({ settings: { size: [1920, 1080], level: true, smooth_s: 2.5, quality: "high", phone: "" }, pending: false, pinned: ["size"] })
  const r = parseSettings(text, 0)
  assert.equal(r.ok, true)
  assert.deepEqual(Array.from(r.settings.size), [1920, 1080])
  assert.deepEqual(Array.from(r.pinned), ["size"])
  assert.equal(r.pending, false)
})

test("set args", () => {
  assert.deepEqual(Array.from(setArgs("smoothing", 7)), ["phonecam", "set", "smoothing=5"])
  assert.deepEqual(Array.from(setArgs("smoothing", 0.04)), ["phonecam", "set", "smoothing=0.1"])
  assert.deepEqual(Array.from(setArgs("smoothing", 2.46)), ["phonecam", "set", "smoothing=2.5"])
  assert.deepEqual(Array.from(setArgs("size", "1080p")), ["phonecam", "set", "size=1080p"])
  assert.deepEqual(Array.from(setArgs("level", true)), ["phonecam", "set", "level=on"])
  assert.deepEqual(Array.from(setArgs("level", false)), ["phonecam", "set", "level=off"])
  assert.deepEqual(Array.from(setArgs("quality", "lower")), ["phonecam", "set", "quality=lower"])
})

test("pair lines", () => {
  assert.deepEqual(Object.assign({}, parsePairLine("Enter this code on the phone: 123456")), { kind: "code", code: "123456" })
  assert.deepEqual(Object.assign({}, parsePairLine("Several phones found on the network:")), { kind: "phones" })
  assert.deepEqual(Object.assign({}, parsePairLine("  ab12  My  Phone  (10.0.0.3)")), { kind: "phone", id: "ab12", name: "My  Phone", ip: "10.0.0.3" })
  assert.deepEqual(Object.assign({}, parsePairLine("Paired with Pixel 8.")), { kind: "paired", name: "Pixel 8" })
  assert.equal(parsePairLine("Waiting for the phone… (Ctrl-C cancels)"), null)
  assert.equal(parsePairLine(""), null)
})

test("Panel.qml does not shadow the shell's Panel.settings", () => {
  // The shell writes the widget's manifest settings into `settings` and
  // `setting()` reads it: a plugin property of that name breaks both.
  const qml = readFileSync(new URL("../phonecam.camera/Panel.qml", import.meta.url), "utf8")
  assert.doesNotMatch(qml, /property\s+\S+\s+settings\s*:/)
  assert.doesNotMatch(qml, /root\.settings\b/)
})
