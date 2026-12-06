import QtQuick
import "../package/contents/ui/bestpick.js" as BestPick

// QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" qml tests/bestpick.qml  (prints PASS or FAIL lines)
QtObject {
    Component.onCompleted: {
        const now = 1000000
        const eq = (got, want, what) => {
            const g = JSON.stringify(got), w = JSON.stringify(want)
            console.log(g === w ? "PASS" : "FAIL", what, g)
        }
        const p = (name, limits, extra) => Object.assign({ name: name, account: name + "@x", limits: limits }, extra || {})
        const l = (name, used, resets, extra) => Object.assign({ name: name, used: used, resets: resets }, extra || {})

        eq(BestPick.pick([], now), null, "no providers -> null")
        eq(BestPick.pick([p("A", [])], now), null, "no limits -> null")
        eq(BestPick.pick([p("A", [l("X", 100, null, { extra: true })])], now), null, "only extra limits -> null")

        // tightest limit wins within a provider, lowest tightest wins across providers; index = row in providers
        eq(BestPick.pick([
            p("A", [l("Weekly", 80, now + 500), l("5h", 40, now + 100)]),
            p("B", [l("Monthly", 60, now + 900)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 900 }, "lowest tightest wins, row index carried")

        eq(BestPick.pick([
            p("A", [l("Weekly", 80, now + 500), l("5h", 90, now + 100)]),
            p("B", [l("Monthly", 95, now + 900)]),
        ], now), { provider: "A", account: "A@x", index: 0, name: "5h", used: 90, resets: now + 100 }, "tightest limit of A is 5h")

        // errored rows show cached numbers: ignored even when they would win
        eq(BestPick.pick([
            p("A", [l("Weekly", 10, null)], { error: "rate limited" }),
            p("B", [l("Monthly", 60, now + 900)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 900 }, "errored provider ignored")

        // a stale row (Codex session-log fallback) is numbers from the last CLI run, not this fetch
        eq(BestPick.pick([
            p("Codex", [l("Weekly", 10, now - 10)], { stale: true }),
            p("B", [l("Monthly", 60, now + 900)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 900 }, "stale provider ignored")
        eq(BestPick.pick([
            p("Codex", [l("Weekly", 10, now + 900)], { stale: true }),
        ], now), null, "only a stale provider -> null")

        // a limit with no numeric usage (OpenCode percent null) is not rankable; numeric 0 still is
        eq(BestPick.pick([
            p("A", [l("Weekly", null, null)]),
            p("B", [l("Monthly", 60, now + 900)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 900 }, "null used ignored")
        eq(BestPick.pick([p("A", [l("Weekly", null, null)])], now), null, "only a null-used limit -> null")
        // the helper keeps a null used null even past its reset, so pick still skips it
        eq(BestPick.pick([
            p("A", [l("5h", null, now - 10)]),
            p("B", [l("Monthly", 60, null)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: null }, "null used with passed reset still skipped")
        eq(BestPick.pick([
            p("A", [l("Weekly", null, null), l("5h", 0, null)]),
            p("B", [l("Monthly", 60, null)]),
        ], now), { provider: "A", account: "A@x", index: 0, name: "5h", used: 0, resets: null }, "numeric zero is a measurement")

        // extra limits don't count toward the tightest
        eq(BestPick.pick([
            p("A", [l("Weekly", 50, null), l("Fable", 99, null, { extra: true })]),
            p("B", [l("Monthly", 60, null)]),
        ], now), { provider: "A", account: "A@x", index: 0, name: "Weekly", used: 50, resets: null }, "extra limit ignored")

        // a reset that already passed counts as unused, like main.qml's `all`
        eq(BestPick.pick([
            p("A", [l("Weekly", 95, now - 10)]),
            p("B", [l("Monthly", 60, now + 900)]),
        ], now), { provider: "A", account: "A@x", index: 0, name: "Weekly", used: 0, resets: now - 10 }, "passed reset counts as 0 used")

        // tie on used -> the one resetting soonest wins; no reset loses to any reset
        eq(BestPick.pick([
            p("A", [l("Weekly", 60, now + 800)]),
            p("B", [l("Monthly", 60, now + 200)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 200 }, "tie -> soonest reset")
        eq(BestPick.pick([
            p("A", [l("Weekly", 60, null)]),
            p("B", [l("Monthly", 60, now + 200)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 200 }, "tie -> reset beats no reset")

        // among a provider's own tied limits the soonest reset is the tightest's
        eq(BestPick.pick([
            p("A", [l("Weekly", 60, now + 800), l("5h", 60, now + 100)]),
        ], now), { provider: "A", account: "A@x", index: 0, name: "5h", used: 60, resets: now + 100 }, "tied limits -> soonest reset")

        // two rows sharing an account string (or none): the winner's own row index is carried
        const dup = (used) => ({ name: "Claude", account: "", limits: [l("Weekly", used, null)] })
        eq(BestPick.pick([dup(80), dup(20)], now),
           { provider: "Claude", account: "", index: 1, name: "Weekly", used: 20, resets: null }, "duplicate account strings -> second row's index")

        // the panel's flat list (allLimits) and pick (lowest): a passed reset counts as unused for a
        // numeric used, but a nonnumeric used (an unknown budget) stays null and is never picked
        const allM = BestPick.allLimits([p("M", [l("Vibe", null, now - 10), l("API", 30, now - 10), l("Plan", 0, null, { extra: true })])], now * 1000)
        eq(allM.map(x => x.used), [null, 0, 0], "passed reset: null used stays null, numeric counts as 0")
        eq(BestPick.lowest(allM), allM[1], "panel pick skips null-used and extra rows")
        eq(BestPick.lowest(BestPick.allLimits([p("M", [l("Vibe", null, now - 10)])], now * 1000)), null, "unknown budget after its reset -> no panel row")
        eq(BestPick.lowest(BestPick.allLimits([p("M", [l("Vibe", null, now + 900)])], now * 1000)), null, "unknown budget before its reset -> no panel row")
        const allZ = BestPick.allLimits([p("M", [l("API", 0, now - 10)])], now * 1000)
        eq(BestPick.lowest(allZ), allZ[0], "numeric zero after a reset stays eligible")

        Qt.quit()
    }
}
