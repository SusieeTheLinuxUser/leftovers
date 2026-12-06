import QtQuick
import "../package/contents/ui/order.js" as Order

// QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" qml tests/order.qml  (prints PASS or FAIL lines)
QtObject {
    Component.onCompleted: {
        const n = ["Kiro", "fx", "Claude", "Nous", "Codex"]
        const eq = (got, want, what) => console.log(got.join() === want.join() ? "PASS" : "FAIL", what, got.join())
        eq(Order.sorted(n, []), ["Claude", "Codex", "fx", "Kiro", "Nous"], "A-Z, case-insensitive")
        eq(Order.sorted(n, ["Nous", "Gone", "Kiro"]), ["Nous", "Kiro", "Claude", "Codex", "fx"], "saved first, unknown ignored, rest A-Z")
        Qt.quit()
    }
}
