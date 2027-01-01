import SwiftUI

struct MainView: View {
    @Environment(AppModel.self) private var model
    @Environment(Updater.self) private var updater

    var body: some View {
        @Bindable var model = model
        NavigationSplitView {
            List(selection: $model.page) {
                ForEach(Page.allCases) { p in
                    Label(p.rawValue, systemImage: p.symbol).tag(p)
                        .foregroundStyle(Theme.text)
                }
            }
            .navigationSplitViewColumnWidth(min: 200, ideal: 230, max: 260)
            .scrollContentBackground(.hidden)
            .background(Theme.bodyDark)
        } detail: {
            HStack(spacing: 0) {
                Group {
                    switch model.page ?? .search {
                    case .search, .settings: SearchPage()
                    case .ask: AskPage()
                    case .recent: RecentPage()
                    case .folders: FoldersPage()
                    }
                }
                .frame(maxWidth: .infinity)
                if model.showInspector, (model.page == .search || model.page == nil) {
                    Divider()
                    Inspector().frame(width: 270)
                }
            }
            .background(Theme.body)
            .safeAreaInset(edge: .top, spacing: 0) { UpdateBanner() }
            .animation(.easeOut(duration: 0.25), value: updater.showBanner)
        }
        .toolbar {
            ToolbarItemGroup {
                if let r = updater.available {
                    Button { Task { await updater.install() } } label: { Label("Update", systemImage: "arrow.down.circle.fill") }
                        .buttonStyle(GlassButtonStyle(primary: true)).help("Update Juno to \(r.version)")
                        .accessibilityLabel("Update Juno").disabled(updater.busy)
                }
                Button { Task { await model.reindex() } } label: { Image(systemName: "arrow.clockwise") }
                    .buttonStyle(GlassButtonStyle()).help("Update Index").accessibilityLabel("Update Index").disabled(model.indexing)
                    .accessibilityLabel("Update Index")
                Button { model.addFolder() } label: { Image(systemName: "folder.badge.plus") }
                    .buttonStyle(GlassButtonStyle()).help("Add Folder").accessibilityLabel("Add Folder")
                Button { model.showInspector.toggle() } label: { Image(systemName: "sidebar.right") }
                    .help("Show or Hide Details").accessibilityLabel("Show or Hide Details")
            }
        }
        .tint(Theme.accent)
        .onChange(of: model.page) { _, new in
            if new == .settings { model.showSettings = true; model.page = .search }
        }
        .sheet(isPresented: $model.showSetup) { SetupView() }
        .sheet(isPresented: $model.showSettings) {
            VStack(spacing: 0) {
                SettingsView().frame(width: 680, height: 500)
                Divider()
                HStack { Spacer(); Button("Done") { model.showSettings = false }.glassButton(primary: true).accessibilityLabel("Done").keyboardShortcut(.defaultAction) }.padding(12)
            }
            .background(Theme.body)
        }
    }
}

// MARK: - Search

struct SearchPage: View {
    @Environment(AppModel.self) private var model
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var model = model
        VStack(alignment: .leading, spacing: 18) {
            Text("Search").font(.system(size: 28, weight: .bold)).foregroundStyle(Theme.text)

            HStack(spacing: 10) {
                Image(systemName: "magnifyingglass").foregroundStyle(Theme.secondary)
                TextField("Search your files", text: $model.query)
                    .textFieldStyle(.plain)
                    .font(.system(size: 17))
                    .focused($focused)
                    .onSubmit { model.submitSearch() }
                    .onChange(of: model.query) { model.queryChanged() }
                    .accessibilityLabel("Search your files")
                if model.searching { ProgressView().controlSize(.small) }
                if !model.query.isEmpty {
                    Button { model.query = "" } label: { Image(systemName: "xmark.circle.fill") }
                        .buttonStyle(.plain).foregroundStyle(Theme.tertiary).accessibilityLabel("Clear search")
                }
                Button("Search") { model.submitSearch() }.glassButton(primary: true).accessibilityLabel("Search")
            }
            .padding(.horizontal, 16).padding(.vertical, 12)
            .background(RoundedRectangle(cornerRadius: 16).fill(Theme.card))
            .overlay(RoundedRectangle(cornerRadius: 16).strokeBorder(Theme.glassRim.opacity(0.6), lineWidth: 1))
            .shadow(color: Theme.shadow, radius: 10, y: 4)

            HStack(spacing: 8) {
                ForEach(Filter.allCases, id: \.self) { f in
                    Button { model.filter = f } label: { Text(f.rawValue).modifier(ChipLook(selected: model.filter == f)) }.buttonStyle(.plain).accessibilityLabel(f.rawValue).accessibilityAddTraits(model.filter == f ? .isSelected : [])
                }
                Spacer()
                Menu {
                    Picker("Sort by", selection: $model.sort) {
                        ForEach(SortOrder.allCases, id: \.self) { Text($0.rawValue).tag($0) }
                    }
                } label: { Label(model.sort.rawValue, systemImage: "arrow.up.arrow.down").lineLimit(1).fixedSize() }
                .menuStyle(.borderlessButton).fixedSize()
            }

            if let notice = model.notice {
                Label(notice, systemImage: "info.circle").font(.callout).foregroundStyle(Theme.secondary)
            }
            results
        }
        .padding(28)
        .onAppear { focused = true }
        .onChange(of: model.focusTick) { focused = true }
    }

    @ViewBuilder private var results: some View {
        if model.visibleHits.isEmpty {
            GlassCard {
                VStack(spacing: 12) {
                    Image(systemName: "tray").font(.system(size: 34)).foregroundStyle(Theme.tertiary)
                    if model.folders.isEmpty {
                        Text("No folders to search yet").font(.headline).foregroundStyle(Theme.text)
                        Text("Add a folder for Juno to search, then type above.").font(.callout).foregroundStyle(Theme.secondary)
                        Button("Add Folder…") { model.addFolder() }.glassButton(primary: true).accessibilityLabel("Add Folder…")
                    } else if model.searched {
                        Text("No results").font(.headline).foregroundStyle(Theme.text)
                        Text("Nothing in your folders matches that.").font(.callout).foregroundStyle(Theme.secondary)
                    } else {
                        Text("Type to search").font(.headline).foregroundStyle(Theme.text)
                        Text(model.indexing ? model.indexLine : "Searching \(model.folders.count) folder\(model.folders.count == 1 ? "" : "s").")
                            .font(.callout).foregroundStyle(Theme.secondary)
                    }
                }
                .frame(maxWidth: .infinity, minHeight: 220)
            }
            Spacer()
        } else {
            List(model.visibleHits, selection: Binding(get: { model.selected?.id }, set: { id in model.selected = model.visibleHits.first { $0.id == id } })) { hit in
                HitRow(hit: hit)
                    .tag(hit.id)
                    .listRowBackground(model.selected?.id == hit.id ? Theme.selection : Color.clear)
                    .listRowSeparatorTint(Theme.separator)
            }
            .contextMenu(forSelectionType: Int.self) { ids in
                if let hit = model.visibleHits.first(where: { ids.contains($0.id) }) {
                    Button("Open") { model.open(hit) }
                    Button("Show in Finder") { model.reveal(path: hit.path) }
                    Button("Copy Path") { model.copyPath(hit.path) }
                }
            } primaryAction: { ids in
                if let hit = model.visibleHits.first(where: { ids.contains($0.id) }) { model.open(hit) }
            }
            .listStyle(.plain)
            .scrollContentBackground(.hidden)
            .clipShape(RoundedRectangle(cornerRadius: 14))
            .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.separator))
        }
    }
}

struct HitRow: View {
    let hit: Hit
    var body: some View {
        HStack(alignment: .top, spacing: 12) {
            Image(nsImage: NSWorkspace.shared.icon(forFile: hit.path)).resizable().frame(width: 32, height: 32)
            VStack(alignment: .leading, spacing: 3) {
                HStack {
                    Text(hit.filename).font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.text)
                    if !hit.location.isEmpty { Text(hit.location).font(.caption).foregroundStyle(Theme.accent) }
                }
                Text(hit.snippet.replacingOccurrences(of: "\n", with: " ")).font(.callout).foregroundStyle(Theme.secondary).lineLimit(2)
                Text(hit.folder).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.tertiary).lineLimit(1).truncationMode(.head)
            }
        }
        .padding(.vertical, 4)
    }
}

struct ChipLook: ViewModifier {
    let selected: Bool
    func body(content: Content) -> some View {
        content
            .font(.system(size: 12, weight: .medium))
            .lineLimit(1)
            .fixedSize()
            .foregroundStyle(selected ? Theme.accent : Theme.secondary)
            .padding(.horizontal, 12).padding(.vertical, 5)
            .background(Capsule().fill(selected ? Theme.selection : Theme.card))
            .overlay(Capsule().strokeBorder(selected ? Theme.accent.opacity(0.5) : Theme.separator))
    }
}

struct ChipStyle: ButtonStyle {
    let selected: Bool
    func makeBody(configuration: Configuration) -> some View {
        configuration.label
            .accessibilityAddTraits(selected ? .isSelected : [])
            .font(.system(size: 12, weight: .medium))
            .lineLimit(1)
            .fixedSize()
            .foregroundStyle(selected ? Theme.accent : Theme.secondary)
            .padding(.horizontal, 12).padding(.vertical, 5)
            .background(Capsule().fill(selected ? Theme.selection : Theme.card))
            .overlay(Capsule().strokeBorder(selected ? Theme.accent.opacity(0.5) : Theme.separator))
            .opacity(configuration.isPressed ? 0.7 : 1)
    }
}

// MARK: - Details

struct Inspector: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Text("Details").font(.headline).foregroundStyle(Theme.text)
            if let hit = model.selected {
                GlassCard {
                    VStack(alignment: .leading, spacing: 8) {
                        HStack(spacing: 10) {
                            Image(nsImage: NSWorkspace.shared.icon(forFile: hit.path)).resizable().frame(width: 40, height: 40)
                            Text(hit.filename).font(.system(size: 14, weight: .semibold)).foregroundStyle(Theme.text).lineLimit(2)
                        }
                        if !hit.location.isEmpty { Label(hit.location, systemImage: "location").font(.caption).foregroundStyle(Theme.accent) }
                        ScrollView { Text(hit.snippet).font(.callout).foregroundStyle(Theme.secondary).frame(maxWidth: .infinity, alignment: .leading).textSelection(.enabled) }
                            .frame(maxHeight: 130)
                        Text(hit.path).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.tertiary).textSelection(.enabled)
                        Text("\(ByteCountFormatter.string(fromByteCount: Int64(hit.size), countStyle: .file)) · \(hit.modified)")
                            .font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.tertiary)
                    }
                }
                VStack(spacing: 8) {
                    Button { model.open(hit) } label: { Label("Open", systemImage: "arrow.up.forward.app").frame(maxWidth: .infinity) }.glassButton(primary: true).accessibilityLabel("Open")
                    Button { model.reveal(path: hit.path) } label: { Label("Show in Finder", systemImage: "folder").frame(maxWidth: .infinity) }.glassButton().accessibilityLabel("Show in Finder")
                    Button { model.copyPath(hit.path) } label: { Label("Copy Path", systemImage: "doc.on.doc").frame(maxWidth: .infinity) }.glassButton().accessibilityLabel("Copy Path")
                    ShareLink(item: URL(fileURLWithPath: hit.path)) { Label("Share", systemImage: "square.and.arrow.up").frame(maxWidth: .infinity) }.glassButton().accessibilityLabel("Share")
                    Button { model.ask(about: hit) } label: {
                        Label("Ask Juno About This", systemImage: "sparkles").frame(maxWidth: .infinity)
                    }.glassButton().accessibilityLabel("Ask Juno About This")
                }
            } else {
                GlassCard {
                    VStack(spacing: 8) {
                        Image(systemName: "doc").font(.system(size: 40)).foregroundStyle(Theme.tertiary)
                        Text("Select a result to preview it").font(.callout).foregroundStyle(Theme.secondary)
                    }
                    .frame(maxWidth: .infinity, minHeight: 150)
                }
            }
            Spacer()
        }
        .padding(20)
        .background(Theme.bodyLight)
    }
}

// MARK: - Ask

struct AskPage: View {
    @Environment(AppModel.self) private var model
    @FocusState private var focused: Bool

    var body: some View {
        @Bindable var model = model
        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                Text("Ask Juno").font(.system(size: 28, weight: .bold)).foregroundStyle(Theme.text)
                HStack(spacing: 10) {
                    Image(systemName: "sparkles").foregroundStyle(Theme.secondary)
                    TextField("Ask about your files", text: $model.question)
                        .textFieldStyle(.plain).font(.system(size: 17)).focused($focused)
                        .onSubmit { model.submitAsk() }
                        .accessibilityLabel("Ask about your files")
                    if model.asking {
                        Button("Stop") { model.stopAsk() }.glassButton().accessibilityLabel("Stop")
                    } else {
                        Button("Ask") { model.submitAsk() }.glassButton(primary: true).accessibilityLabel("Ask")
                    }
                    if !model.chat.isEmpty { Button("New Chat") { model.newChat() }.glassButton().accessibilityLabel("New Chat") }
                }
                .padding(.horizontal, 16).padding(.vertical, 12)
                .background(RoundedRectangle(cornerRadius: 16).fill(Theme.card))
                .overlay(RoundedRectangle(cornerRadius: 16).strokeBorder(Theme.glassRim.opacity(0.6)))
                .shadow(color: Theme.shadow, radius: 10, y: 4)

                HStack(spacing: 6) {
                    Text("Answers come from \(model.providerName).").font(.caption).foregroundStyle(Theme.secondary)
                    Button("Change in Settings") { model.showSettings = true }.buttonStyle(.link).font(.caption)
                }
                if let scope = model.askScope {
                    HStack(spacing: 8) {
                        Label("Only in \((scope as NSString).lastPathComponent)", systemImage: "doc.text.magnifyingglass").font(.callout).foregroundStyle(Theme.secondary)
                        Button("Search All Files") { model.clearScope() }.glassButton().accessibilityLabel("Search All Files")
                    }
                }
                ForEach(model.chat) { turn in
                    TurnView(turn: turn, live: model.asking && turn.id == model.chat.last?.id)
                }
            }
            .padding(28)
        }
        .onAppear { focused = true }
    }
}

// MARK: - One question and its answer

struct TurnView: View {
    @Environment(AppModel.self) private var model
    let turn: ChatTurn
    let live: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            Text(turn.question).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.secondary)
            if let error = turn.error {
                GlassCard { Label(error, systemImage: "exclamationmark.triangle").foregroundStyle(Theme.text).textSelection(.enabled) }
                if error.contains("Allow sending passages") {
                    Button("Allow and Ask") { model.allowCloudAndRetry() }.glassButton(primary: true).accessibilityLabel("Allow and Ask")
                }
                Button("Open Settings") { model.showSettings = true }.glassButton().accessibilityLabel("Open Settings")
            } else if live && turn.text.isEmpty {
                HStack(spacing: 8) {
                    ProgressView().controlSize(.small)
                    Text(turn.status.isEmpty ? "Reading your files…" : turn.status).font(.callout).foregroundStyle(Theme.secondary)
                }
            }
            if turn.answer != nil || !turn.text.isEmpty {
                GlassCard {
                    VStack(alignment: .leading, spacing: 10) {
                        if let refused = turn.answer?.refused { Label(refused, systemImage: "hand.raised").foregroundStyle(Theme.secondary) }
                        Text(turn.answer?.answer ?? turn.text).font(.system(size: 15)).foregroundStyle(Theme.text).textSelection(.enabled)
                        if turn.stopped && turn.answer == nil { Text("Stopped").font(.caption).foregroundStyle(Theme.tertiary) }
                        if let answer = turn.answer {
                            Label(answer.grounded ? "Based on your files" : "Not fully backed by your files",
                                  systemImage: answer.grounded ? "checkmark.seal" : "exclamationmark.circle")
                                .font(.caption).foregroundStyle(answer.grounded ? Theme.secondary : Theme.accent)
                            ForEach(answer.flags, id: \.sentence) { f in
                                VStack(alignment: .leading, spacing: 2) {
                                    Label("Unverified: \(f.sentence)", systemImage: "questionmark.circle").font(.caption).foregroundStyle(Theme.accent)
                                    if !f.reasons.isEmpty { Text(f.reasons.joined(separator: " · ")).font(.caption2).foregroundStyle(Theme.tertiary) }
                                }
                            }
                        }
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
            }
            if let answer = turn.answer, !answer.citations.isEmpty {
                Text("Sources").font(.headline).foregroundStyle(Theme.text)
                ForEach(answer.citations) { c in
                    GlassCard {
                        VStack(alignment: .leading, spacing: 6) {
                            HStack {
                                Text("[\(c.number ?? c.n)]").font(.system(size: 12, weight: .bold, design: .monospaced)).foregroundStyle(Theme.accent)
                                Text(c.filename).font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                                Text(c.location).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.tertiary)
                                Spacer()
                                Button("Open") { model.open(path: c.path) }.glassButton().accessibilityLabel("Open")
                                Button("Show") { model.reveal(path: c.path) }.glassButton().accessibilityLabel("Show")
                            }
                            Text(c.text).font(.callout).foregroundStyle(Theme.secondary).lineLimit(4)
                        }
                    }
                }
            }
        }
    }
}

// MARK: - Recent

struct RecentPage: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text("Recent").font(.system(size: 28, weight: .bold)).foregroundStyle(Theme.text)
                Spacer()
                Button("Clear") { model.clearRecents() }.glassButton().accessibilityLabel("Clear").disabled(model.recents.isEmpty)
            }
            if model.recents.isEmpty {
                GlassCard {
                    VStack(spacing: 10) {
                        Image(systemName: "clock").font(.system(size: 34)).foregroundStyle(Theme.tertiary)
                        Text("No recent searches").font(.headline).foregroundStyle(Theme.text)
                        Text("Searches you run appear here.").font(.callout).foregroundStyle(Theme.secondary)
                    }
                    .frame(maxWidth: .infinity, minHeight: 200)
                }
                Spacer()
            } else {
                List(model.recents, id: \.self) { q in
                    Button { model.rerun(q) } label: { Label(q, systemImage: "magnifyingglass").frame(maxWidth: .infinity, alignment: .leading) }
                        .buttonStyle(.plain).foregroundStyle(Theme.text)
                }
                .listStyle(.plain).scrollContentBackground(.hidden)
                .clipShape(RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.separator))
            }
        }
        .padding(28)
    }
}

// MARK: - Folders

struct FoldersPage: View {
    @Environment(AppModel.self) private var model

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            HStack {
                Text("Folders").font(.system(size: 28, weight: .bold)).foregroundStyle(Theme.text)
                Spacer()
                Button("Update Index") { Task { await model.reindex() } }.glassButton().accessibilityLabel("Update Index").disabled(model.indexing || model.folders.isEmpty)
                Button("Add Folder…") { model.addFolder() }.glassButton(primary: true).accessibilityLabel("Add Folder…")
            }
            if model.indexing || !model.indexLine.isEmpty {
                HStack(spacing: 8) {
                    if model.indexing {
                        if let f = model.indexFraction { ProgressView(value: f).frame(width: 140) } else { ProgressView().controlSize(.small) }
                    }
                    Text(model.indexLine).font(.system(size: 12, design: .monospaced)).foregroundStyle(Theme.secondary)
                }
            }
            if model.folders.isEmpty {
                GlassCard {
                    VStack(spacing: 10) {
                        Image(systemName: "folder.badge.plus").font(.system(size: 34)).foregroundStyle(Theme.tertiary)
                        Text("No folders yet").font(.headline).foregroundStyle(Theme.text)
                        Text("Juno searches only the folders you add.").font(.callout).foregroundStyle(Theme.secondary)
                    }
                    .frame(maxWidth: .infinity, minHeight: 200)
                }
                Spacer()
            } else {
                List(model.folders, id: \.self) { path in
                    HStack {
                        Image(nsImage: NSWorkspace.shared.icon(forFile: path)).resizable().frame(width: 24, height: 24)
                        Text(path).font(.system(size: 12, design: .monospaced)).foregroundStyle(Theme.text).lineLimit(1).truncationMode(.head)
                        Spacer()
                        Button("Show") { model.reveal(path: path) }.glassButton().accessibilityLabel("Show")
                        Button("Remove") { model.removeFolder(path) }.glassButton().accessibilityLabel("Remove")
                    }
                    .padding(.vertical, 2)
                }
                .listStyle(.plain).scrollContentBackground(.hidden)
                .clipShape(RoundedRectangle(cornerRadius: 14))
                .overlay(RoundedRectangle(cornerRadius: 14).strokeBorder(Theme.separator))
            }
        }
        .padding(28)
    }
}
