import SwiftUI

struct SettingsView: View {
    @Environment(AppModel.self) private var model

    private func flag(_ key: String, _ fallback: Bool) -> Binding<Bool> {
        Binding(get: { model.settings[key] as? Bool ?? fallback }, set: { v in Task { await model.save([key: v]) } })
    }

    private func text(_ key: String, _ fallback: String) -> Binding<String> {
        Binding(get: { model.settings[key] as? String ?? fallback }, set: { v in Task { await model.save([key: v]) } })
    }

    static let suggestedModels: [String: [String]] = [
        "claude_code": ["sonnet", "opus", "haiku"],
        "anthropic": ["claude-sonnet-4-5", "claude-opus-4-1", "claude-haiku-4-5"],
        "openai": ["gpt-4o", "gpt-4o-mini"],
    ]

    private var providerBinding: Binding<String> {
        Binding(get: { model.settings["provider"] as? String ?? "local" }, set: { p in
            Task {
                var changes: [String: Any] = ["provider": p]
                let current = model.settings["model"] as? String ?? ""
                if let first = SettingsView.suggestedModels[p]?.first, !SettingsView.suggestedModels[p]!.contains(current) { changes["model"] = first }
                await model.save(changes)
            }
        })
    }

    private var keyName: String? {
        let p = model.settings["provider"] as? String ?? "local"
        return ["anthropic", "openai", "compatible"].contains(p) ? p : nil
    }

    var body: some View {
        @Bindable var model = model
        TabView(selection: $model.settingsTab) {
            Form {
                Toggle("Start Juno when you sign in", isOn: Binding(get: { model.launchAtLogin }, set: { model.setLaunchAtLogin($0) }))
                Toggle("Index new and changed files automatically", isOn: flag("auto_index", true))
                Toggle("Index on battery power", isOn: flag("index_on_battery", false))
                Toggle("Check for new versions", isOn: flag("check_updates", true))
                LabeledContent("Open Juno from anywhere") { Text("⌥ Space").font(.system(.body, design: .monospaced)).foregroundStyle(Theme.secondary) }
            }
            .formStyle(.grouped)
            .tabItem { Label("General", systemImage: "gearshape") }.tag("general")

            Form {
                Picker("Appearance", selection: text("theme", "system")) {
                    Text("System").tag("system")
                    Text("Light").tag("light")
                    Text("Dark").tag("dark")
                }
                .pickerStyle(.inline)
            }
            .formStyle(.grouped)
            .tabItem { Label("Appearance", systemImage: "paintbrush") }.tag("appearance")

            Form {
                Toggle("Search by meaning", isOn: flag("embed_enabled", true))
                Toggle("Search inside pictures", isOn: flag("picture_search", true))
                Toggle("Read text in pictures and scans", isOn: flag("ocr_enabled", true))
                Toggle("Search code for AI tools", isOn: flag("code_search", true))
            }
            .formStyle(.grouped)
            .tabItem { Label("Search", systemImage: "magnifyingglass") }.tag("search")

            Form {
                Picker("Answers come from", selection: providerBinding) {
                    Text("This Mac").tag("local")
                    Text("Claude Code").tag("claude_code")
                    Text("Codex").tag("codex")
                    Text("Anthropic").tag("anthropic")
                    Text("OpenAI").tag("openai")
                    Text("Compatible server").tag("compatible")
                }
                HStack {
                    TextField("Model", text: text("model", ""))
                    let options = SettingsView.suggestedModels[model.settings["provider"] as? String ?? "local"] ?? []
                    if !options.isEmpty {
                        Menu("Suggestions") {
                            ForEach(options, id: \.self) { m in Button(m) { Task { await model.save(["model": m]) } } }
                        }.fixedSize().accessibilityLabel("Suggestions")
                    }
                }
                if let name = keyName {
                    KeyRow(name: name)
                }
                if text("provider", "local").wrappedValue == "compatible" {
                    TextField("Server address", text: text("compatible_base_url", ""))
                }
                Toggle("Add general knowledge, labelled", isOn: flag("answer_beyond_files", false))
                Toggle("Save chat history", isOn: flag("save_chat_history", true))
            }
            .formStyle(.grouped)
            .tabItem { Label("AI", systemImage: "sparkles") }.tag("ai")

            Form {
                ForEach(model.folders, id: \.self) { f in
                    LabeledContent {
                        Button("Remove") { model.removeFolder(f) }.glassButton().accessibilityLabel("Remove")
                    } label: {
                        Text(f).font(.system(size: 12, design: .monospaced)).lineLimit(1).truncationMode(.head)
                    }
                }
                LabeledContent("Tracked folders") { Button("Add Folder…") { model.addFolder() }.glassButton().accessibilityLabel("Add Folder…") }
                LabeledContent("Index") { Button("Update Now") { Task { await model.reindex() } }.glassButton().accessibilityLabel("Update Now").disabled(model.indexing) }
            }
            .formStyle(.grouped)
            .tabItem { Label("Folders", systemImage: "folder") }.tag("folders")

            ModelsPane().tabItem { Label("Models", systemImage: "square.and.arrow.down") }.tag("models")
            ApiKeysPane().tabItem { Label("Keys", systemImage: "key") }.tag("keys")
            ShortcutsPane().tabItem { Label("Shortcuts", systemImage: "command") }.tag("shortcuts")
            ConnectionsPane().tabItem { Label("Connections", systemImage: "link") }.tag("connections")
        }
        .scrollContentBackground(.hidden)
        .padding(8)
        .background(Theme.body)
        .task { await model.reloadSettings(); await model.loadKeys() }
    }
}


private struct KeyRow: View {
    @Environment(AppModel.self) private var model
    let name: String
    @State private var value = ""

    var body: some View {
        LabeledContent("API key") {
            HStack {
                if model.savedKeys.contains(name) {
                    Label("Saved in Keychain", systemImage: "checkmark.circle").foregroundStyle(Theme.secondary)
                    Button("Remove") { Task { await model.deleteKey(name) } }.glassButton().accessibilityLabel("Remove")
                } else {
                    SecureField("Paste key", text: $value).frame(width: 190).accessibilityLabel("API key")
                    Button("Save") { let v = value; value = ""; Task { await model.saveKey(name, v) } }
                        .glassButton(primary: true).disabled(value.trimmingCharacters(in: .whitespaces).isEmpty)
                }
            }
        }
        if let error = model.keyError { Text(error).font(.caption).foregroundStyle(Theme.accent) }
    }
}

private struct ApiKeysPane: View {
    @Environment(AppModel.self) private var model
    @AppStorage("wanted_keys") private var wanted = ""

    private let providers: [(id: String, title: String, note: String)] = [
        ("anthropic", "Anthropic (Claude API)", "Answers from Claude with your own key."),
        ("openai", "OpenAI", "Answers from OpenAI models with your own key."),
        ("compatible", "Compatible server", "Any server that speaks the OpenAI format."),
    ]

    private var chosen: Set<String> { Set(wanted.split(separator: ",").map(String.init)) }

    var body: some View {
        Form {
            Section {
                ForEach(providers, id: \.id) { p in
                    let on = chosen.contains(p.id) || model.savedKeys.contains(p.id)
                    Toggle(isOn: Binding(get: { on }, set: { v in
                        var s = chosen; if v { s.insert(p.id) } else { s.remove(p.id) }
                        wanted = s.sorted().joined(separator: ",")
                    })) {
                        VStack(alignment: .leading, spacing: 2) { Text(p.title); Text(p.note).font(.caption).foregroundStyle(Theme.secondary) }
                    }
                    .accessibilityLabel(p.title)
                    if on { KeyRow(name: p.id) }
                }
            } header: {
                Text("Choose the keys you need")
            } footer: {
                Text("Claude Code and Codex use your own sign-in and need no key. Keys are stored in your Keychain.")
            }
        }
        .formStyle(.grouped)
        .task { await model.loadConnections() }
    }
}

private struct ModelsPane: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Form {
            Section {
                ForEach(model.modelFiles) { file in
                    LabeledContent {
                        if let progress = model.modelProgress[file.key] {
                            HStack { ProgressView().controlSize(.small); Text(progress).font(.system(size: 11, design: .monospaced)) }
                        } else if file.installed {
                            Button("Remove") { model.remove(file.key) }.glassButton().accessibilityLabel("Remove")
                        } else if file.downloadable {
                            Button("Download") { model.download(file.key) }.glassButton(primary: true).accessibilityLabel("Download")
                        } else {
                            Text("Not available on Mac").foregroundStyle(Theme.tertiary)
                        }
                    } label: {
                        VStack(alignment: .leading, spacing: 2) {
                            Text(file.label)
                            Text(ByteCountFormatter.string(fromByteCount: Int64(file.size), countStyle: .file) + (file.installed ? " · Installed" : ""))
                                .font(.caption).foregroundStyle(Theme.secondary)
                        }
                    }
                }
            } footer: {
                Text("Models run on this Mac. Without them Juno searches by keyword only.")
            }
            if let error = model.modelError { Text(error).font(.caption).foregroundStyle(Theme.accent) }
        }
        .formStyle(.grouped)
        .task { await model.loadModels(); await model.loadKeys() }
    }
}

private struct ConnectionsPane: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        Form {
            Section {
                if model.connectTools.isEmpty { Text("No supported AI tools found on this Mac.").foregroundStyle(Theme.secondary) }
                ForEach(model.connectTools) { tool in
                    Toggle(isOn: Binding(get: { tool.state != "not_added" }, set: { model.setConnection(tool, on: $0) })) {
                        VStack(alignment: .leading, spacing: 2) { Text(tool.name); Text(tool.detail).font(.caption).foregroundStyle(Theme.secondary) }
                    }
                }
            } footer: {
                Text("Connecting lets an AI tool search your files through Juno.")
            }
            if let error = model.connectError { Text(error).font(.caption).foregroundStyle(Theme.accent) }
        }
        .formStyle(.grouped)
        .task { await model.loadConnections() }
    }
}
