import SwiftUI

final class AppDelegate: NSObject, NSApplicationDelegate {
    func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.setActivationPolicy(.regular)
        NSApp.activate(ignoringOtherApps: true)
    }

    /// Closing the window leaves Juno running in the menu bar so downloads and indexing continue.
    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationWillTerminate(_ notification: Notification) { AppModel.current?.shutdown() }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows flag: Bool) -> Bool { true }
}

@main
struct JunoApp: App {
    @NSApplicationDelegateAdaptor(AppDelegate.self) private var delegate
    @Environment(\.openWindow) private var openWindow
    @State private var model = AppModel()
    @State private var updater = Updater()

    init() {
        if CommandLine.arguments.contains("--selftest") {
            Task { @MainActor in exit(await SelfTest.run()) }
        }
    }

    var body: some Scene {
        WindowGroup {
            MainView()
                .environment(model)
                .environment(updater)
                .frame(minWidth: 860, minHeight: 560)
                .onAppear {
                    model.start()
                    updater.automaticChecksAllowed = { model.settings["check_updates"] as? Bool ?? true }
                    updater.startChecking()
                    HotKey.shared.onPress = {
                        NSApp.activate(ignoringOtherApps: true)
                        NSApp.windows.first { $0.canBecomeMain }?.makeKeyAndOrderFront(nil)
                        model.page = .search
                        model.focusTick += 1
                    }
                    HotKey.shared.register()
                }
        }
        .defaultSize(width: 1100, height: 700)
        .windowStyle(.hiddenTitleBar)
        .commands {
            CommandGroup(replacing: .newItem) {
                Button("New Search") { model.page = .search; model.query = ""; model.focusTick += 1 }.shortcut(.newSearch)
                Button("Add Folder…") { model.addFolder() }.shortcut(.addFolder)
            }
            CommandGroup(after: .appInfo) {
                Button("Check for Updates…") { Task { await updater.checkFromMenu() } }.disabled(updater.busy)
            }
            CommandGroup(after: .textEditing) {
                Button("Find in Files") { model.page = .search; model.focusTick += 1 }.shortcut(.find)
            }
            CommandMenu("Go") {
                Button("Search") { model.page = .search }.shortcut(.goSearch)
                Button("Ask Juno") { model.page = .ask }.shortcut(.goAsk)
                Button("Recent") { model.page = .recent }.shortcut(.goRecent)
                Button("Folders") { model.page = .folders }.shortcut(.goFolders)
                Divider()
                Button("Run Setup…") { model.showSetup = true }
                Button("Update Index") { Task { await model.reindex() } }.shortcut(.updateIndex)
            }
            CommandGroup(after: .sidebar) {
                Button(model.showInspector ? "Hide Details" : "Show Details") { model.showInspector.toggle() }
                    .shortcut(.toggleDetails)
            }
        }

        MenuBarExtra {
            MenuBarContent().environment(model).environment(updater)
        } label: {
            Image(systemName: updater.showBanner ? "arrow.down.circle.fill" : model.isBusy ? "arrow.triangle.2.circlepath.circle" : "magnifyingglass.circle")
                .accessibilityLabel(model.isBusy ? "Juno, working" : "Juno")
        }

        Settings {
            SettingsView().environment(model).frame(width: 560, height: 460)
        }
    }
}

private struct MenuBarContent: View {
    @Environment(AppModel.self) private var model
    @Environment(Updater.self) private var updater

    var body: some View {
        if let r = updater.available {
            Button("Update Juno to \(r.version)…") { NSApp.activate(ignoringOtherApps: true); Task { await updater.install() } }.disabled(updater.busy)
            Divider()
        }
        if model.indexing { Text("Indexing: \(model.indexLine)") }
        ForEach(model.modelProgress.keys.sorted(), id: \.self) { key in
            Text("Downloading \(model.modelFiles.first { $0.key == key }?.label ?? key): \(model.modelProgress[key] ?? "")")
        }
        if !model.isBusy { Text("Juno is idle") }
        Divider()
        Button("Open Juno") { NSApp.activate(ignoringOtherApps: true); NSApp.windows.first { $0.canBecomeMain }?.makeKeyAndOrderFront(nil) }
        Button("Update Index") { Task { await model.reindex() } }.disabled(model.indexing)
        Divider()
        Button("Quit Juno") { NSApp.terminate(nil) }.keyboardShortcut("q")
    }
}
