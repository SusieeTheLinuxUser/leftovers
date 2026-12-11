import QtQuick
import "../package/contents/ui/pace.js" as Pace

// QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" qml tests/pace.qml  (prints PASS or FAIL lines)
QtObject {
    Component.onCompleted: {
        const eq = (got, want, what) => {
            const g = JSON.stringify(got), w = JSON.stringify(want)
            console.log(g === w ? "PASS" : "FAIL", what, g)
        }
        // a 100 s window resetting at 1100
        // start of the window: now = 1000 -> elapsed 0
        eq(Pace.elapsed(1100, 100, 1000), 0, "start: elapsed 0")
        eq(Pace.marker(1100, 100, 1000), 1, "start: marker at the right edge (a full bar is 100% left)")
        eq(Pace.state(0, 1100, 100, 1000), "on", "start: 0 used is on pace")
        eq(Pace.state(2, 1100, 100, 1000), "on", "start: within the 3-point margin is on pace")
        eq(Pace.state(10, 1100, 100, 1000), "over", "start: 10 used is already over pace")
        // middle: now = 1050 -> elapsed 0.5
        eq(Pace.elapsed(1100, 100, 1050), 0.5, "middle: elapsed 0.5")
        eq(Pace.marker(1100, 100, 1050), 0.5, "middle: marker at half width")
        eq(Pace.state(50, 1100, 100, 1050), "on", "middle: 50 used on pace")
        eq(Pace.state(47, 1100, 100, 1050), "on", "middle: margin edge 47 is on pace")
        eq(Pace.state(53, 1100, 100, 1050), "on", "middle: margin edge 53 is on pace")
        eq(Pace.state(46, 1100, 100, 1050), "under", "middle: 46 used under pace")
        eq(Pace.state(54, 1100, 100, 1050), "over", "middle: 54 used over pace")
        // near the end of the window: now = 1075 -> elapsed 0.75
        eq(Pace.elapsed(1100, 100, 1075), 0.75, "near end: elapsed 0.75")
        eq(Pace.marker(1100, 100, 1075), 0.25, "near end: marker at a quarter width")
        eq(Pace.state(75, 1100, 100, 1075), "on", "near end: 75 used on pace")
        eq(Pace.state(71, 1100, 100, 1075), "under", "near end: 71 used under pace")
        eq(Pace.state(79, 1100, 100, 1075), "over", "near end: 79 used over pace")
        // at or past the reset the window is over (stale numbers until the next fetch, the bar
        // shows a full fresh window): no marker and no hint are drawn for the finished one
        eq(Pace.elapsed(1100, 100, 1100), null, "at the reset: elapsed null")
        eq(Pace.marker(1100, 100, 1100), null, "at the reset: no marker")
        eq(Pace.state(100, 1100, 100, 1100), null, "at the reset: no state")
        eq(Pace.elapsed(1100, 100, 1200), null, "past reset: elapsed null")
        eq(Pace.marker(1100, 100, 1200), null, "past reset: no marker")
        eq(Pace.state(0, 1100, 100, 1200), null, "past reset: no state")
        // a reset further out than the window (clock skew): clamped to elapsed 0
        eq(Pace.elapsed(1100, 100, 900), 0, "reset beyond the window: elapsed clamped to 0")
        eq(Pace.marker(1100, 100, 900), 1, "reset beyond the window: marker at the right edge")
        // missing window / missing reset / invalid window: no marker, no state
        eq(Pace.elapsed(1100, undefined, 1000), null, "no window: elapsed null")
        eq(Pace.marker(1100, null, 1000), null, "no window: no marker")
        eq(Pace.state(50, 1100, null, 1000), null, "no window: no state")
        eq(Pace.marker(null, 100, 1000), null, "no reset (credits bar): no marker")
        eq(Pace.state(50, null, 100, 1000), null, "no reset: no state")
        eq(Pace.marker(1100, 0, 1000), null, "zero window: no marker")
        eq(Pace.state(50, 1100, 0, 1000), null, "zero window: no state")
        eq(Pace.marker(1100, -100, 1000), null, "negative window: no marker")
        eq(Pace.state(50, 1100, -100, 1000), null, "negative window: no state")
        // the window's last second: the marker has almost reached the left edge
        eq(Pace.marker(1101, 100, 1100) < 0.02, true, "last second of the window: marker near the left edge")
        eq(Pace.state(null, 1100, 100, 1000), null, "null used: no state (the marker itself still draws)")
        eq(Pace.marker(1100, 100, 1000), 1 - Pace.elapsed(1100, 100, 1000), "marker is on the fill's scale: marker = 1 - elapsed")
        // a custom margin widens the "on pace" band
        eq(Pace.state(10, 1100, 100, 1000, 20), "on", "custom margin 20: 10 used at the start is on pace")
        eq(Pace.state(25, 1100, 100, 1000, 20), "over", "custom margin 20: 25 used at the start is over pace")

        Qt.quit()
    }
}
