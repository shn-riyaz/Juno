import SwiftUI

/// A glass button: translucent fill, bright rim, soft shadow. Primary buttons are coral. It does nothing yet.
struct GlassButtonStyle: ButtonStyle {
    var primary = false
    @Environment(\.isEnabled) private var enabled

    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .font(.system(size: 13, weight: .semibold))
            .foregroundStyle(primary ? Theme.onAccent : Theme.text)
            .padding(.horizontal, 14)
            .padding(.vertical, 7)
            .background {
                Capsule().fill(
                    primary
                        ? AnyShapeStyle(Theme.accent)
                        : AnyShapeStyle(LinearGradient(colors: [Theme.glassTop, Theme.glassBottom], startPoint: .top, endPoint: .bottom)))
            }
            .overlay(Capsule().strokeBorder(primary ? Color.white.opacity(0.35) : Theme.glassRim, lineWidth: 1))
            .shadow(color: Theme.shadow, radius: 5, y: 2)
            .opacity(enabled ? 1 : 0.45)
            .scaleEffect(configuration.isPressed ? 0.97 : 1)
            .animation(.spring(response: 0.25, dampingFraction: 0.7), value: configuration.isPressed)
    }
}

struct GlassIconButton: View {
    let symbol: String
    let label: String

    var body: some View {
        Button {} label: {
            Image(systemName: symbol).font(.system(size: 13, weight: .semibold)).frame(width: 18, height: 18)
        }
        .buttonStyle(GlassButtonStyle())
        .help(label)
        .accessibilityLabel(label)
    }
}

/// A rounded card on the plum surface.
struct GlassCard<Content: View>: View {
    @ViewBuilder var content: Content

    var body: some View {
        content
            .padding(14)
            .background(RoundedRectangle(cornerRadius: 14).fill(Theme.card))
            .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.separator, lineWidth: 1))
    }
}

extension View {
    func glassButton(primary: Bool = false) -> some View { buttonStyle(GlassButtonStyle(primary: primary)) }
}
