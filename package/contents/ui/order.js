.pragma library

// Names in `saved` come first, in that order; the rest follow A-Z (case-insensitive). Unknown saved names are ignored.
function sorted(names, saved) {
    const pos = n => { const i = saved.indexOf(n); return i < 0 ? Infinity : i }
    return names.slice().sort((a, b) => pos(a) - pos(b) || a.toLowerCase().localeCompare(b.toLowerCase()))
}
