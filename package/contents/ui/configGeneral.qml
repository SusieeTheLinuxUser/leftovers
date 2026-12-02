import QtQuick
import QtQuick.Controls as QQC2
import org.kde.kirigami as Kirigami
import org.kde.kcmutils as KCM

KCM.SimpleKCM {
    id: root

    property var cfg_hiddenProviders: []
    property var cfg_hiddenProvidersDefault: []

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
    }
}