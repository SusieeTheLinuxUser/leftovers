import QtQuick
import QtQuick.Effects
import QtQuick.Layouts
import org.kde.plasma.plasmoid
import org.kde.plasma.core as PlasmaCore
import org.kde.plasma.components as PlasmaComponents
import org.kde.plasma.plasma5support as P5Support
import org.kde.kirigami as Kirigami
import org.kde.notification
import "order.js" as Order
import "bestpick.js" as BestPick
import "names.js" as Names
import "pace.js" as Pace

PlasmoidItem {
    id: root
    property var providers: []
    property real now: Date.now()
    readonly property string helper: decodeURIComponent(Qt.resolvedUrl("../bin/leftovers").toString().replace("file://", ""))
    readonly property var hidden: {
        const out = []
        for (const p of (Plasmoid.configuration.hiddenProviders || [])) {
            const name = p === "Grok" ? "Grok Build" : p
            if (!out.includes(name)) out.push(name)
        }
        return out
    }
    // "|| exit" forces a shell: run directly, a binary for another CPU fails silently and never reports back.
    // Single-quote for the shell `|| exit` forces, and escape any quote already in the string.
    // A saved provider name or an install path with a quote would otherwise break out of the command.
    function shellQuote(s) {
        return `'${String(s).replace(/'/g, "'\\''")}'`
    }
    readonly property string command: shellQuote(helper) + (hidden.length > 0 ? ` --skip ${shellQuote(hidden.join(","))}` : "") + " || exit"
    readonly property var tints: ({ Claude: "#d97757", Antigravity: "#4c8bf5", OpenRouter: "#8b8ff8", Mistral: "#ff7000", OpenCode: "#34d399", fx: "#f472b6", Kiro: "#a855f7", Nous: "#facc15" })
    // Light themes: the pale tints, darkened by hand so a part-filled bar stands out from its grey track.
    readonly property var lightTints: ({ Nous: "#a16207", OpenCode: "#047857" })
    // QML hands JSON arrays back as list types without flatMap, hence allLimits() in bestpick.js.
    // A reset that already passed means the numbers are stale until the next fetch: count it as unused, like Bar.
    readonly property var all: BestPick.allLimits(providers, now)
    // The panel shows whichever limit is closest to running out. `extra` ones (a single model's bucket,
    // like a launch promo) leave the other models usable, so they don't count; neither does a limit whose
    // `used` is not a number (no measurement, e.g. an unknown budget: 100 - null would read as 100%), nor a
    // `stale` row (the session-log fallback, not this fetch).
    readonly property var lowest: BestPick.lowest(all)
    readonly property real lowestLeft: lowest ? Math.max(0, 100 - lowest.used) : 0
    // The pace marker on the panel's own bar (pace.js); null when the picked limit has no window.
    readonly property var panelMarker: lowest ? Pace.marker(lowest.resets, lowest.window, now / 1000) : null
    // Two-tone like Bar.qml's: the core follows the theme's text color, the outline is the opposite
    // tone, so the line stays visible over both the fill and the track.
    readonly property color panelMarkerColor: Kirigami.ColorUtils.brightnessForColor(Kirigami.Theme.textColor) === Kirigami.ColorUtils.Light ? "#ffffff" : "#000000"
    readonly property color panelMarkerOutline: Kirigami.ColorUtils.brightnessForColor(Kirigami.Theme.textColor) === Kirigami.ColorUtils.Light ? "#000000" : "#ffffff"
    // The provider with the most room right now (ranking rules in bestpick.js); null when nothing can be
    // ranked. A failed refresh keeps the last good rows on screen (with the ⚠ line), but they are not
    // fresh enough to recommend, so the line hides while `failure` is set.
    readonly property var best: failure === "" ? BestPick.pick(providers, now / 1000) : null
    // The line names the winning account by its position in the provider's section (emails stay
    // blurred), or by its custom name when it has one. Match the row by identity (its index in
    // `providers`), not by account string: two rows can share an email or have none.
    function bestPickText() {
        if (!best) return ""
        const g = groups.find(g => g.name === best.provider)
        const n = g ? g.accounts.length : 1
        const row = best.index < providers.length ? providers[best.index] : null
        const k = g && row ? g.accounts.indexOf(row) + 1 : 0
        const who = Names.bestPickLabel(accountNames, best, k, n)
        const when = best.resets && best.resets > now / 1000 ? ` · resets in ${BestPick.fmt(best.resets - now / 1000)}` : ""
        return `Best pick: ${who} · ${Math.round(Math.max(0, 100 - best.used))}% left on ${best.name}${when}`
    }
    // Custom account names (names.js): {"provider|account": "Name"}, local config only.
    readonly property var accountNames: Names.parse(Plasmoid.configuration.accountNames)
    // One section per provider; extra accounts are flipped through with the arrows.
    readonly property var groups: {
        const out = []
        for (const p of providers) {
            const g = out.find(g => g.name === p.name)
            if (g) g.accounts.push(p)
            else out.push({ name: p.name, accounts: [p] })
        }
        const rank = Order.sorted(out.map(g => g.name), Plasmoid.configuration.providerOrder || [])
        return out.sort((a, b) => rank.indexOf(a.name) - rank.indexOf(b.name))
    }
    // Card background: "system" follows the theme; black and custom need their own readable text colors.
    readonly property string bgMode: Plasmoid.configuration.background
    readonly property color bg: bgMode === "black" ? "black" : bgMode === "custom" ? Plasmoid.configuration.customBackground
        : Kirigami.Theme.backgroundColor
    readonly property bool custom: bgMode !== "system"
    function lum(c) {  // WCAG relative luminance
        const f = v => v <= 0.03928 ? v / 12.92 : Math.pow((v + 0.055) / 1.055, 2.4)
        return 0.2126 * f(c.r) + 0.7152 * f(c.g) + 0.0722 * f(c.b)
    }
    function contrast(a, b) {
        const x = lum(a), y = lum(b)
        return (Math.max(x, y) + 0.05) / (Math.min(x, y) + 0.05)
    }
    function mix(a, b, t) { return Qt.rgba(a.r + (b.r - a.r) * t, a.g + (b.g - a.g) * t, a.b + (b.b - a.b) * t, 1) }
    // Move c toward the text color until it has min contrast on the card (4.5:1 for text, 3:1 for fills/headings) in black/custom mode; system mode keeps the theme's own.
    function onBg(c, min = 4.5) {
        if (!custom) return c
        if (typeof c === "string") c = Qt.color(c)  // the tint tables hold plain strings
        // Fills (3:1) sit on Bar.qml's track, fg at 15% over the card: they must stand out from that too.
        const track = mix(bg, fg, 0.15)
        const ok = x => contrast(x, bg) >= min && (min >= 4.5 || contrast(x, track) >= min)
        let t = 0
        while (t < 1 && !ok(mix(c, fg, t))) t += 0.1
        return mix(c, fg, t)
    }
    readonly property color fg: !custom ? Kirigami.Theme.textColor
        : contrast(bg, Qt.rgba(1, 1, 1, 1)) >= contrast(bg, Qt.rgba(0, 0, 0, 1)) ? Qt.rgba(1, 1, 1, 1) : Qt.rgba(0, 0, 0, 1)
    readonly property color dim: {  // fg faded as far as it still keeps 4.5:1 on the card
        if (!custom) return Kirigami.Theme.disabledTextColor
        let t = 0.6
        while (t < 1 && contrast(mix(bg, fg, t), bg) < 4.5) t += 0.1
        return mix(bg, fg, t)
    }
    readonly property color negative: onBg(Kirigami.Theme.negativeTextColor)
    readonly property color neutral: onBg(Kirigami.Theme.neutralTextColor)
    readonly property color negativeFill: onBg(Kirigami.Theme.negativeTextColor, 3)
    property string failure: ""  // the helper didn't run or printed no JSON
    property real lastGood: 0  // Date.now() of the last successful parse
    property bool reveal: false  // emails stay blurred until clicked
    property var picks: ({})  // provider name -> account index, kept on root so refreshes don't reset it

    // … is only "still loading". After a refresh, nothing to count (no account, or only extra limits) is –.
    // A number from an old read (the refresh failed) gets a "?": it may have changed since.
    function panelLabel() {
        if (lowest) return `${Math.round(lowestLeft)}%${lowest.old || failure ? "?" : ""}`
        if (providers.length === 0 && !failure && lastGood === 0) return "…"
        return "–"
    }
    function tint(name, min) {  // min: contrast to keep on the card (4.5 text, 3 fills); unset = drawn on the panel
        const bg = min ? root.bg : Kirigami.Theme.backgroundColor
        const color = name === "Codex" ? (min ? root.fg : Kirigami.Theme.textColor)
            : name === "Grok Build" ? (min ? root.dim : Kirigami.Theme.disabledTextColor)
            : tints[name] || Kirigami.Theme.highlightColor
        const out = tints[name] && Kirigami.ColorUtils.brightnessForColor(bg) === Kirigami.ColorUtils.Light
            ? lightTints[name] || Qt.darker(color, 1.35) : color
        return min ? onBg(out, min) : out
    }
    property real lastFetch: 0  // Date.now() of the last refresh started
    function fetch() {
        lastFetch = Date.now()
        exec.connectSource(command)
    }

    // "provider|account|limit" -> % used at the last fetch. Starts empty, so the first load never notifies;
    // keys are kept when a provider drops out for a fetch, so its refill still counts when it comes back.
    property var lastUsed: ({})
    // A limit that was (nearly) used up and is now at most half used refilled: say so once.
    // The scan is BestPick.refills (tested there); `stale` rows (the Codex session-log fallback) are
    // skipped in it, so they can never fire a "refilled" notification.
    function notifyRefills() {
        const r = BestPick.refills(providers, lastUsed, Date.now() / 1000)
        if (Plasmoid.configuration.notifyRefills)
            for (const n of r.notify)
                refill.createObject(root, { title: `${n.provider} is back!`, text: `${n.name} refilled` }).sendEvent()
        lastUsed = r.lastUsed
    }
    Component {
        id: refill
        Notification {
            componentName: "plasma_workspace"  // Plasma's own generic event: no notifyrc to ship
            eventId: "notification"
            iconName: "office-chart-bar"
            autoDelete: true  // freed once shown, so refills don't pile up objects
        }
    }

    Component.onCompleted: {
        const raw = Plasmoid.configuration.hiddenProviders || []
        if (raw.includes("Grok"))
            Plasmoid.configuration.hiddenProviders = hidden
    }

    onCommandChanged: {
        // Configure… changed the hidden list: drop those providers right away and re-fetch.
        const shown = []
        for (const p of providers)
            if (!hidden.includes(p.name))
                shown.push(p)
        providers = shown
        fetch()
    }

    Plasmoid.backgroundHints: PlasmaCore.Types.NoBackground  // on the desktop the card itself is the background
    toolTipMainText: "Leftovers"
    toolTipSubText: failure || all.map(l => {
        const nm = Names.lookup(accountNames, l.provider, l.account)
        const pc = Plasmoid.configuration.showPaceMarker ? Pace.state(l.used, l.resets, l.window, now / 1000) : null
        const hint = pc === "under" ? " (under pace)" : pc === "over" ? " (over pace)" : ""
        // leftText: a nonnumeric `used` (an unknown budget) reads as "unknown", never "100% left"
        return `${l.provider}${nm ? ` ${nm}` : ""}${root.reveal && l.account ? ` (${l.account})` : ""} ${l.name}: ${BestPick.leftText(l)}${hint}`
    }).join("\n")

    P5Support.DataSource {
        id: exec
        engine: "executable"
        onNewData: (source, data) => {
            disconnectSource(source)
            if (source !== root.command) return  // a fetch from before Configure… changed the hidden list
            try {
                root.providers = JSON.parse(data.stdout).providers
                root.failure = ""
                root.lastGood = Date.now()
                root.notifyRefills()
            } catch (e) {
                // 126/127: the shell couldn't run the binary — missing (a source install that
                // skipped `install -Dm755`), or built for another CPU.
                root.failure = [126, 127].includes(data["exit code"])
                    ? `Leftovers' helper can't run at ${root.helper} (missing, or built for another CPU). Build it from source: github.com/SusieeTheLinuxUser/leftovers`
                    : `Leftovers' helper failed: ${data.stderr.trim() || "no output"}`
                console.warn("leftovers:", data.stderr)
            }
        }
    }

    // Every 30 s: move the countdowns on, and refresh when one is due: every 5 min, sooner when offline or
    // when a rate-limited account may be asked again.
    Timer {
        interval: 30 * 1000
        running: true
        repeat: true
        triggeredOnStart: true
        onTriggered: {
            root.now = Date.now()
            if (BestPick.refreshDue(root.now, root.lastFetch, (BestPick.offline(root.providers) ? 1 : 5) * 60 * 1000 - 1000, root.providers))  // 1 s early, or a tick that fires a hair too soon costs 30 s
                root.fetch()
        }
    }

    compactRepresentation: MouseArea {
        Layout.minimumWidth: compactLabel.implicitWidth + Kirigami.Units.smallSpacing * 2
        onClicked: root.expanded = !root.expanded
        PlasmaComponents.Label {
            id: compactLabel
            anchors.centerIn: parent
            text: root.panelLabel()
            color: root.lowest ? root.tint(root.lowest.provider) : Kirigami.Theme.textColor
            font.weight: Font.DemiBold
        }
        Rectangle {
            visible: !!root.lowest
            anchors { top: compactLabel.bottom; left: compactLabel.left; right: compactLabel.right }
            height: 2
            radius: 1
            color: Qt.rgba(Kirigami.Theme.textColor.r, Kirigami.Theme.textColor.g, Kirigami.Theme.textColor.b, 0.12)
            Rectangle {
                width: parent.width * root.lowestLeft / 100
                height: parent.height
                radius: parent.radius
                color: root.lowest ? root.tint(root.lowest.provider) : Kirigami.Theme.highlightColor
            }
            // the pace marker on the panel bar, same scale as the fill (pace.js): 2px core + 1px outline
            Rectangle {
                visible: Plasmoid.configuration.showPaceMarker && root.panelMarker !== null
                x: Math.max(0, Math.min(parent.width - width, parent.width * root.panelMarker - width / 2))
                width: 4
                height: parent.height
                radius: 1
                color: root.panelMarkerOutline
                Rectangle {
                    anchors.centerIn: parent
                    width: 2
                    height: parent.height
                    radius: 1
                    color: root.panelMarkerColor
                }
            }
        }
    }

    fullRepresentation: Item {
        id: card
        // Hug the content: a bigger desktop box would otherwise just be empty background.
        readonly property real pad: Kirigami.Units.largeSpacing * 1.5
        readonly property real fitHeight: content.implicitHeight + pad * 2
        Layout.preferredWidth: Kirigami.Units.gridUnit * 17
        Layout.preferredHeight: fitHeight
        Layout.minimumHeight: fitHeight
        Layout.maximumHeight: fitHeight
        // ponytail: the desktop container only enforces these hints when they push its size out of range,
        // so it never shrinks after the content does, and the frame/click area drift off the card. Resize it
        // by hand; this reaches into Plasma's private container, so revisit if a Plasma update breaks it.
        function fitContainer() {
            const c = root.parent
            if (!onDesktop || !c || c.height === fitHeight) return
            c.height = fitHeight
            // positionItem() would snap the height to the 16px grid, so just keep the card on screen.
            c.y = Math.max(0, Math.min(c.y, c.layout.height - fitHeight))
        }
        onFitHeightChanged: fitContainer()

        // On the desktop, a card pushed against a screen edge grows into the leftover gap and squares
        // the corners there, so a corner placement fills the corner. The content moves with the
        // stretched edges, so no blank strip is left on any side. -1 = not near that edge.
        property var gaps: [-1, -1, -1, -1]  // left, top, right, bottom
        readonly property bool onDesktop: Plasmoid.formFactor === PlasmaCore.Types.Planar
        function gap(i) { return Math.max(0, gaps[i]) }
        function square(i, j) { return gaps[i] >= 0 || gaps[j] >= 0 ? 0 : 10 }
        // Where the drawn card starts: up at the top edge, else down by the bottom gap (0 when not near it).
        readonly property real shift: gaps[1] >= 0 ? -gaps[1] : gap(3)
        // ponytail: polled since an applet can't easily watch its container being dragged; settles within 1s.
        Timer {
            interval: 1000
            running: card.onDesktop && card.visible
            repeat: true
            triggeredOnStart: true
            onTriggered: {
                card.fitContainer()  // also catches the saved size Plasma restores after load
                const a = Plasmoid.containment.availableScreenRect, p = card.mapToItem(null, 0, 0)
                const snap = d => d >= 0 && d < Kirigami.Units.gridUnit * 2 ? d : -1
                const g = [snap(p.x - a.x), snap(p.y - a.y), snap(a.x + a.width - p.x - card.width),
                           snap(a.y + a.height - p.y - card.fitHeight)]
                if (g.join() !== card.gaps.join()) card.gaps = g
            }
        }
        Rectangle {
            x: -card.gap(0)
            y: card.shift
            width: card.width + card.gap(0) + card.gap(2)
            height: card.fitHeight + (card.gaps[1] >= 0 && card.gaps[3] >= 0 ? card.gap(1) + card.gap(3) : 0)  // both: spans them
            color: root.bg
            topLeftRadius: card.square(0, 1)
            topRightRadius: card.square(2, 1)
            bottomLeftRadius: card.square(0, 3)
            bottomRightRadius: card.square(2, 3)
        }

        ColumnLayout {
            id: content
            anchors { top: parent.top; left: parent.left; right: parent.right }
            anchors.topMargin: card.pad + card.shift
            anchors.leftMargin: card.pad - card.gap(0)
            anchors.rightMargin: card.pad - card.gap(2)
            spacing: Kirigami.Units.largeSpacing

            RowLayout {
                visible: !!root.best && Plasmoid.configuration.showBestPick
                Layout.fillWidth: true
                spacing: Kirigami.Units.smallSpacing
                Rectangle {
                    Layout.alignment: Qt.AlignTop
                    Layout.topMargin: (bestPickLine.contentHeight / Math.max(1, bestPickLine.lineCount) - 6) / 2  // centred on the first line
                    implicitWidth: 6
                    implicitHeight: 6
                    radius: 3
                    color: root.best ? root.tint(root.best.provider, 3) : root.fg
                }
                Text {
                    id: bestPickLine
                    Layout.fillWidth: true
                    wrapMode: Text.Wrap  // a long line wraps instead of cutting "resets in …"
                    text: root.bestPickText()
                    color: root.fg
                    font.weight: Font.DemiBold
                }
            }

            Text {
                visible: root.failure !== "" && root.providers.length > 0
                text: `⚠ last refresh failed · last good one at ${new Date(root.lastGood).toLocaleTimeString(Qt.locale(), Locale.ShortFormat)}`
                color: root.neutral
                font: Kirigami.Theme.smallFont
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }

            // A refresh makes new rows, which would throw away a name being typed: hold the old ones until it is saved.
            Binding {
                target: cards
                property: "model"
                value: root.groups
                when: cards.editor === null
                restoreMode: Binding.RestoreNone
            }
            // A moment later, or the click that closed the field would land on a row that is already gone.
            Timer {
                id: release
                interval: 300
                onTriggered: cards.editor = null
            }
            Repeater {
                id: cards
                property var editor: null  // the row whose name field is open
                delegate: ColumnLayout {
                    id: provider
                    required property var modelData
                    required property int index
                    readonly property var group: modelData
                    readonly property int count: group.accounts.length
                    readonly property int pick: (root.picks[group.name] || 0) % count
                    readonly property var account: group.accounts[pick]
                    readonly property color tint: root.tint(group.name, 4.5)  // heading text
                    readonly property color fill: root.tint(group.name, 3)  // dot and bar fill
                    // Custom name of the shown account ("" when none); rows without an account string can't be named.
                    readonly property string acctName: Names.lookup(root.accountNames, group.name, account.account)
                    property bool editing: false  // the inline name field is open
                    onAccountChanged: editing = false  // flipped to another account: close it
                    onEditingChanged: {
                        if (editing) {
                            release.stop()
                            cards.editor = provider
                        } else if (cards.editor === provider) {
                            release.restart()
                        }
                    }
                    function flip(step) {
                        if (editing)
                            commitName(nameField.text)
                        const p = Object.assign({}, root.picks)
                        p[group.name] = (pick + step + count) % count
                        root.picks = p
                    }
                    // Enter (or losing focus) saves, an empty text removes the name; Escape cancels.
                    function commitName(t) {
                        if (account.account)
                            Plasmoid.configuration.accountNames = Names.set(Plasmoid.configuration.accountNames, group.name, account.account, t)
                        editing = false
                    }
                    Layout.fillWidth: true
                    spacing: Kirigami.Units.smallSpacing

                    Rectangle {
                        visible: provider.index > 0
                        Layout.fillWidth: true
                        Layout.bottomMargin: Kirigami.Units.smallSpacing
                        implicitHeight: 1
                        color: root.fg
                        opacity: 0.15
                    }
                    RowLayout {
                        spacing: Kirigami.Units.smallSpacing * 1.5
                        Rectangle {
                            implicitWidth: 6
                            implicitHeight: 6
                            radius: 3
                            color: provider.fill
                        }
                        Text {
                            text: provider.group.name
                            color: provider.tint
                            font.weight: Font.DemiBold
                        }
                        Repeater {
                            model: provider.count > 1 ? [-1, 1] : []
                            delegate: Text {
                                required property int modelData
                                text: modelData < 0 ? "‹" : "›"
                                color: arrow.containsMouse ? root.fg : root.dim
                                font.weight: Font.DemiBold
                                font.pointSize: Kirigami.Theme.defaultFont.pointSize * 1.3
                                leftPadding: Kirigami.Units.smallSpacing
                                rightPadding: Kirigami.Units.smallSpacing
                                MouseArea {
                                    id: arrow
                                    anchors.fill: parent
                                    hoverEnabled: true
                                    cursorShape: Qt.PointingHandCursor
                                    onClicked: provider.flip(parent.modelData)
                                }
                            }
                        }
                        Item { Layout.fillWidth: true }
                        // The account's custom name: bounded so a long one elides instead of
                        // overflowing the card (the "k/n" counter below stays visible).
                        Text {
                            id: accountNameLabel
                            visible: !provider.editing && provider.acctName !== ""
                            text: provider.count > 1 ? `${provider.acctName} ·` : provider.acctName
                            color: root.dim
                            font: Kirigami.Theme.smallFont
                            elide: Text.ElideRight
                            Layout.fillWidth: true
                            Layout.maximumWidth: Math.min(implicitWidth, Kirigami.Units.gridUnit * 6)
                            MouseArea {
                                anchors.fill: parent
                                enabled: !!provider.account.account  // no account string -> can't be named
                                cursorShape: Qt.PointingHandCursor
                                onClicked: provider.editing = true
                            }
                        }
                        Text {  // the "k/n" counter of a multi-account provider; click it to rename too
                            visible: !provider.editing && provider.count > 1
                            // The trailing " ·" only when the email follows (unnamed account).
                            text: `${provider.pick + 1}/${provider.count}` + (provider.acctName === "" && provider.account.account ? " ·" : "")
                            color: root.dim
                            font: Kirigami.Theme.smallFont
                            MouseArea {
                                anchors.fill: parent
                                enabled: !!provider.account.account
                                cursorShape: Qt.PointingHandCursor
                                onClicked: provider.editing = true
                            }
                        }
                        PlasmaComponents.TextField {
                            id: nameField
                            visible: provider.editing
                            placeholderText: "Account name (empty = remove)"
                            Layout.preferredWidth: Kirigami.Units.gridUnit * 9
                            Layout.fillWidth: true
                            Layout.maximumWidth: Kirigami.Units.gridUnit * 9
                            onVisibleChanged: if (visible) { text = provider.acctName; forceActiveFocus(); selectAll() }
                            onAccepted: provider.commitName(text)
                            onActiveFocusChanged: if (!activeFocus && provider.editing) provider.commitName(text)
                            // Cancel: the focus-loss commit above then sees editing already false.
                            Keys.onEscapePressed: provider.editing = false
                        }
                        Text {
                            visible: !provider.editing && provider.acctName === ""  // the custom name replaces the email
                            text: provider.account.account
                            color: root.dim
                            font: Kirigami.Theme.smallFont
                            elide: Text.ElideMiddle
                            horizontalAlignment: Text.AlignRight
                            Layout.fillWidth: true
                            Layout.maximumWidth: Math.min(implicitWidth, Kirigami.Units.gridUnit * 9)
                            layer.enabled: !root.reveal && !!provider.account.account
                            layer.effect: MultiEffect { blurEnabled: true; blur: 1; blurMax: 32 }
                            MouseArea {
                                anchors.fill: parent
                                cursorShape: Qt.PointingHandCursor
                                onClicked: root.reveal = !root.reveal
                            }
                        }
                        PlasmaComponents.ToolButton {
                            visible: !!provider.account.account
                            icon.name: "document-edit"
                            Accessible.name: "Name this account"
                            onClicked: provider.editing = true
                        }
                    }
                    Text {
                        visible: !!provider.account.error
                        text: BestPick.cachedNote(provider.account, root.now / 1000)
                        color: root.dim
                        font: Kirigami.Theme.smallFont
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                    Text {  // the session-log fallback: numbers from the last CLI run, not this refresh
                        visible: !!provider.account.stale
                        text: "from the last CLI run · not this refresh"
                        color: root.dim
                        font: Kirigami.Theme.smallFont
                        wrapMode: Text.Wrap
                        Layout.fillWidth: true
                    }
                    Repeater {
                        model: provider.account.limits
                        delegate: Bar {
                            required property var modelData
                            required property int index
                            Layout.fillWidth: true
                            label: modelData.name
                            used: modelData.used
                            resets: modelData.resets
                            tint: provider.fill
                            tickets: index === 0 ? BestPick.ticketsText(provider.account, root.failure) : ""  // once per account
                            value: modelData.value || ""
                            warnLeft: Plasmoid.configuration.warnLeft
                            fg: root.fg
                            dim: root.dim
                            negative: root.negative
                            negativeFill: root.negativeFill
                            now: root.now
                            showMarker: Plasmoid.configuration.showPaceMarker
                            marker: Pace.marker(modelData.resets, modelData.window, root.now / 1000)
                            pace: Pace.state(modelData.used, modelData.resets, modelData.window, root.now / 1000) || ""
                        }
                    }
                }
            }
            Text {
                visible: root.providers.length === 0
                text: root.failure ? root.failure
                     : root.lastGood === 0 ? "Checking…"
                     : root.hidden.length >= 10 ? "All providers are hidden. Right-click → Configure Leftovers… to show some."
                     : root.hidden.length > 0 ? "Nothing to show. Some providers are hidden. Right-click → Configure Leftovers… to show them, or log in to a shown provider."
                     : "Log in to claude, codex, Grok Build, T3 Code's Antigravity, opencode, Mistral Vibe, fx, Kiro or Hermes (Nous), or set OPENROUTER_API_KEY, and they'll show up here."
                color: root.dim
                wrapMode: Text.Wrap
                Layout.fillWidth: true
            }
        }
    }
}
