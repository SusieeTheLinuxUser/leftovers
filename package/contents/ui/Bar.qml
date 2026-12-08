import QtQuick
import QtQuick.Controls as QQC2
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

ColumnLayout {
    id: bar
    property string label
    property var used  // null = no measurement (e.g. OpenCode's percent null): shown as "?", never a full bar
    property var resets  // epoch seconds, null while the window hasn't started
    property color tint
    property int tickets  // free resets the provider gave you
    property string value  // shown instead of the percentage, e.g. "$15.10" for money
    property var ends  // epoch seconds an offer runs out (Mistral's free period), null for none
    property real warnLeft: 30  // % left below which the row turns red; 0 = never
    property color fg: Kirigami.Theme.textColor  // main.qml passes the card's text color
    property color dim: Kirigami.Theme.disabledTextColor  // same, for the dimmed labels
    property color negative: Kirigami.Theme.negativeTextColor
    property color negativeFill: Kirigami.Theme.negativeTextColor  // the bar fill needs only 3:1
    property color neutral: Kirigami.Theme.neutralTextColor
    property real now: Date.now()
    property var marker: null  // pace marker position, fraction of the bar width (pace.js); null = none
    property string pace: ""  // "under" | "on" | "over" — the hint next to the countdown (pace.js)
    property bool showMarker: true  // the "Show pace marker" config toggle

    readonly property real secs: resets ? resets - now / 1000 : 0
    // No measurement (a null `used`, e.g. OpenCode's percent null or Mistral's "no budget"):
    // unknown — 100 - null would read as 100% left and a full bar.
    readonly property bool unknown: typeof used !== "number" || !isFinite(used)
    // A reset that already passed means the numbers are stale until the next fetch: treat as full.
    readonly property real remaining: unknown ? 0 : resets && secs <= 0 ? 100 : Math.max(0, Math.min(100, 100 - used))
    readonly property bool low: !unknown && remaining < warnLeft
    // Counts the end day itself: an offer that ends at midnight tonight has "1 day left".
    readonly property int daysLeft: ends ? Math.ceil((ends - now / 1000) / 86400) : 0
    // White on a dark card, dark on a light one: the line follows the text color's brightness.
    readonly property color markerColor: Kirigami.ColorUtils.brightnessForColor(fg) === Kirigami.ColorUtils.Light ? "#ffffff" : "#000000"
    // The 1px outline around it, in the opposite tone: on a pure black card Codex's fill is white
    // too, so the core alone would vanish inside the fill — the outline keeps the line visible
    // over both the fill and the track.
    readonly property color markerOutline: Kirigami.ColorUtils.brightnessForColor(fg) === Kirigami.ColorUtils.Light ? "#000000" : "#ffffff"

    spacing: 2

    function fmt(s) {
        const d = Math.floor(s / 86400), h = Math.floor(s % 86400 / 3600), m = Math.floor(s % 3600 / 60)
        return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${Math.max(1, m)}m`
    }

    RowLayout {
        Text {
            text: bar.label
            color: bar.dim
            Layout.fillWidth: true
        }
        Text {
            visible: bar.tickets > 0
            text: `🎟 ${bar.tickets}`
            color: bar.fg
            font: Kirigami.Theme.smallFont
        }
        Text {
            visible: bar.secs > 0
            text: `↻ ${bar.fmt(bar.secs)}`
            color: bar.dim
            font: Kirigami.Theme.smallFont
        }
        Text {  // the pace hint: an arrow whose tooltip says what it means
            visible: bar.showMarker && (bar.pace === "under" || bar.pace === "over")
            text: bar.pace === "over" ? "↑" : "↓"
            color: bar.pace === "over" ? bar.negative : bar.dim
            font: Kirigami.Theme.smallFont
            MouseArea {
                id: paceHintHover
                anchors.fill: parent
                hoverEnabled: true
            }
            QQC2.ToolTip.visible: paceHintHover.containsMouse
            QQC2.ToolTip.text: bar.pace === "over"
                ? "Over pace: at this rate you run out before the reset"
                : "Under pace: room left for the rest of the window"
        }
        Text {
            visible: bar.daysLeft > 0
            text: bar.daysLeft === 1 ? "1 day left" : `${bar.daysLeft} days left`
            // neutral = the theme's orange: the last week of an offer
            color: bar.daysLeft <= 7 ? bar.neutral : bar.dim
            font: Kirigami.Theme.smallFont
        }
        Text {
            text: (bar.value || (bar.unknown ? "?" : bar.remaining <= 0 ? "empty" : `${Math.round(bar.remaining)}%`)) + (bar.low ? " !" : "")
            color: bar.low ? bar.negative : bar.fg
            font.weight: Font.DemiBold
            font.features: { "tnum": 1 }
            horizontalAlignment: Text.AlignRight
            Layout.minimumWidth: Kirigami.Units.gridUnit * 2.5
        }
    }

    Rectangle {
        Layout.fillWidth: true
        implicitHeight: 3
        radius: height / 2
        color: Qt.rgba(bar.fg.r, bar.fg.g, bar.fg.b, 0.15)

        Rectangle {
            width: parent.width * bar.remaining / 100
            height: parent.height
            radius: parent.radius
            color: bar.low ? bar.negativeFill : bar.tint
            Behavior on width { NumberAnimation { duration: 400; easing.type: Easing.OutCubic } }
        }

        // The pace marker: a 2px line at the even-pace point with a 1px contrasting outline, so it
        // reads over both the fill and the track. It lives inside the bar, below the label row,
        // so it never covers the text. Clamped so it stays inside at the edges.
        Rectangle {
            visible: bar.showMarker && bar.marker !== null
            x: Math.max(0, Math.min(parent.width - width, parent.width * bar.marker - width / 2))
            width: 4
            height: parent.height
            radius: 1
            color: bar.markerOutline
            Rectangle {
                anchors.centerIn: parent
                width: 2
                height: parent.height
                radius: 1
                color: bar.markerColor
            }
        }
    }
}
