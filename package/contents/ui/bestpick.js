.pragma library

// The "best pick": which provider to spend right now, "use it or lose it" style — among providers
// with real room, prefer the one whose spare room runs out soonest.
// Per provider the tightest (highest-used) limit is picked first. A row with `error` shows cached
// numbers and one with `stale` is Codex's session-log fallback (numbers from the last CLI run,
// not this fetch); an `extra` limit leaves the rest of its provider usable. A limit whose `used`
// is not a number has no measurement to rank (e.g. OpenCode's percent null — the helper keeps it
// null even past its reset) and is skipped; for numeric usage, a reset that already passed counts
// as unused (0 used), like the helper's refill_passed.
// A candidate needs at least 10% left on its tightest limit. Its score is % left ÷ hours until
// that limit resets — the burn rate (%/hour) that would use the room up exactly by the reset —
// so the highest score is the room that runs out soonest; ties go to the sooner reset. Limits
// with no reset (credits) or an already-passed reset score 0: they win only when no resetting
// candidate qualifies. When nothing has 10% left (or only score-0 candidates do), the old rule
// decides instead: lowest % used wins, ties to the soonest reset (no reset at all = last).
// Returns {provider, account, index, name, used, resets} of the winning limit (index = its
// row in `providers`, so the account label can match by identity even when two rows share an
// email), or null when nothing can be ranked.
function pick(providers, nowSecs) {
    const rows = []  // {provider, account, index, name, used, rn}: rn is the reset used for ranking, Infinity = none
    for (let i = 0; i < providers.length; i++) {
        const p = providers[i]
        if (p.error || p.stale) continue
        let tightest = null
        for (const l of p.limits) {
            if (l.extra) continue
            if (typeof l.used !== "number" || !isFinite(l.used)) continue
            const used = l.resets && l.resets <= nowSecs ? 0 : l.used
            // A reset that already passed counts as unused, but it must not win a used-tie over a
            // limit that still has a future reset: that passed row scores 0 and would knock the
            // provider out of the burn-rate pick until the next fetch.
            const rn = !l.resets || l.resets <= nowSecs ? Infinity : l.resets
            if (!tightest || used > tightest.used || (used === tightest.used && rn < tightest.rn))
                tightest = { name: l.name, used: used, rn: rn }
        }
        if (tightest)
            rows.push({ provider: p.name, account: p.account, index: i, name: tightest.name, used: tightest.used, rn: tightest.rn })
    }
    if (!rows.length) return null
    // "use it or lose it": among limits with at least 10% left, the highest burn rate wins.
    let best = null
    for (const r of rows) {
        if (r.used > 90) continue  // under 10% left: no real room
        const hours = r.rn === Infinity || r.rn <= nowSecs ? 0 : (r.rn - nowSecs) / 3600
        const score = hours > 0 ? (100 - r.used) / hours : 0
        if (!best || score > best.score || (score === best.score && r.rn < best.rn)
            || (score === best.score && r.rn === best.rn && r.used < best.used))
            best = Object.assign({}, r, { score: score })
    }
    if (best && best.score > 0) return finish(best)
    // Fallback (no 10% room anywhere, or only credits / just-refilled limits qualify): the old
    // rule — lowest % used wins, ties to the soonest reset.
    let old = null
    for (const r of rows) {
        if (!old || r.used < old.used || (r.used === old.used && r.rn < old.rn))
            old = r
    }
    return finish(old)
}

function finish(r) {
    return { provider: r.provider, account: r.account, index: r.index, name: r.name, used: r.used,
             resets: r.rn === Infinity ? null : r.rn }
}

// A compact duration like Bar.qml's reset labels: "2d 3h", "5h 12m", "12m" ("1m" at least).
function fmt(secs) {
    const d = Math.floor(secs / 86400), h = Math.floor(secs % 86400 / 3600), m = Math.floor(secs % 3600 / 60)
    return d ? `${d}d ${h}h` : h ? `${h}h ${m}m` : `${Math.max(1, m)}m`
}

// How old a row's numbers are when they come from an old read: "35m old", or "old" when no time was noted
// (the session-log fallback, a cache entry from before `fetched`). "" = live.
function age(p, nowSecs) {
    if (!p.error && !p.stale) return ""
    return p.fetched ? `${fmt(Math.max(0, nowSecs - p.fetched))} old` : "old"
}

// An account's banked free resets: "🎟 1", or "🎟 1?" from an old read (it may have been used since; every
// row is one after a refresh that `failed` as a whole). "" = none.
function ticketsText(p, failed) {
    return p.tickets > 0 ? `🎟 ${p.tickets}${failed || p.error || p.stale ? "?" : ""}` : ""
}

// The panel's flat row list: every limit of every provider, with provider/account attached. A reset
// that already passed counts as unused, like the helper's refill_passed — but only for a numeric
// `used`; a nonnumeric one (no measurement, e.g. an unknown budget) stays null so lowest() skips it
// instead of reading 100 - null as 100%. Its `value` ("€28.95/€255") goes too: that was last period's
// spend. The provider's `stale` flag (the session-log fallback) is carried onto the row so lowest()
// can skip it too, and so is its age(), for the panel and the tooltip.
function allLimits(providers, nowMs) {
    const out = []
    for (const p of providers)
        for (const l of p.limits)
            out.push(Object.assign({ provider: p.name, account: p.account, stale: !!p.stale, old: age(p, nowMs / 1000) }, l,
                l.resets && l.resets * 1000 <= nowMs && typeof l.used === "number" ? { used: 0, value: undefined } : {}))
    return out
}

// The panel shows whichever limit is closest to running out; `extra` limits, nonnumeric `used` rows
// and `stale` rows (numbers from the last CLI run, not this fetch) can't be ranked.
function lowest(all) {
    return all.filter(l => !l.extra && !l.stale && typeof l.used === "number").reduce((a, b) => (!a || b.used > a.used ? b : a), null)
}

// The tooltip's right-hand text for a limit: its `value` when it has one, else "% left" — a
// nonnumeric `used` (an unknown budget) reads as "unknown", never as 100% left (100 - null = 100).
// Old numbers add their age.
function leftText(l) {
    const left = l.value ? l.value
        : typeof l.used !== "number" || !isFinite(l.used) ? "unknown"
        : `${Math.round(Math.max(0, 100 - l.used))}% left`
    return l.old ? `${left}, ${l.old}` : left
}

// The refill scan after each good parse: a limit key "provider|account|name" that was >=95% used at
// the last fetch and is now <=50% (or whose `resets` passed) refilled. Rows with `error` show cached
// numbers, not a fresh reading: only a passed reset counts for them. `stale` rows (the Codex
// session-log fallback) are never a fresh reading either: skipped whole, so they can't fire a
// "refilled" notification. Returns { notify: [{provider, name}], lastUsed } — duplicates keep their
// lowest reading, and keys survive a fetch where the provider is missing.
function refills(providers, lastUsed, nowSecs) {
    const out = Object.assign({}, lastUsed), told = {}, seen = {}, notify = []
    // A fresh sibling row for the same account is the reading that counts. An error row whose
    // cached reset has passed must not announce a refill the live copy already shows as still used.
    const fresh = {}
    const who = p => p.who || p.account
    for (const p of providers) {
        if (p.stale || p.error) continue
        for (const l of p.limits) {
            if (typeof l.used !== "number" || !isFinite(l.used)) continue
            fresh[`${p.name}|${who(p)}|${l.name}`] = true
        }
    }
    for (const p of providers) {
        if (p.stale) continue
        for (const l of p.limits) {
            const key = `${p.name}|${who(p)}|${l.name}`
            const reset = l.resets && l.resets <= nowSecs
            // A row with `error` shows cached numbers, not a new reading: only its passed reset counts
            // (two dirs with the same email would otherwise flip the history between fresh and cached).
            if (p.error && !reset) continue
            if (p.error && reset && fresh[key]) continue
            // An unknown `used` (null: no measurement) is not a reading; it neither notifies nor replaces history.
            if (typeof l.used !== "number" || !isFinite(l.used)) continue
            const used = reset ? 0 : l.used
            // `told`: a second row with the same key (same email in two dirs) must not notify again
            if (lastUsed[key] >= 95 && used <= 50 && !told[key]) {
                told[key] = true
                notify.push({ provider: p.name, name: l.name })
            }
            // Duplicates keep their lowest reading, so 20 then 98 doesn't store 98 and re-notify every fetch.
            out[key] = seen[key] ? Math.min(out[key], used) : used
            seen[key] = true
        }
    }
    return { notify: notify, lastUsed: out }
}

// The line under an account whose fetch failed: the error, and how old the cached numbers are (the
// helper's `fetched`; a cache entry from before it existed has none).
function cachedNote(p, nowSecs) {
    if (!p.limits.length) return p.error
    return `last known numbers${p.fetched ? `, ${age(p, nowSecs)}` : ""} · ${p.error}`
}

// Whether the next refresh is due. By the wall clock: a QML Timer stops while the PC sleeps, which
// left the numbers from before the sleep on screen for up to a whole interval after waking.
// A rate-limited Claude account says when it may be asked again, its `next_ask`: worth a refresh too, once
// (after it, `lastMs` is past that time).
function refreshDue(nowMs, lastMs, everyMs, providers) {
    return nowMs - lastMs >= everyMs || nowMs < lastMs
        || providers.some(p => p.next_ask * 1000 > lastMs && p.next_ask * 1000 <= nowMs)
}

// No network: no provider answered this refresh, and at least one timed out, couldn't connect, or
// is a Codex session-log fallback whose live fetch failed that way (`offline`). An HTTP error such
// as a 429 is an answer, and so is a live usage-page result stored as an error (Grok's "nothing
// used yet…", "no active plan", a changed page). Those must not be retried every minute. An expired
// login or a Codex fallback after a 429 is not "no network". main.qml then tries again after a
// minute (Wi-Fi is often not back yet right after waking or logging in). A `reused` row says
// nothing about the network: the helper printed it without asking.
function networkFail(p) {
    return p.error === "couldn't connect" || p.error === "timed out" || p.error === "fx timed out"
}
function answered(p) {
    if (p.stale) return !!p.answered
    if (p.reused) return false
    if (!p.error) return true
    const e = String(p.error)
    return e.startsWith("HTTP Error")
        || e === "no active plan"
        || e === "nothing used yet this week, or no active plan"
        || e.indexOf(" changed its usage page (no ") >= 0
}
function offline(providers) {
    return providers.length > 0
        && !providers.some(answered)
        && providers.some(p => networkFail(p) || p.offline)
}
