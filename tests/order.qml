import QtQuick
import "../package/contents/ui/order.js" as Order

// QT_QPA_PLATFORM=offscreen QT_FORCE_STDERR_LOGGING=1 QT_LOGGING_RULES="*.debug=true;qt.*.debug=false" qml tests/order.qml  (prints PASS or FAIL lines)
QtObject {
    Component.onCompleted: {
        const n = ["Kiro", "fx", "Claude", "Nous", "Codex"]
        const eq = (got, want, what) => console.log(got.join() === want.join() ? "PASS" : "FAIL", what, got.join())
        eq(Order.sorted(n, []), ["Claude", "Codex", "fx", "Kiro", "Nous"], "A-Z, case-insensitive")
        eq(Order.sorted(n, ["Nous", "Gone", "Kiro"]), ["Nous", "Kiro", "Claude", "Codex", "fx"], "saved first, unknown ignored, rest A-Z")
        // a saved full order is kept as it is; saved names match exactly (a case variant is unknown), a duplicate is harmless
        eq(Order.sorted(n, ["Kiro", "fx", "Claude", "Nous", "Codex"]), ["Kiro", "fx", "Claude", "Nous", "Codex"], "a saved full order is kept")
        eq(Order.sorted(n, ["nous", "CLAUDE"]), ["Claude", "Codex", "fx", "Kiro", "Nous"], "a case variant is not the saved name")
        eq(Order.sorted(n, ["Kiro", "Kiro", "fx"]), ["Kiro", "fx", "Claude", "Codex", "Nous"], "a duplicate saved name is harmless")
        eq(Order.sorted([], ["Kiro"]), [], "nothing to sort")
        Qt.quit()
    }
}
