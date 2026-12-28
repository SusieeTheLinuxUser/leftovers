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

        // a reset that already passed counts as unused (0 used) for the tightest-limit pick, but it
        // scores 0 (there is no future reset to divide by), so a resetting limit with room wins
        eq(BestPick.pick([
            p("A", [l("Weekly", 95, now - 10)]),
            p("B", [l("Monthly", 60, now + 900)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 60, resets: now + 900 }, "passed reset scores 0: resetting limit with room wins")
        eq(BestPick.pick([p("A", [l("Weekly", 95, now - 10)])], now),
           { provider: "A", account: "A@x", index: 0, name: "Weekly", used: 0, resets: null }, "passed reset alone still wins as 0 used")
        eq(BestPick.pick([
            p("Claude", [l("Session", 0, now - 10), l("Weekly", 0, now + 3600)]),
            p("Codex", [l("Weekly", 40, now + 3600)]),
        ], now), { provider: "Claude", account: "Claude@x", index: 0, name: "Weekly", used: 0, resets: now + 3600 }, "passed Session does not hide Weekly from best pick")

        // "use it or lose it": with at least 10% left, the highest burn rate (% left ÷ hours to
        // reset) wins — even against a provider with more room resetting much later
        eq(BestPick.pick([
            p("A", [l("Weekly", 50, now + 3600)]),        // 50 left, resets in 1h -> score 50
            p("B", [l("Monthly", 20, now + 10 * 86400)]), // 80 left, resets in 240h -> score ~0.33
        ], now), { provider: "A", account: "A@x", index: 0, name: "Weekly", used: 50, resets: now + 3600 }, "soon reset with room beats later reset with more room")
        // exactly 10% left still counts as room
        eq(BestPick.pick([
            p("A", [l("Weekly", 90, now + 3600)]),   // 10 left in 1h -> score 10
            p("B", [l("Monthly", 50, now + 86400)]), // 50 left in 24h -> score ~2.08
        ], now), { provider: "A", account: "A@x", index: 0, name: "Weekly", used: 90, resets: now + 3600 }, "exactly 10% left is room")
        // under 10% left is no real room: skipped even with a huge burn rate
        eq(BestPick.pick([
            p("A", [l("Weekly", 91, now + 60)]),     // 9 left in 1 min -> score 540, but no room
            p("B", [l("Monthly", 50, now + 86400)]), // 50 left in 24h -> score ~2.08
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 50, resets: now + 86400 }, "under 10% left is skipped")
        // credits (no reset) score 0: a resetting limit with room beats them, and between credits
        // only, today's rule picks (lowest used)
        eq(BestPick.pick([
            p("A", [l("Credits", 60, null)]),
            p("B", [l("Monthly", 50, now + 86400)]),
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 50, resets: now + 86400 }, "resetting limit with room beats credits")
        eq(BestPick.pick([
            p("A", [l("Credits", 60, null)]),
            p("B", [l("Credits", 80, null)]),
        ], now), { provider: "A", account: "A@x", index: 0, name: "Credits", used: 60, resets: null }, "credits only: lowest used wins")
        // score ties go to the sooner reset
        eq(BestPick.pick([
            p("A", [l("Weekly", 60, now + 7200)]),  // 40 left in 2h -> score 20
            p("B", [l("Monthly", 80, now + 3600)]), // 20 left in 1h -> score 20
        ], now), { provider: "B", account: "B@x", index: 1, name: "Monthly", used: 80, resets: now + 3600 }, "score tie -> sooner reset")
        // the duration label for the best-pick line
        eq(BestPick.fmt(2 * 86400 + 3 * 3600), "2d 3h", "fmt days+hours")
        eq(BestPick.fmt(5 * 3600 + 12 * 60), "5h 12m", "fmt hours+minutes")
        eq(BestPick.fmt(12 * 60), "12m", "fmt minutes")
        eq(BestPick.fmt(30), "1m", "fmt under a minute rounds up to 1m")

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

        // stale rows (the Codex session-log fallback) reach the panel list but are never picked
        const allS = BestPick.allLimits([p("Codex", [l("Weekly", 40, null)], { stale: true }), p("B", [l("Monthly", 60, null)])], now * 1000)
        eq(allS.map(x => !!x.stale), [true, false], "allLimits carries the stale flag")
        eq(BestPick.lowest(allS), allS[1], "panel pick skips stale rows")
        eq(BestPick.lowest(BestPick.allLimits([p("Codex", [l("Weekly", 40, null)], { stale: true })], now * 1000)), null, "only stale rows -> no panel row")

        // the tooltip's left text: a null used is "unknown", never "100% left" (100 - null = 100)
        eq(BestPick.leftText(l("Weekly", null, null)), "unknown", "null used -> unknown")
        eq(BestPick.leftText(l("Vibe", null, null, { value: "no budget" })), "no budget", "a value label wins over unknown")
        eq(BestPick.leftText(l("Weekly", 97, null)), "3% left", "numeric used -> % left")
        eq(BestPick.leftText(l("Credits", 42, null, { value: "$3.00 left" })), "$3.00 left", "a value label wins")

        // money bars keep their "€28.95/€255" until the reset passes: then it's last period's spend
        const allV = BestPick.allLimits([p("M", [l("API", 30, now - 10, { value: "€28.95/€255" }), l("Vibe", 30, now + 900, { value: "€1/€255" }), l("Old", null, now - 10, { value: "no budget" })])], now * 1000)
        eq(allV.map(x => BestPick.leftText(x)), ["100% left", "€1/€255", "no budget"], "a passed reset drops the old value label")

        // old numbers say so in the tooltip, in the panel (a "?" after the %) and on the 🎟 count
        const limited = { error: "HTTP Error 429: Too Many Requests", fetched: now - 2100 }
        const allO = BestPick.allLimits([p("Claude", [l("Weekly", 46, null)], limited), p("B", [l("Monthly", 10, null)]), p("Codex", [l("Weekly", 4, null)], { stale: true })], now * 1000)
        eq(allO.map(x => BestPick.leftText(x)), ["54% left, 35m old", "90% left", "96% left, old"], "the tooltip says how old a number is")
        eq(BestPick.lowest(allO).old, "35m old", "the panel knows its number is old")
        eq([{ tickets: 2 }, { tickets: 2, error: "x" }, { tickets: 1, stale: true }, { tickets: 0, error: "x" }, {}].map(x => BestPick.ticketsText(x)),
           ["🎟 2", "🎟 2?", "🎟 1?", "", ""], "tickets from an old read get a ?")
        eq(BestPick.ticketsText({ tickets: 1 }, "no output"), "🎟 1?", "all rows are old when the whole refresh failed")

        // how old the cached numbers under an error are; entries from before `fetched` say it without an age
        const note = (extra, limits) => BestPick.cachedNote(p("Claude", limits || [l("Weekly", 40, null)], extra), now)
        eq(note({ error: "HTTP Error 429", fetched: now - 2100 }), "last known numbers, 35m old · HTTP Error 429", "cached note with its age")
        eq(note({ error: "HTTP Error 429", fetched: now - 90000 }), "last known numbers, 1d 1h old · HTTP Error 429", "cached note a day old")
        eq(note({ error: "HTTP Error 429", fetched: now + 5 }), "last known numbers, 1m old · HTTP Error 429", "a clock set back never gives a negative age")
        eq(note({ error: "HTTP Error 429" }), "last known numbers · HTTP Error 429", "cached note without an age")
        eq(note({ error: "no active plan", fetched: now - 2100 }, []), "no active plan", "no numbers -> just the error")

        // the refresh runs off the wall clock, so one that came due while the PC slept runs on waking
        const every = 5 * 60 * 1000
        eq(BestPick.refreshDue(1000, 0, every, []), false, "not due yet")
        eq(BestPick.refreshDue(every, 0, every, []), true, "due after the interval")
        eq(BestPick.refreshDue(8 * 3600 * 1000, 1000, every, []), true, "due after a night asleep")
        eq(BestPick.refreshDue(1000, 5000, every, []), true, "the clock was set back: refresh instead of waiting")
        // a rate-limited account says when it may be asked again: refresh then, once
        const held = [p("B", []), p("Claude", [], { error: "HTTP Error 429: Too Many Requests", next_ask: 100 })]
        eq(BestPick.refreshDue(99000, 0, every, held), false, "still too early to ask again")
        eq(BestPick.refreshDue(100000, 0, every, held), true, "due when the account may be asked again")
        eq(BestPick.refreshDue(130000, 100000, every, held), false, "that refresh happened: back to the interval")

        // no network at all: every row failed or is the session-log fallback, and one says it couldn't connect
        const down = { error: "couldn't connect" }
        eq(BestPick.offline([p("A", [], down), p("Codex", [l("Weekly", 4, null)], { stale: true }), p("B", [], { error: "updates after next hermes use" })]), true, "offline")
        eq(BestPick.offline([p("A", [], down), p("B", [l("Weekly", 4, null)])]), false, "one provider answered: online")
        eq(BestPick.offline([p("A", [], { error: "HTTP Error 429: Too Many Requests" })]), false, "rate limited is not offline")
        eq(BestPick.offline([p("A", [], down), ...held.slice(1)]), false, "a 429 is an answer: don't retry it every minute")
        eq(BestPick.offline([p("A", [], down), p("Claude", [], { error: "HTTP Error 429: Too Many Requests", next_ask: 100, reused: true })]), true, "a 429 from before is no sign of a network")
        eq(BestPick.offline([p("A", [], down), p("Claude", [l("Weekly", 4, null)], { reused: true })]), true, "nor is a read from before a quick reboot")
        eq(BestPick.offline([]), false, "no providers is not offline")
        eq(BestPick.offline([p("A", [], { error: "timed out" }), p("B", [], { error: "timed out" })]), true, "all timeouts are offline")
        eq(BestPick.offline([p("Grok Build", [], { error: "nothing used yet this week, or no active plan" }), p("A", [], down)]), false, "a live Grok answer is not offline")
        eq(BestPick.offline([p("Codex", [l("Weekly", 4, null)], { stale: true })]), false, "Codex fallback after a 429 is not offline")
        eq(BestPick.offline([p("A", [], down), p("Codex", [l("Weekly", 4, null)], { stale: true, answered: true })]), false, "a fallback after an HTTP reply blocks a quick retry")
        eq(BestPick.offline([p("Codex", [l("Weekly", 4, null)], { stale: true, offline: true })]), true, "Codex fallback after a connect failure is offline")
        eq(BestPick.offline([p("A", [], down), p("B", [], { error: "unexpected value in the reply" })]), true, "a damaged local login is not a live answer")
        eq(BestPick.offline([p("A", [], down), p("Codex", [], { error: "missing or invalid access_token in saved login" })]), true, "a missing login field is not a live answer")

        // the refill scan (main.qml's notifyRefills calls this): a stale row can never fire "refilled"
        const R = (providers, last) => BestPick.refills(providers, last, now)
        const key = "Codex|Codex@x|Weekly"
        const staleR = R([p("Codex", [l("Weekly", 40, null)], { stale: true })], { [key]: 97 })
        eq(staleR.notify, [], "stale row does not notify")
        eq(staleR.lastUsed[key], 97, "stale row keeps the stored reading")
        const fresh = R([p("Codex", [l("Weekly", 40, null)])], { [key]: 97 })
        eq(fresh.notify, [{ provider: "Codex", name: "Weekly" }], "97 -> 40 refills once")
        eq(fresh.lastUsed[key], 40, "the new reading is stored")
        const errR = R([p("Codex", [l("Weekly", 40, null)], { error: "HTTP Error 429: Too Many Requests" })], { [key]: 97 })
        eq(errR.notify, [], "error row without a passed reset does not notify")
        eq(errR.lastUsed[key], 97, "error row keeps the stored reading")
        const errReset = R([p("Codex", [l("Weekly", 97, now - 10)], { error: "rate limited" })], { [key]: 97 })
        eq(errReset.notify, [{ provider: "Codex", name: "Weekly" }], "error row with a passed reset notifies")
        eq(errReset.lastUsed[key], 0, "a passed reset stores 0")
        eq(R([], { [key]: 97 }).lastUsed[key], 97, "a missing provider keeps its keys")
        const dupR = R([p("Codex", [l("Weekly", 98, null)]), p("Codex", [l("Weekly", 20, null)])], { [key]: 97 })
        eq(dupR.notify, [{ provider: "Codex", name: "Weekly" }], "duplicate keys notify once")
        eq(dupR.lastUsed[key], 20, "duplicate rows keep the lowest reading")
        const dupErr = R([
            p("Codex", [l("Weekly", 97, now - 10)], { error: "rate limited" }),
            p("Codex", [l("Weekly", 97, now + 86400)]),
        ], { [key]: 97 })
        eq(dupErr.notify, [], "a fresh sibling still at 97 blocks the error row's passed-reset refill")
        eq(dupErr.lastUsed[key], 97, "the fresh sibling's reading is stored")
        const orgA = Object.assign(p("Claude", [l("Weekly", 97, now - 10)], { error: "rate limited" }), { who: "org-a" })
        const orgB = Object.assign(p("Claude", [l("Weekly", 97, now + 86400)]), { who: "org-b" })
        const orgR = R([orgA, orgB], { "Claude|org-a|Weekly": 97, "Claude|org-b|Weekly": 97 })
        eq(orgR.notify, [{ provider: "Claude", name: "Weekly" }], "two orgs sharing an email refill separately")
        // a null reading is no measurement: it can't refill (null <= 50 is true in JS) and is not stored
        const nullR = R([p("OpenCode", [l("Weekly", null, null)])], { "OpenCode|OpenCode@x|Weekly": 97 })
        eq(nullR.notify, [], "null used does not notify")
        eq(nullR.lastUsed["OpenCode|OpenCode@x|Weekly"], 97, "null used keeps the stored reading")
        const nullReset = R([p("OpenCode", [l("Weekly", null, now - 10)])], { "OpenCode|OpenCode@x|Weekly": 97 })
        eq(nullReset.notify, [], "null used past its reset does not notify either")
        eq(nullReset.lastUsed["OpenCode|OpenCode@x|Weekly"], 97, "null used past its reset keeps the stored reading")
        // "refilled" is a drop from at least 95 to at most 50: both edges count, one past either doesn't
        eq(R([p("Codex", [l("Weekly", 50, null)])], { [key]: 95 }).notify, [{ provider: "Codex", name: "Weekly" }], "95 -> 50 refills (both edges count)")
        eq(R([p("Codex", [l("Weekly", 51, null)])], { [key]: 95 }).notify, [], "95 -> 51 is not a refill yet")
        eq(R([p("Codex", [l("Weekly", 50, null)])], { [key]: 94 }).notify, [], "94 was never used up: no refill")
        eq(R([p("Codex", [l("Weekly", 50, null)])], { [key]: 95 }).lastUsed[key], 50, "the edge reading is stored")
        // a fresh reading whose reset has already passed (the helper prints it as 0 used) is a refill too
        const passedR = R([p("Codex", [l("Weekly", 97, now - 5)])], { [key]: 97 })
        eq(passedR.notify, [{ provider: "Codex", name: "Weekly" }], "fresh row past its reset refills")
        eq(passedR.lastUsed[key], 0, "a passed reset stores 0 on a fresh row")
        // a row that drops out of one fetch and comes back refilled still notifies (its key was kept)
        const backR = R([p("Other", [l("Weekly", 10, null)])], R([p("Codex", [l("Weekly", 97, null)])], { [key]: 97 }).lastUsed)
        eq(backR.lastUsed[key], 97, "kept across a fetch without the provider")
        eq(R([p("Codex", [l("Weekly", 20, null)])], backR.lastUsed).notify, [{ provider: "Codex", name: "Weekly" }], "and counts when it comes back")
        // the duration label at whole units and at zero
        eq(BestPick.fmt(86400), "1d 0h", "fmt whole day")
        eq(BestPick.fmt(3600), "1h 0m", "fmt whole hour")
        eq(BestPick.fmt(0), "1m", "fmt zero")

        Qt.quit()
    }
}
