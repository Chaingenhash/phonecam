// phonecam.camera — the phone webcam's state on the bar, and its settings.
//
// Everything goes through the `phonecam` CLI (Model.js parses its output):
// `status --json` every few seconds, `settings --json` while the panel is
// open, `set key=value` on a change, `pair` from the Pair… button. The CLI
// talks to the phonecam daemon over its status socket; when the daemon is
// not running the icon shows Off.
//
// Untrusted text (the phone's name, CLI output) only reaches PlainText
// `Text`s; the bar tooltip, whose format the shell owns, gets Model.plain().
import QtQuick
import Quickshell
import Quickshell.Io
import qs.Commons
import qs.Commons as Commons
import qs.Ui
import "Model.js" as Model

Panel {
  id: root
  moduleName: "phonecam.camera"
  ipcTarget: "phonecam.camera"

  implicitWidth: button.implicitWidth
  implicitHeight: button.implicitHeight

  Commons.Translations { id: strings; directory: Qt.resolvedUrl("i18n") }

  readonly property color foreground: root.bar ? root.bar.foreground : Commons.Color.foreground
  readonly property color dim: Qt.darker(foreground, 1.55)
  readonly property color urgent: root.bar ? root.bar.urgent : Commons.Color.urgent
  readonly property color amber: "#ffb300"
  readonly property string fontFamily: root.bar ? root.bar.fontFamily : Style.font.family

  // Latest `phonecam status --json`, parsed.
  property var status: ({ state: "off", line: "", details: null, reason: "" })
  // Latest `phonecam settings --json`, parsed.
  property var camSettings: ({ ok: false, error: "" })
  // Outcome of the last `set` (CLI output or error).
  property string outcome: ""
  // Pairing: "", "running", "code", "phones", "paired", "error".
  property string pairStage: ""
  property string pairCode: ""
  property string pairText: ""
  property var pairPhones: []

  readonly property string state: status.state
  readonly property bool settingsReady: settings.ok === true && state !== "off"
  readonly property bool controlsEnabled: settingsReady && !setProc.running
  readonly property bool sizePinned: settings.ok === true && settings.pinned.indexOf("size") >= 0

  // nf-md-webcam, nf-md-webcam_off, nf-md-alert
  readonly property string glyph: state === "off" ? "\u{f1737}" : (state === "problem" ? "\u{f0026}" : "\u{f05a0}")

  function stateLabel() {
    return strings.t("state." + root.state)
  }

  function headline() {
    if (root.state === "off") return root.status.reason || strings.t("off.notRunning")
    return root.status.line
  }

  // The CLI by name, with ~/.cargo/bin (cargo install) added to PATH; argv
  // goes in as positional parameters, never into the script text.
  function cli(argv) {
    return ["sh", "-c", 'PATH="$PATH:$HOME/.cargo/bin" exec "$0" "$@"'].concat(argv)
  }

  function refreshStatus() {
    if (!statusProc.running) statusProc.start(cli(["phonecam", "status", "--json"]))
  }

  function refreshSettings() {
    if (!settingsProc.running) settingsProc.start(cli(["phonecam", "settings", "--json"]))
  }

  function set(key, value) {
    if (setProc.running) return
    root.outcome = ""
    setProc.start(cli(Model.setArgs(key, value)))
  }

  function pair(phoneId) {
    if (pairProc.running) return
    root.pairStage = "running"
    root.pairCode = ""
    root.pairText = ""
    root.pairPhones = []
    var argv = ["phonecam", "pair"]
    if (phoneId) argv = argv.concat(["--phone", phoneId])
    pairProc.start(cli(argv))
  }

  function onPairLine(line) {
    var p = Model.parsePairLine(line)
    if (!p) return
    if (p.kind === "code") {
      root.pairStage = "code"
      root.pairCode = p.code
    } else if (p.kind === "phones") {
      root.pairStage = "phones"
    } else if (p.kind === "phone") {
      root.pairPhones = root.pairPhones.concat([p])
    } else if (p.kind === "paired") {
      root.pairStage = "paired"
      root.pairText = strings.t("pair.paired").arg(p.name)
    }
  }

  onOpenedChanged: {
    if (opened) {
      refreshStatus()
      refreshSettings()
    }
  }

  // A `phonecam` run: collects stdout, stderr and the exit code, then
  // emits `done` once all three are in (their order is not guaranteed).
  component CliRun: Process {
    id: run
    property string out: ""
    property string err: ""
    property int code: -1
    property int pending: 0
    signal done(string out, string err, int code)

    function start(argv) {
      out = ""; err = ""; code = -1; pending = 3
      command = argv
      running = true
    }
    function part() {
      pending -= 1
      if (pending === 0) done(out, err, code)
    }

    onExited: function(exitCode) { run.code = exitCode; run.part() }
    stdout: StdioCollector { waitForEnd: true; onStreamFinished: { run.out = text; run.part() } }
    stderr: StdioCollector { waitForEnd: true; onStreamFinished: { run.err = text; run.part() } }
  }

  CliRun {
    id: statusProc
    onDone: function(out, err, code) {
      root.status = Model.parseStatus(code === 0 ? out : (err || out), code)
    }
  }

  CliRun {
    id: settingsProc
    onDone: function(out, err, code) {
      root.camSettings = Model.parseSettings(code === 0 ? out : (err || out), code)
    }
  }

  CliRun {
    id: setProc
    onDone: function(out, err, code) {
      root.outcome = (code === 0 ? out : (err || out)).trim()
      root.refreshSettings()
      root.refreshStatus()
    }
  }

  Process {
    id: pairProc
    property string err: ""
    command: []
    onStarted: err = ""
    stdout: SplitParser { onRead: data => root.onPairLine(data) }
    stderr: StdioCollector { waitForEnd: true; onStreamFinished: pairProc.err = text }
    onExited: function(exitCode) {
      if (root.pairStage === "paired" || root.pairStage === "phones") {
        root.refreshStatus()
        return
      }
      if (exitCode !== 0) {
        root.pairStage = "error"
        // stderr may land just after the exit: read it on the next turn.
        Qt.callLater(function() { root.pairText = pairProc.err.trim() || strings.t("pair.failed") })
      }
    }
    function start(argv) { command = argv; running = true }
  }

  // Kill a hung CLI (the daemon answers in well under a second).
  Timer {
    interval: 4000
    running: statusProc.running || settingsProc.running || setProc.running
    onTriggered: {
      if (statusProc.running) statusProc.running = false
      if (settingsProc.running) settingsProc.running = false
      if (setProc.running) setProc.running = false
    }
  }

  Timer {
    interval: 1000 * (root.opened
      ? root.setting("openRefreshIntervalSec", 2)
      : root.setting("refreshIntervalSec", 5))
    running: true
    repeat: true
    triggeredOnStart: true
    onTriggered: {
      root.refreshStatus()
      if (root.opened) root.refreshSettings()
    }
  }

  BarIconButton {
    id: button
    anchors.fill: parent
    bar: root.bar
    text: root.glyph
    active: root.state === "live" || root.state === "starting"
    activeColor: root.state === "starting" ? root.amber : root.urgent
    dimmed: root.state === "off"
    tooltipText: Model.plain(root.stateLabel() + " · " + root.headline())
    onPressed: function(b) { root.toggle() }
  }

  KeyboardPanel {
    id: panel
    anchorItem: button
    owner: root
    bar: root.bar
    open: root.opened
    focusTarget: panel.loadedContent
    contentWidth: panel.fittedContentWidth(Style.space(380))
    contentHeight: panel.fittedContentHeight(panel.loadedContentHeight)

    content: PanelKeyCatcher {
      anchors.fill: parent
      implicitHeight: column.implicitHeight
      onCloseRequested: root.close()
      onTabRequested: function(direction) { root.switchPanel(direction) }

      Column {
        id: column
        anchors.left: parent.left
        anchors.right: parent.right
        anchors.top: parent.top
        spacing: Style.space(14)

        // ---------- Header: glyph · state · line ----------
        Item {
          width: parent.width
          implicitHeight: Math.max(heroIcon.implicitHeight, heroLabels.implicitHeight)

          PlainText {
            id: heroIcon
            text: root.glyph
            color: root.state === "live" ? root.urgent : (root.state === "starting" ? root.amber : root.foreground)
            opacity: root.state === "off" ? 0.5 : 1
            font.pixelSize: Style.font.display
            anchors.left: parent.left
            anchors.verticalCenter: parent.verticalCenter
            Behavior on color { ColorAnimation { duration: Style.duration(200) } }
          }

          Column {
            id: heroLabels
            anchors.left: heroIcon.right
            anchors.leftMargin: Style.space(14)
            anchors.right: parent.right
            anchors.verticalCenter: parent.verticalCenter
            spacing: Style.space(2)

            PlainText {
              text: strings.t("title")
              font.pixelSize: Style.font.title
              font.bold: true
              elide: Text.ElideRight
              width: parent.width
            }
            PlainText {
              text: root.stateLabel().toUpperCase()
              color: root.dim
              font.pixelSize: Style.font.caption
              font.bold: true
              font.letterSpacing: 1.2
            }
            PlainText {
              text: root.headline()
              color: root.dim
              font.pixelSize: Style.font.bodySmall
              wrapMode: Text.Wrap
              width: parent.width
            }
          }
        }

        PanelSeparator { foreground: root.foreground }

        // ---------- Settings ----------
        Column {
          width: parent.width
          spacing: Style.space(10)
          enabled: root.controlsEnabled
          opacity: root.settingsReady ? 1 : 0.5
          visible: root.state !== "off" || root.camSettings.ok === true

          PanelSectionHeader {
            text: strings.t("settings.size")
            foreground: root.foreground
            fontFamily: root.fontFamily
          }
          ButtonGroup {
            width: parent.width
            options: [
              { value: "720p", label: "1280 × 720" },
              { value: "1080p", label: "1920 × 1080" }
            ]
            value: root.camSettings.ok && root.camSettings.settings.size[0] === 1920 ? "1080p" : "720p"
            foreground: root.foreground
            fontFamily: root.fontFamily
            focusable: false
            onChanged: function(v) { root.set("size", v) }
          }
          PlainText {
            visible: root.sizePinned
            text: strings.t("settings.sizePinned")
            color: root.dim
            font.pixelSize: Style.font.caption
          }

          Toggle {
            width: parent.width
            label: strings.t("settings.level")
            description: strings.t("settings.levelHint")
            checked: root.camSettings.ok === true && root.camSettings.settings.level === true
            foreground: root.foreground
            fontFamily: root.fontFamily
            onClicked: root.set("level", !checked)
          }

          PanelSectionHeader {
            text: strings.t("settings.smoothing").arg(Commons.I18n.formatNumber(smooth.liveValue, 1))
            foreground: root.foreground
            fontFamily: root.fontFamily
          }
          PanelSlider {
            id: smooth
            width: parent.width
            bar: root.bar
            minimum: 0.1
            maximum: 5
            step: 0.1
            value: root.camSettings.ok ? Math.max(0.1, root.camSettings.settings.smooth_s) : 1
            onReleased: function(v) { root.set("smoothing", v) }
          }

          PanelSectionHeader {
            text: strings.t("settings.quality")
            foreground: root.foreground
            fontFamily: root.fontFamily
          }
          ButtonGroup {
            width: parent.width
            options: [
              { value: "lower", label: strings.t("quality.lower") },
              { value: "normal", label: strings.t("quality.normal") },
              { value: "high", label: strings.t("quality.high") }
            ]
            value: root.camSettings.ok ? root.camSettings.settings.quality : ""
            foreground: root.foreground
            fontFamily: root.fontFamily
            focusable: false
            onChanged: function(v) { root.set("quality", v) }
          }

          PlainText {
            visible: text !== ""
            text: root.outcome !== "" ? root.outcome
              : (root.camSettings.ok && root.camSettings.pending ? strings.t("settings.pending") : "")
            color: root.dim
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.Wrap
            width: parent.width
          }
        }

        // Why there are no settings (old daemon, …) while the daemon runs.
        PlainText {
          visible: root.state !== "off" && root.camSettings.ok === false && root.camSettings.error !== ""
          text: root.camSettings.error || ""
          color: root.dim
          font.pixelSize: Style.font.bodySmall
          wrapMode: Text.Wrap
          width: parent.width
        }

        // ---------- Live details ----------
        Column {
          width: parent.width
          spacing: Style.spacing.labelGap
          visible: root.status.details !== null && root.state === "live"
          InfoPair { label: strings.t("details.latency"); value: root.status.details ? root.status.details.latency : "" }
          InfoPair { label: strings.t("details.fps"); value: root.status.details ? root.status.details.fps : "" }
          InfoPair { label: strings.t("details.bitrate"); value: root.status.details ? root.status.details.kbps : "" }
          InfoPair { label: strings.t("details.temperature"); value: root.status.details ? root.status.details.temp : "" }
        }

        PanelSeparator { foreground: root.foreground }

        // ---------- Pairing ----------
        Column {
          width: parent.width
          spacing: Style.space(8)

          Button {
            text: root.pairStage === "running" || root.pairStage === "code"
              ? strings.t("pair.waiting") : strings.t("pair.button")
            foreground: root.foreground
            fontFamily: root.fontFamily
            bordered: true
            enabled: !pairProc.running && root.state !== "off"
            onClicked: root.pair("")
          }

          PlainText {
            visible: root.pairStage === "code"
            text: strings.t("pair.typeCode")
            color: root.dim
            font.pixelSize: Style.font.bodySmall
          }
          PlainText {
            visible: root.pairStage === "code"
            text: root.pairCode
            font.pixelSize: Style.font.displayLarge
            font.bold: true
            font.letterSpacing: 4
          }

          PlainText {
            visible: root.pairStage === "phones"
            text: strings.t("pair.choose")
            color: root.dim
            font.pixelSize: Style.font.bodySmall
          }
          Repeater {
            model: root.pairStage === "phones" ? root.pairPhones : []
            Button {
              required property var modelData
              text: modelData.name + "  (" + modelData.ip + ")"
              foreground: root.foreground
              fontFamily: root.fontFamily
              bordered: true
              leftAlign: true
              width: parent.width
              onClicked: root.pair(modelData.id)
            }
          }

          PlainText {
            visible: (root.pairStage === "paired" || root.pairStage === "error") && root.pairText !== ""
            text: root.pairText
            color: root.pairStage === "error" ? root.urgent : root.foreground
            font.pixelSize: Style.font.bodySmall
            wrapMode: Text.Wrap
            width: parent.width
          }
        }
      }
    }
  }

  component PlainText: Text {
    textFormat: Text.PlainText
    color: root.foreground
    font.family: root.fontFamily
    font.pixelSize: Style.font.body
  }

  component InfoPair: Row {
    property string label: ""
    property string value: ""
    width: parent.width
    spacing: Style.space(8)

    PlainText { text: label; opacity: 0.6; font.pixelSize: Style.font.bodySmall }
    Item {
      width: Math.max(0, parent.width - parent.children[0].implicitWidth - parent.children[2].implicitWidth - parent.spacing * 2)
      height: 1
    }
    PlainText { text: value; font.pixelSize: Style.font.bodySmall }
  }
}
