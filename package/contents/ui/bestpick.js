.pragma library

// The "best pick": the provider with the most room right now, i.e. the lowest % used on its
// tightest (highest-used) limit. A row with `error` shows cached numbers and one with `stale`
// is Codex's session-log fallback (numbers from the last CLI run, not this fetch); an `extra`
// limit leaves the rest of its provider usable. A limit whose `used` is not a number has no
// measurement to rank (e.g. OpenCode's percent null — the helper keeps it null even past its
// reset) and is skipped; for numeric usage, a reset that already passed counts as unused.
// Ties go to the provider whose tightest limit resets soonest (no reset at all = last).
// Returns {provider, account, index, name, used, resets} of the winning limit (index = its
// row in `providers`, so the account label can match by identity even when two rows share an
// email), or null when nothing can be ranked.
function pick(providers, nowSecs) {
    let best = null  // {provider, account, index, name, used, rn}: rn is the reset used for ranking, Infinity = none
    for (let i = 0; i < providers.length; i++) {
        const p = providers[i]
        if (p.error || p.stale) continue
        let tightest = null
        for (const l of p.limits) {
            if (l.extra) continue
            if (typeof l.used !== "number" || !isFinite(l.used)) continue
            const used = l.resets && l.resets <= nowSecs ? 0 : l.used
            const rn = l.resets || Infinity
            if (!tightest || used > tightest.used || (used === tightest.used && rn < tightest.rn))
                tightest = { name: l.name, used: used, rn: rn }
        }
        if (!tightest) continue
        if (!best || tightest.used < best.used || (tightest.used === best.used && tightest.rn < best.rn))
            best = { provider: p.name, account: p.account, index: i, name: tightest.name, used: tightest.used, rn: tightest.rn }
    }
    if (!best) return null
    return { provider: best.provider, account: best.account, index: best.index, name: best.name, used: best.used,
             resets: best.rn === Infinity ? null : best.rn }
}

// The panel's flat row list: every limit of every provider, with provider/account attached. A reset
// that already passed counts as unused, like the helper's refill_passed — but only for a numeric
// `used`; a nonnumeric one (no measurement, e.g. an unknown budget) stays null so lowest() skips it
// instead of reading 100 - null as 100%.
function allLimits(providers, nowMs) {
    const out = []
    for (const p of providers)
        for (const l of p.limits)
            out.push(Object.assign({ provider: p.name, account: p.account }, l,
                l.resets && l.resets * 1000 <= nowMs && typeof l.used === "number" ? { used: 0 } : {}))
    return out
}

// The panel shows whichever limit is closest to running out; `extra` limits and nonnumeric `used`
// rows can't be ranked.
function lowest(all) {
    return all.filter(l => !l.extra && typeof l.used === "number").reduce((a, b) => (!a || b.used > a.used ? b : a), null)
}
