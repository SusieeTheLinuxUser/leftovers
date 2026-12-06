import QtQuick
import "../package/contents/ui/names.js" as Names
import "../package/contents/ui/bestpick.js" as BestPick

// QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" qml tests/names.qml  (prints PASS or FAIL lines)
QtObject {
    Component.onCompleted: {
        const eq = (got, want, what) => {
            const g = JSON.stringify(got), w = JSON.stringify(want)
            console.log(g === w ? "PASS" : "FAIL", what, g)
        }

        // parse: only a JSON object is a name map; anything else is empty
        eq(Names.parse(""), {}, "empty string -> empty map")
        eq(Names.parse("{}"), {}, "empty object")
        eq(Names.parse("not json"), {}, "bad JSON -> empty map")
        eq(Names.parse("[1,2]"), {}, "array -> empty map")
        eq(Names.parse(null), {}, "null -> empty map")
        eq(Names.parse('{"Claude|a@x": "Uni"}'), { "Claude|a@x": "Uni" }, "object kept")

        // lookup: named, unnamed, and rows without an account string can't have a name
        const names = Names.parse('{"Claude|uni@x": "Uni", "Claude|empty@x": "  "}')
        eq(Names.lookup(names, "Claude", "uni@x"), "Uni", "named account")
        eq(Names.lookup(names, "Claude", "work@x"), "", "unnamed account -> empty")
        eq(Names.lookup(names, "Claude", ""), "", "no account string -> empty")
        eq(Names.lookup(names, "Codex", "uni@x"), "", "other provider's key doesn't match")
        eq(Names.lookup(names, "Claude", "empty@x"), "", "blank name counts as unnamed")

        // set: round-trip, overwrite, remove on empty, trim; no account string -> no-op
        let raw = "{}"
        raw = Names.set(raw, "Claude", "uni@x", "Uni")
        eq(raw, '{"Claude|uni@x":"Uni"}', "set a name")
        eq(Names.lookup(Names.parse(raw), "Claude", "uni@x"), "Uni", "round-trip")
        raw = Names.set(raw, "Claude", "uni@x", "  Home  ")
        eq(Names.lookup(Names.parse(raw), "Claude", "uni@x"), "Home", "overwrite trims")
        raw = Names.set(raw, "Claude", "work@x", "Work")
        eq(Names.parse(raw), { "Claude|uni@x": "Home", "Claude|work@x": "Work" }, "second account kept")
        raw = Names.set(raw, "Claude", "uni@x", "")
        eq(Names.parse(raw), { "Claude|work@x": "Work" }, "empty removes the name")
        raw = Names.set(raw, "Claude", "uni@x", "   ")
        eq(Names.parse(raw), { "Claude|work@x": "Work" }, "whitespace-only removes too")
        raw = Names.set(raw, "Claude", "", "Nope")
        eq(Names.parse(raw), { "Claude|work@x": "Work" }, "no account string -> can't be named")
        raw = Names.set("garbage", "Claude", "a@x", "A")
        eq(Names.parse(raw), { "Claude|a@x": "A" }, "bad old value is replaced cleanly")
        // names with the separator characters survive the JSON round-trip
        raw = Names.set("{}", "Claude", "a@x", "a|b = c")
        eq(Names.lookup(Names.parse(raw), "Claude", "a@x"), "a|b = c", "name may contain | and =")

        // best-pick label: a named account shows the name instead of "Provider k/n"
        const best = { provider: "Claude", account: "uni@x", index: 0, name: "Weekly", used: 16, resets: null }
        const two = Names.parse('{"Claude|uni@x": "Uni"}')
        eq(Names.bestPickLabel(two, best, 1, 2), "Uni", "named multi-account best pick shows the name")
        eq(Names.bestPickLabel({}, best, 1, 2), "Claude 1/2", "unnamed multi-account keeps k/n")
        eq(Names.bestPickLabel({}, best, 1, 1), "Claude", "single unnamed account shows just the provider")
        eq(Names.bestPickLabel(two, best, 1, 1), "Uni", "single named account shows the name")
        eq(Names.bestPickLabel(two, { provider: "Claude", account: "", index: 0, name: "Weekly", used: 5, resets: null }, 1, 2), "Claude 1/2",
            "row without account string falls back to k/n even with names stored")

        // header label: name with a small k/n when multi-account, "k/n ·" as before when unnamed
        eq(Names.headerLabel(two, "Claude", "uni@x", 1, 2), "Uni · 1/2", "named multi-account header")
        eq(Names.headerLabel({}, "Claude", "uni@x", 1, 2), "1/2 ·", "unnamed multi-account header unchanged")
        eq(Names.headerLabel(two, "Claude", "uni@x", 1, 1), "Uni", "named single account header")
        eq(Names.headerLabel({}, "Claude", "uni@x", 1, 1), "", "unnamed single account header empty")
        eq(Names.headerLabel(two, "Claude", "", 2, 2), "2/2 ·", "no account string -> counter as today")

        // end to end with the picker: two Claude rows, the winner is the named one
        const now = 1000000
        const l = (name, used, resets) => ({ name: name, used: used, resets: resets })
        const rows = [
            { name: "Claude", account: "work@x", limits: [l("Weekly", 80, now + 500)] },
            { name: "Claude", account: "uni@x", limits: [l("Weekly", 16, now + 900)] },
        ]
        const picked = BestPick.pick(rows, now)
        eq(picked.index, 1, "picker picks the second row")
        eq(Names.bestPickLabel(two, picked, picked.index + 1, 2), "Uni", "best pick line would read: Best pick: Uni")

        Qt.quit()
    }
}
