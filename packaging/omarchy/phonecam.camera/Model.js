// Model.js — pure functions for the phonecam bar widget (no QML types), so
// node can test them: node --test packaging/omarchy/tests/
//
// Everything here reads the output of the `phonecam` CLI, which may be an
// error message, an older daemon's JSON, or junk: nothing may throw.

var MAX_LINE = 63
var MAX_REASON = 200

function trimmed(text, max) {
  var t = String(text || "").trim()
  return t.length > max ? t.slice(0, max - 1) + "…" : t
}

// Control characters out (the name comes from the phone).
function sanitize(s) {
  return String(s === undefined || s === null ? "" : s).replace(/[\u0000-\u001f\u007f-\u009f]/g, "")
}

// For text given to an Omarchy-owned sink whose text format the plugin
// cannot set (the bar tooltip): markup characters removed.
function plain(s) {
  return String(s || "").replace(/[<>&]/g, "")
}

// The one-line state, worded as the Rust `tray_line` (desktop.rs).
function statusLine(s) {
  if (!s || !s.paired) return "Not paired"
  if (s.connection === "rejected") return "Phone rejected this PC – pair again"
  var pre = "", post = ""
  if (s.connection === "connected") {
    if (s.camera_blocked) post = " – camera blocked, open phonecam on the phone"
    else if (s.streaming) post = " – streaming"
    else post = " – ready"
  } else if (s.connection === "connecting") {
    pre = "Connecting to "; post = "…"
  } else {
    pre = "Looking for "; post = "…"
  }
  var budget = Math.max(0, MAX_LINE - pre.length - post.length)
  var name = Array.from(sanitize(s.phone || "phone")).slice(0, budget).join("")
  return pre + name + post
}

function num(v, digits) {
  return typeof v === "number" && isFinite(v) ? v.toFixed(digits) : null
}

function details(s) {
  var lat = Array.isArray(s.latency_ms) ? s.latency_ms : null
  var p50 = lat ? num(lat[0], 0) : null
  var p95 = lat ? num(lat[1], 0) : null
  var fps = num(s.phone_fps, 0)
  var kbps = num(s.phone_kbps, 0)
  var temp = num(s.battery_c, 0)
  return {
    latency: p50 !== null && p95 !== null ? p50 + " / " + p95 + " ms" : "–",
    fps: fps !== null ? fps : "–",
    kbps: kbps !== null ? kbps + " kbps" : "–",
    temp: temp !== null ? temp + " °C" : "–",
    resolution: sanitize(s.resolution || "")
  }
}

var STATES = { live: true, starting: true, idle: true, problem: true }

// `phonecam status --json` → {state, line, details, reason}.
function parseStatus(text, exitCode) {
  var off = { state: "off", line: "", details: null, reason: trimmed(text, MAX_REASON) }
  if (exitCode !== 0) return off
  var s
  try {
    s = JSON.parse(text)
  } catch (e) {
    return off
  }
  if (!s || typeof s !== "object") return off
  return {
    state: STATES[s.indicator] === true ? s.indicator : "idle",
    line: statusLine(s),
    details: details(s),
    reason: ""
  }
}

// `phonecam settings --json` → {ok, settings, pending, pinned} or {ok:false, error}.
function parseSettings(text, exitCode) {
  if (exitCode !== 0) return { ok: false, error: trimmed(text, MAX_REASON) || "phonecam settings failed" }
  try {
    var r = JSON.parse(text)
    if (!r || !r.settings || !Array.isArray(r.settings.size)) throw new Error("bad reply")
    return {
      ok: true,
      settings: r.settings,
      pending: r.pending === true,
      pinned: Array.isArray(r.pinned) ? r.pinned : []
    }
  } catch (e) {
    return { ok: false, error: "unexpected reply from phonecam settings" }
  }
}

// argv for `phonecam set`; smoothing rounded to 0.1 s and kept in 0.1–5.0.
function setArgs(key, value) {
  var v
  if (key === "smoothing") {
    var n = Math.round(Number(value) * 10) / 10
    if (!isFinite(n)) n = 1
    v = String(Math.min(5, Math.max(0.1, n)))
  } else if (key === "level") {
    v = value ? "on" : "off"
  } else {
    v = String(value)
  }
  return ["phonecam", "set", key + "=" + v]
}

// One line of `phonecam pair` output, or null.
function parsePairLine(line) {
  var l = String(line || "")
  var m = /^Enter this code on the phone: (\d+)\s*$/.exec(l)
  if (m) return { kind: "code", code: m[1] }
  if (/^Several phones found on the network:/.test(l)) return { kind: "phones" }
  m = /^  (\S+)  (.*)  \(([^()]*)\)\s*$/.exec(l)
  if (m) return { kind: "phone", id: m[1], name: m[2], ip: m[3] }
  m = /^Paired with (.*)\.\s*$/.exec(l)
  if (m) return { kind: "paired", name: m[1] }
  return null
}
