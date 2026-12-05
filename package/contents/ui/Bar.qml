import QtQuick
import QtQuick.Layouts
import org.kde.kirigami as Kirigami

ColumnLayout {
    id: bar
    property string label
    property real used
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

    readonly property real secs: resets ? resets - now / 1000 : 0
    // A reset that already passed means the numbers are stale until the next fetch: treat as full.
    readonly property real remaining: resets && secs <= 0 ? 100 : Math.max(0, Math.min(100, 100 - used))
    readonly property bool low: remaining < warnLeft
    // Counts the end day itself: an offer that ends at midnight tonight has "1 day left".
    readonly property int daysLeft: ends ? Math.ceil((ends - now / 1000) / 86400) : 0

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
        Text {
            visible: bar.daysLeft > 0
            text: bar.daysLeft === 1 ? "1 day left" : `${bar.daysLeft} days left`
            // neutral = the theme's orange: the last week of an offer
            color: bar.daysLeft <= 7 ? bar.neutral : bar.dim
            font: Kirigami.Theme.smallFont
        }
        Text {
            text: (bar.value || (bar.remaining <= 0 ? "empty" : `${Math.round(bar.remaining)}%`)) + (bar.low ? " !" : "")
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
    }
}
