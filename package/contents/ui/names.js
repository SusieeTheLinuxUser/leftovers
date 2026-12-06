.pragma library

// Custom account names, kept in the widget's own `accountNames` config entry as a JSON object:
// {"<provider>|<account>": "Name"}. The key uses the account string the helper already returns
// (`.account`, usually the email), so a row without one can't be named and stays as it is.
// Local config only — the helper never sees it.

function key(provider, account) {
    return provider + "|" + account
}

// Tolerant read of the raw config string: anything that isn't a JSON object is an empty map.
function parse(raw) {
    if (typeof raw !== "string" || raw.trim() === "") return {}
    try {
        const o = JSON.parse(raw)
        return (o && typeof o === "object" && !Array.isArray(o)) ? o : {}
    } catch (e) {
        return {}
    }
}

// The name for an account, or "" when it has none (or no account string to key by).
function lookup(names, provider, account) {
    if (!account) return ""
    const n = names[key(provider, account)]
    return typeof n === "string" && n.trim() !== "" ? n : ""
}

// A new raw config string with the name set; an empty name removes it. Rows without an account
// string can't be named. Never mutates the parsed input.
function set(raw, provider, account, name) {
    const o = parse(raw)
    const k = key(provider, account)
    const v = String(name === undefined || name === null ? "" : name).trim()
    if (v === "" || !account) delete o[k]
    else o[k] = v
    return JSON.stringify(o)
}

// The best-pick line's account label: the custom name when set (in place of "<provider> k/n"),
// else the provider with its position when it has several accounts.
function bestPickLabel(names, best, k, n) {
    const nm = lookup(names, best.provider, best.account)
    return nm || `${best.provider}${n > 1 ? ` ${k}/${n}` : ""}`
}

// The section header's account label: the name when set (keeping a small "k/n" for multi-account
// providers), else the "k/n ·" counter as before; "" for a single unnamed account, which shows
// nothing extra (just the email, as today).
function headerLabel(names, provider, account, k, n) {
    const nm = lookup(names, provider, account)
    if (nm) return n > 1 ? `${nm} · ${k}/${n}` : nm
    return n > 1 ? `${k}/${n} ·` : ""
}
