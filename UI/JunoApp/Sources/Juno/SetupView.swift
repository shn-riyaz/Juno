import SwiftUI

/// First-run setup: creates the search database, picks folders, builds the index and reports which models are usable.
struct SetupView: View {
    @Environment(AppModel.self) private var model
    @State private var picked: Set<String> = []
    @State private var started = false

    private var suggestions: [String] {
        ["Documents", "Desktop", "Downloads"].map { NSHomeDirectory() + "/" + $0 }
            .filter { FileManager.default.fileExists(atPath: $0) }
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 18) {
            Text("Set up Juno").font(.system(size: 22, weight: .semibold)).foregroundStyle(Theme.text)
            Text("Juno builds a private search index on this Mac. Nothing leaves your Mac unless you add an AI key.")
                .font(.system(size: 13)).foregroundStyle(Theme.secondary).fixedSize(horizontal: false, vertical: true)

            step("1", "Search database", model.databaseReady ? "Created" : "Created when indexing starts", done: model.databaseReady)

            VStack(alignment: .leading, spacing: 8) {
                step("2", "Folders to search", picked.isEmpty && model.folders.isEmpty ? "Choose at least one" : "\((model.folders.isEmpty ? Array(picked) : model.folders).count) selected", done: !model.folders.isEmpty)
                if model.folders.isEmpty {
                    ForEach(suggestions, id: \.self) { path in
                        Toggle((path as NSString).lastPathComponent, isOn: Binding(get: { picked.contains(path) }, set: { on in if on { picked.insert(path) } else { picked.remove(path) } }))
                            .padding(.leading, 34)
                    }
                    Button("Choose Other Folder…") { model.addFolder() }.glassButton().padding(.leading, 34)
                }
            }

            VStack(alignment: .leading, spacing: 6) {
                step("3", "Index your files", model.indexing ? "Indexing…" : (model.indexLine.isEmpty ? "Not started" : model.indexLine), done: !model.indexing && model.indexLine == "Index is up to date")
                if model.indexing {
                    ProgressView().progressViewStyle(.linear).tint(Theme.accent).padding(.leading, 34)
                    Text(model.indexLine).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.secondary).lineLimit(1).padding(.leading, 34)
                }
            }

            VStack(alignment: .leading, spacing: 8) {
                step("4", "Models", modelDetail, done: model.modelsReady)
                ForEach(model.modelFiles.filter(\.downloadable)) { file in
                    modelRow(file).padding(.leading, 34)
                }
                if model.modelFiles.contains(where: { $0.downloadable && !$0.installed }) {
                    Button("Download All Models") { for f in model.modelFiles where f.downloadable && !f.installed { model.download(f.key) } }
                        .glassButton().padding(.leading, 34).accessibilityLabel("Download All Models")
                }
                if let err = model.modelError, !model.modelsDownloading, !model.modelsReady {
                    Text(err).font(.system(size: 12)).foregroundStyle(Theme.secondary).padding(.leading, 34)
                    Button("Retry Download") { model.modelError = nil; model.downloadRequiredModels() }.glassButton().padding(.leading, 34)
                }
            }

            Text("Setup stays open until the required models and the first index are finished. Optional models can be added later in Settings → Models. Answers on this Mac also need Windows-only components, so for answers add an AI key in Settings afterwards.")
                .font(.system(size: 12)).foregroundStyle(Theme.secondary).fixedSize(horizontal: false, vertical: true)

            HStack {
                Button("Later") { model.dismissSetup() }.glassButton().accessibilityLabel("Later")
                Spacer()
                if model.folders.isEmpty {
                    Button("Start Setup") { Task { await model.addFoldersNow(Array(picked)); model.startContinuousIndexing() }; model.downloadRequiredModels() }
                        .glassButton(primary: true).disabled(picked.isEmpty).accessibilityLabel("Start Setup")
                } else {
                    Button("Done") { model.finishSetup() }.glassButton(primary: true).disabled(!model.setupComplete)
                        .accessibilityLabel("Done").keyboardShortcut(.defaultAction)
                }
            }
        }
        .padding(24)
        .frame(width: 560)
        .background(Theme.body)
        .task {
            picked = Set(suggestions.prefix(2))
            await model.loadSetup()
            guard !model.folders.isEmpty else { return }
            model.downloadRequiredModels()
            model.startContinuousIndexing()
        }
    }

    private func modelRow(_ file: ModelFile) -> some View {
        let required = model.requiredModels.contains(file.key)
        return VStack(alignment: .leading, spacing: 4) {
            HStack {
                VStack(alignment: .leading, spacing: 1) {
                    Text(file.label).font(.system(size: 13)).foregroundStyle(Theme.text)
                    Text("\(ByteCountFormatter.string(fromByteCount: Int64(file.size), countStyle: .file)) · \(required ? "Required" : "Optional")")
                        .font(.system(size: 11)).foregroundStyle(Theme.secondary)
                }
                Spacer()
                if file.installed {
                    Label("Installed", systemImage: "checkmark.circle").font(.system(size: 12)).foregroundStyle(Theme.secondary)
                } else if model.modelProgress[file.key] != nil {
                    Text("Downloading").font(.system(size: 12)).foregroundStyle(Theme.secondary)
                } else {
                    Button("Download") { model.download(file.key) }.glassButton().accessibilityLabel("Download \(file.label)")
                }
            }
            if let line = model.modelProgress[file.key] {
                ProgressView().progressViewStyle(.linear).tint(Theme.accent)
                Text(line).font(.system(size: 11, design: .monospaced)).foregroundStyle(Theme.secondary).lineLimit(1)
            }
        }
        .accessibilityElement(children: .contain)
    }

    private var modelDetail: String {
        if model.modelsReady { return "Installed" }
        if model.modelsDownloading { return "Downloading…" }
        let size = model.requiredModels.compactMap { k in model.modelFiles.first { $0.key == k }?.size }.reduce(0, +)
        return size > 0 ? "Downloads \(ByteCountFormatter.string(fromByteCount: Int64(size), countStyle: .file)) once" : "Waiting to start"
    }

    private func step(_ n: String, _ title: String, _ detail: String, done: Bool) -> some View {
        HStack(alignment: .top, spacing: 12) {
            Image(systemName: done ? "checkmark.circle.fill" : "circle")
                .foregroundStyle(done ? Theme.accent : Theme.secondary).frame(width: 22)
                .accessibilityLabel(done ? "Done" : "Not done")
            VStack(alignment: .leading, spacing: 2) {
                Text("\(n). \(title)").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                Text(detail).font(.system(size: 12)).foregroundStyle(Theme.secondary).fixedSize(horizontal: false, vertical: true)
            }
        }
        .accessibilityElement(children: .combine)
    }
}
