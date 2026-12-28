import QtQuick
import QtQuick.Layouts
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.kcmutils as KCM
import org.kde.kquickcontrols as KQuickControls
import org.kde.plasma.plasmoid
import "order.js" as Order
import "names.js" as Names

KCM.SimpleKCM {
    id: root

    property var cfg_hiddenProviders: []
    property var cfg_hiddenProvidersDefault: []
    property var cfg_providerOrder: []
    property var cfg_providerOrderDefault: []
    property alias cfg_warnLeft: warnLeft.value
    property int cfg_warnLeftDefault: 30
    property alias cfg_notifyRefills: notifyRefills.checked
    property bool cfg_notifyRefillsDefault: true
    property alias cfg_showBestPick: showBestPick.checked
    property bool cfg_showBestPickDefault: true
    property alias cfg_showPaceMarker: showPaceMarker.checked
    property bool cfg_showPaceMarkerDefault: true
    property string cfg_background: "system"
    property string cfg_backgroundDefault: "system"
    property alias cfg_customBackground: customColor.color
    property color cfg_customBackgroundDefault: "#1b1e20"

    readonly property var names: ["Claude", "Codex", "Grok Build", "Antigravity", "OpenRouter", "Mistral", "OpenCode", "fx", "Kiro", "Nous"]
    readonly property var ordered: Order.sorted(names, cfg_providerOrder)
    // Saves the whole list, so later additions to `names` still land after it.
    // The rows are rebuilt after a move, which destroys the focused button: remember it by provider name
    // and let the new row take focus back (the other arrow if this one is now disabled, e.g. at the top).
    property string refocus: ""
    property bool refocusUp: false
    function move(i, step) {
        const o = ordered.slice()
        refocus = o[i]
        refocusUp = step < 0
        o.splice(i + step, 0, o.splice(i, 1)[0])
        cfg_providerOrder = o
    }

    function isHidden(name) {
        return root.cfg_hiddenProviders.includes(name)
            || (name === "Grok Build" && root.cfg_hiddenProviders.includes("Grok"))
    }

    Kirigami.FormLayout {
        Repeater {
            model: root.ordered
            delegate: RowLayout {
                required property string modelData
                required property int index
                Kirigami.FormData.label: index === 0 ? "Show and order:" : ""
                Component.onCompleted: if (modelData === root.refocus) {
                    root.refocus = ""
                    const first = root.refocusUp ? up : down, second = root.refocusUp ? down : up
                    Qt.callLater(() => (first.enabled ? first : second).forceActiveFocus())
                }

                QQC2.CheckBox {
                    text: modelData
                    Layout.minimumWidth: Kirigami.Units.gridUnit * 8
                    checked: !root.isHidden(modelData)
                    // New array, never an in-place change: the dialog's Apply button watches for it.
                    onToggled: {
                        const drop = p => p !== modelData && !(modelData === "Grok Build" && p === "Grok")
                        root.cfg_hiddenProviders = checked
                            ? root.cfg_hiddenProviders.filter(drop)
                            : root.cfg_hiddenProviders.filter(drop).concat(modelData)
                    }
                }
                QQC2.Button {
                    id: up
                    icon.name: "go-up"
                    enabled: index > 0
                    onClicked: root.move(index, -1)
                    Accessible.name: "Move " + modelData + " up"
                    QQC2.ToolTip.text: "Move up"
                    QQC2.ToolTip.visible: hovered
                }
                QQC2.Button {
                    id: down
                    icon.name: "go-down"
                    enabled: index < root.ordered.length - 1
                    onClicked: root.move(index, 1)
                    Accessible.name: "Move " + modelData + " down"
                    QQC2.ToolTip.text: "Move down"
                    QQC2.ToolTip.visible: hovered
                }
            }
        }
        QQC2.Button {
            text: "Reset to A–Z"
            enabled: root.cfg_providerOrder.length > 0
            onClicked: root.cfg_providerOrder = []
        }

        Item { Kirigami.FormData.isSection: true }
        QQC2.SpinBox {
            id: warnLeft
            Kirigami.FormData.label: "Warn below:"
            from: 0
            to: 100
            stepSize: 5
            textFromValue: v => v === 0 ? "never" : `${v}% left`
            valueFromText: t => parseInt(t) || 0
        }
        QQC2.CheckBox {
            id: notifyRefills
            Kirigami.FormData.label: "Notifications:"
            text: "When a used-up limit refills"
        }
        QQC2.CheckBox {
            id: showBestPick
            Kirigami.FormData.label: "Best pick:"
            text: "Provider to use right now (most room that runs out soonest)"
        }
        QQC2.CheckBox {
            id: showPaceMarker
            Kirigami.FormData.label: "Pace marker:"
            text: "Line where even pacing sits on bars with a reset, plus an under/over-pace hint"
        }
        QQC2.Button {
            Kirigami.FormData.label: "Account names:"
            text: "Clear all account names"
            // No cfg_accountNames on purpose: the page would capture the value when the dialog
            // opens and Apply writes every declared cfg_ value, clobbering a name saved on the
            // card while this dialog was open. Write the live configuration instead, so Apply
            // never touches this key. Names are set on the card itself (click the account label
            // next to a provider); emails never have to be typed here.
            enabled: Object.keys(Names.parse(Plasmoid.configuration.accountNames)).length > 0
            onClicked: Plasmoid.configuration.accountNames = "{}"
        }
        QQC2.ComboBox {
            id: bgMode
            Kirigami.FormData.label: "Background:"
            textRole: "text"
            valueRole: "value"
            model: [{text: "System theme", value: "system"}, {text: "Pure black", value: "black"}, {text: "Custom color", value: "custom"}]
            currentIndex: Math.max(0, indexOfValue(root.cfg_background))
            onActivated: root.cfg_background = currentValue
        }
        KQuickControls.ColorButton {
            id: customColor
            visible: root.cfg_background === "custom"
            Kirigami.FormData.label: "Custom color:"
            showAlphaChannel: false
        }
    }
}