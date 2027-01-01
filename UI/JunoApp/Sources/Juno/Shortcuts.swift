import SwiftUI

struct Chord: Codable, Equatable {
    var key: String
    var command = true, shift = false, option = false, control = false

    var modifiers: EventModifiers {
        var m: EventModifiers = []
        if command { m.insert(.command) }
        if shift { m.insert(.shift) }
        if option { m.insert(.option) }
        if control { m.insert(.control) }
        return m
    }
    var shortcut: KeyboardShortcut { KeyboardShortcut(KeyEquivalent(key.first ?? "k"), modifiers: modifiers) }
    var label: String {
        (control ? "⌃" : "") + (option ? "⌥" : "") + (shift ? "⇧" : "") + (command ? "⌘" : "") + key.uppercased()
    }
}

enum ShortcutAction: String, CaseIterable, Identifiable {
    case newSearch, addFolder, find, goSearch, goAsk, goRecent, goFolders, updateIndex, toggleDetails
    var id: String { rawValue }

    var title: String {
        switch self {
        case .newSearch: "New Search"
        case .addFolder: "Add Folder"
        case .find: "Find in Files"
        case .goSearch: "Go to Search"
        case .goAsk: "Go to Ask Juno"
        case .goRecent: "Go to Recent"
        case .goFolders: "Go to Folders"
        case .updateIndex: "Update Index"
        case .toggleDetails: "Show or Hide Details"
        }
    }

    var standard: Chord {
        switch self {
        case .newSearch: Chord(key: "n")
        case .addFolder: Chord(key: "o", shift: true)
        case .find: Chord(key: "k")
        case .goSearch: Chord(key: "1")
        case .goAsk: Chord(key: "2")
        case .goRecent: Chord(key: "3")
        case .goFolders: Chord(key: "4")
        case .updateIndex: Chord(key: "r", shift: true)
        case .toggleDetails: Chord(key: "i", option: true)
        }
    }
}

@MainActor @Observable
final class Shortcuts {
    static let shared = Shortcuts()
    private let defaultsKey = "custom_shortcuts"
    private(set) var custom: [String: Chord]

    private init() {
        if let data = UserDefaults.standard.data(forKey: defaultsKey), let saved = try? JSONDecoder().decode([String: Chord].self, from: data) {
            custom = saved
        } else {
            custom = [:]
        }
    }

    func chord(_ action: ShortcutAction) -> Chord { custom[action.rawValue] ?? action.standard }

    func set(_ chord: Chord, for action: ShortcutAction) {
        if chord == action.standard { custom.removeValue(forKey: action.rawValue) } else { custom[action.rawValue] = chord }
        save()
    }

    func reset() { custom = [:]; save() }

    /// Another action already using the same keys, if any.
    func conflict(for action: ShortcutAction) -> ShortcutAction? {
        ShortcutAction.allCases.first { $0 != action && chord($0) == chord(action) }
    }

    private func save() {
        if let data = try? JSONEncoder().encode(custom) { UserDefaults.standard.set(data, forKey: defaultsKey) }
    }
}

extension View {
    func shortcut(_ action: ShortcutAction) -> some View {
        keyboardShortcut(Shortcuts.shared.chord(action).shortcut)
    }
}

struct ShortcutsPane: View {
    private let store = Shortcuts.shared
    private let keys = Array("abcdefghijklmnopqrstuvwxyz0123456789,.").map(String.init)

    var body: some View {
        Form {
            Section {
                ForEach(ShortcutAction.allCases) { action in
                    row(action)
                }
            } footer: {
                Text("Changes apply right away to the menu bar. Shortcuts that two actions share are flagged.")
            }
            Button("Restore Defaults") { store.reset() }.glassButton().accessibilityLabel("Restore Defaults")
        }
        .formStyle(.grouped)
    }

    private func row(_ action: ShortcutAction) -> some View {
        let chord = store.chord(action)
        let clash = store.conflict(for: action)
        return LabeledContent {
            HStack(spacing: 8) {
                toggle("⌃", "Control", chord.control) { var c = chord; c.control = $0; store.set(c, for: action) }
                toggle("⌥", "Option", chord.option) { var c = chord; c.option = $0; store.set(c, for: action) }
                toggle("⇧", "Shift", chord.shift) { var c = chord; c.shift = $0; store.set(c, for: action) }
                toggle("⌘", "Command", chord.command) { var c = chord; c.command = $0; store.set(c, for: action) }
                Picker("Key", selection: Binding(get: { chord.key }, set: { var c = chord; c.key = $0; store.set(c, for: action) })) {
                    ForEach(keys, id: \.self) { Text($0.uppercased()).tag($0) }
                }
                .labelsHidden().frame(width: 64).accessibilityLabel("\(action.title) key")
                Text(chord.label).font(.system(size: 12, design: .monospaced)).frame(width: 54, alignment: .trailing)
            }
        } label: {
            VStack(alignment: .leading, spacing: 2) {
                Text(action.title)
                if let clash { Text("Same as \(clash.title)").font(.caption).foregroundStyle(Theme.accent) }
            }
        }
    }

    private func toggle(_ symbol: String, _ name: String, _ on: Bool, _ set: @escaping (Bool) -> Void) -> some View {
        Toggle(symbol, isOn: Binding(get: { on }, set: set)).toggleStyle(.button).help(name).accessibilityLabel(name)
    }
}
