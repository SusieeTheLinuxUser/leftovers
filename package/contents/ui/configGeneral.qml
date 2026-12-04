import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.kcmutils as KCM

KCM.SimpleKCM {
    id: root

    property var cfg_hiddenProviders: []
    property var cfg_hiddenProvidersDefault: []
    property alias cfg_warnLeft: warnLeft.value
    property int cfg_warnLeftDefault: 30
    property alias cfg_notifyRefills: notifyRefills.checked
    property bool cfg_notifyRefillsDefault: true

    function isHidden(name) {
        return root.cfg_hiddenProviders.includes(name)
            || (name === "Grok Build" && root.cfg_hiddenProviders.includes("Grok"))
    }

    Kirigami.FormLayout {
        Repeater {
            model: ["Claude", "Codex", "Grok Build", "Antigravity", "OpenRouter", "Mistral", "OpenCode", "fx", "Kiro", "Nous"]
            delegate: QQC2.CheckBox {
                required property string modelData
                required property int index

                text: modelData
                Kirigami.FormData.label: index === 0 ? "Show:" : ""
                checked: !root.isHidden(modelData)
                // New array, never an in-place change: the dialog's Apply button watches for it.
                onToggled: {
                    const drop = p => p !== modelData && !(modelData === "Grok Build" && p === "Grok")
                    root.cfg_hiddenProviders = checked
                        ? root.cfg_hiddenProviders.filter(drop)
                        : root.cfg_hiddenProviders.filter(drop).concat(modelData)
                }
            }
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
    }
}