import SwiftUI

/// Juno's coral-on-plum palette (same values as kit.slint), adaptive to light and dark.
enum Theme {
    static func dyn(_ dark: UInt32, _ light: UInt32, _ darkA: Double = 1, _ lightA: Double = 1) -> Color {
        Color(nsColor: NSColor(name: nil) { appearance in
            let isDark = appearance.bestMatch(from: [.darkAqua, .aqua]) == .darkAqua
            let v = isDark ? dark : light
            return NSColor(
                red: CGFloat((v >> 16) & 0xff) / 255, green: CGFloat((v >> 8) & 0xff) / 255,
                blue: CGFloat(v & 0xff) / 255, alpha: isDark ? darkA : lightA)
        })
    }

    static let body = dyn(0x221828, 0xfcf5f0)
    static let bodyLight = dyn(0x281c2f, 0xfff8f3)
    static let bodyDark = dyn(0x1e1524, 0xf5eee9)
    static let text = dyn(0xffffff, 0x000000, 0.92, 0.87)
    static let secondary = dyn(0xebebf5, 0x3c3c43, 0.84, 0.84)
    static let tertiary = dyn(0xebebf5, 0x3c3c43, 0.62, 0.68)
    static let separator = dyn(0xffffff, 0x000000, 0.10, 0.09)
    static let card = dyn(0xffffff, 0x000000, 0.05, 0.03)
    static let selection = dyn(0xff7a59, 0xc04026, 0.20, 0.13)
    static let accent = dyn(0xff7a59, 0xc04026)
    static let onAccent = dyn(0x2b1638, 0xffffff)
    static let glassTop = dyn(0xffffff, 0xffffff, 0.18, 0.90)
    static let glassBottom = dyn(0xffffff, 0xffffff, 0.05, 0.50)
    static let glassRim = dyn(0xffffff, 0xffffff, 0.22, 1.0)
    static let shadow = Color.black.opacity(0.25)
}
