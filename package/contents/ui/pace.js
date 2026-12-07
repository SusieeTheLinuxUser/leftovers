.pragma library

// The pace marker: where usage would sit if it were spent evenly across the reset window.
// The helper reports the window length as `window` (seconds) where it knows it; without it
// (or without a `resets`) there is nothing to measure against and no marker is drawn.

// Fraction of the window already elapsed: 1 - (resets - now) / window, clamped to 0..1.
// null when the reset or the window length is missing/invalid, and also once the reset has
// passed (resets <= now): the numbers are stale until the next fetch and the bar shows a full
// fresh window, so no marker or hint is drawn for the finished one.
function elapsed(resets, window, nowSecs) {
    if (typeof resets !== "number" || !isFinite(resets)) return null
    if (typeof window !== "number" || !isFinite(window) || window <= 0) return null
    if (resets <= nowSecs) return null
    return Math.max(0, Math.min(1, 1 - (resets - nowSecs) / window))
}

// Where the marker sits, as a fraction of the bar width from the left edge. The fill uses the
// "% left" scale (its width is the remaining %), so even pace leaves (1 - elapsed) of the bar
// filled and the line sits at the fill edge of an evenly-spent window: 1 - elapsed.
// null when elapsed() is null (no window/reset, or the reset already passed).
function marker(resets, window, nowSecs) {
    const e = elapsed(resets, window, nowSecs)
    return e === null ? null : 1 - e
}

// "under" | "on" | "over": used vs elapsed*100 with a margin of a few points (default 3).
// null when it can't be measured (no window/reset, or a nonnumeric used).
function state(used, resets, window, nowSecs, margin) {
    const e = elapsed(resets, window, nowSecs)
    if (e === null || typeof used !== "number" || !isFinite(used)) return null
    const m = margin === undefined ? 3 : margin
    if (used < e * 100 - m) return "under"
    if (used > e * 100 + m) return "over"
    return "on"
}
