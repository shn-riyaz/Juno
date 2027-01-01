import AppKit
import ServiceManagement
import SwiftUI

enum Page: String, CaseIterable, Identifiable {
    case search = "Search", ask = "Ask Juno", recent = "Recent", folders = "Folders", settings = "Settings"
    var id: String { rawValue }
    var symbol: String {
        switch self {
        case .search: "magnifyingglass"
        case .ask: "sparkles"
        case .recent: "clock"
        case .folders: "folder"
        case .settings: "gearshape"
        }
    }
}

enum Filter: String, CaseIterable {
    case all = "All", documents = "Documents", images = "Images", code = "Code"

    func matches(_ hit: Hit) -> Bool {
        let ext = hit.fileType.lowercased().trimmingCharacters(in: CharacterSet(charactersIn: "."))
        switch self {
        case .all: return true
        case .documents: return ["pdf", "doc", "docx", "txt", "md", "rtf", "pages", "ppt", "pptx", "xls", "xlsx", "csv", "key", "numbers", "html"].contains(ext)
        case .images: return ["png", "jpg", "jpeg", "gif", "heic", "tiff", "bmp", "webp"].contains(ext)
        case .code: return ["swift", "rs", "py", "js", "ts", "tsx", "jsx", "go", "java", "c", "h", "cpp", "rb", "sh", "json", "toml", "yaml", "yml", "css"].contains(ext)
        }
    }
}

enum SortOrder: String, CaseIterable { case relevance = "Relevance", name = "Name", modified = "Date Modified", size = "Size" }

@MainActor @Observable
final class AppModel {
    static weak var current: AppModel?
    var page: Page? = .search
    var query = ""
    var filter: Filter = .all
    var sort: SortOrder = .relevance
    var hits: [Hit] = []
    var selected: Hit?
    var searching = false
    var searched = false
    var notice: String?
    var focusTick = 0
    var showSettings = false
    var settingsTab = "general"
    var showInspector = true

    var question = ""
    var asking = false
    var chat: [ChatTurn] = []
    var answer: Answer? { chat.last?.answer }
    var askError: String? { chat.last?.error }
    var askScope: String?
    private var askId = 0
    private var searchId = 0
    var indexFraction: Double?
    var indexNotice: (title: String, text: String)?
    private var indexWaiters: [CheckedContinuation<Void, Never>] = []
    @ObservationIgnored private lazy var serve = ServeClient(onEvent: { [weak self] in self?.handle($0) }, onExit: { [weak self] in self?.serveEnded() })

    var modelFiles: [ModelFile] = []
    var modelProgress: [String: String] = [:]
    var modelError: String?
    var savedKeys: Set<String> = []
    var keyError: String?
    var connectTools: [ConnectTool] = []
    var connectError: String?

    var settings: [String: Any] = [:]
    var folders: [String] { settings["tracked_folders"] as? [String] ?? [] }
    var indexing = false
    private var watching = false
    var showSetup = false
    var requiredModels: [String] = []
    var modelsReady: Bool { requiredModels.allSatisfy { key in modelFiles.first { $0.key == key }?.installed ?? false } }
    var modelsDownloading: Bool { requiredModels.contains { modelProgress[$0] != nil } }
    var setupLoaded = false
    var prerequisitesMet: Bool { setupLoaded && databaseReady && !folders.isEmpty && modelsReady }
    var setupComplete: Bool { setupLoaded && databaseReady && !folders.isEmpty && !indexing && indexLine == "Index is up to date" && modelsReady }
    var databaseReady: Bool {
        let home = ProcessInfo.processInfo.environment["JUNO_HOME"] ?? NSHomeDirectory() + "/Library/Application Support/Juno"
        return FileManager.default.fileExists(atPath: home + "/index.sqlite")
    }
    var indexLine = ""
    var isBusy: Bool { indexing || !modelProgress.isEmpty }

    var recents: [String] = UserDefaults.standard.stringArray(forKey: "recents") ?? []
    var providerName: String {
        switch settings["provider"] as? String ?? "local" {
        case "claude_code": "Claude Code"
        case "codex": "Codex"
        case "anthropic": "Anthropic"
        case "openai": "OpenAI"
        case "compatible": "your compatible server"
        default: "this Mac"
        }
    }
    var appearance: String { settings["theme"] as? String ?? "system" }

    private var searchTask: Task<Void, Never>?

    var visibleHits: [Hit] {
        let list = hits.filter { filter.matches($0) }
        switch sort {
        case .relevance: return list
        case .name: return list.sorted { $0.filename.localizedStandardCompare($1.filename) == .orderedAscending }
        case .modified: return list.sorted { $0.modified > $1.modified }
        case .size: return list.sorted { $0.size > $1.size }
        }
    }

    func start() {
        AppModel.current = self
        Task {
            await reloadSettings()
            applyAppearance()
            guard !settings.isEmpty else { notice = "Juno's search engine couldn't start. Reinstall Juno to repair it."; return }
            await loadSetup()
            if !prerequisitesMet || !UserDefaults.standard.bool(forKey: "setup_finished_v2") { showSetup = true }
            if !showSetup { startContinuousIndexing() }
            await applyLaunchState()
        }
    }

    /// `JUNO_OPEN=search:budget`, `ask`, `recent`, `folders` or `settings` opens that screen at launch (used for UI checks).
    private func applyLaunchState() async {
        guard let spec = ProcessInfo.processInfo.environment["JUNO_OPEN"] else { return }
        let parts = spec.split(separator: ":", maxSplits: 1).map(String.init)
        switch parts.first {
        case "search":
            if parts.count > 1 { query = parts[1]; await runSearch(parts[1]) }
        case "ask":
            page = .ask
            if parts.count > 1 { question = parts[1]; submitAsk() }
        case "recent": page = .recent
        case "folders": page = .folders
        case "settings": if parts.count > 1 { settingsTab = parts[1] }; showSettings = true
        case "setup": showSetup = true
        default: break
        }
    }

    // MARK: Search

    func queryChanged() {
        searchTask?.cancel()
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { hits = []; searched = false; selected = nil; notice = nil; return }
        searchTask = Task {
            try? await Task.sleep(for: .milliseconds(300))
            if !Task.isCancelled { await runSearch(q) }
        }
    }

    /// Names and text come back first, then the same search with meaning replaces them. An older search is cancelled.
    func runSearch(_ q: String) async {
        serve.cancel(searchId)
        searching = true
        searchId = serve.send("search", ["query": q, "limit": 60])
        if searchId == 0 { searching = false; notice = "Juno's search engine is missing from the app." }
        searchQuery = q
    }

    private var searchQuery = ""

    private func finishSearch(_ found: [Hit], final: Bool) {
        hits = found
        searched = true
        notice = found.first?.notes?.first.map { note -> String in
            let text = note.trimmingCharacters(in: CharacterSet(charactersIn: ". "))
            return "\(text). Showing keyword matches."
        }
        if selected == nil || !found.contains(where: { $0.id == selected?.id }) { selected = visibleHits.first }
        if final { remember(searchQuery) }
    }

    func submitSearch() {
        searchTask?.cancel()
        let q = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty else { return }
        searchTask = Task { await runSearch(q) }
    }

    private func remember(_ q: String) {
        recents.removeAll { $0 == q }
        recents.insert(q, at: 0)
        recents = Array(recents.prefix(30))
        UserDefaults.standard.set(recents, forKey: "recents")
    }

    func clearRecents() {
        recents = []
        UserDefaults.standard.removeObject(forKey: "recents")
    }

    func rerun(_ q: String) {
        page = .search
        query = q
        focusTick += 1
        submitSearch()
    }

    // MARK: Ask

    func submitAsk() {
        let q = question.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !q.isEmpty, !asking else { return }
        let history = chat.flatMap { turn -> [[String: String]] in
            guard let a = turn.answer?.answer, !a.isEmpty else { return [] }
            return [["role": "user", "content": turn.question], ["role": "assistant", "content": a]]
        }
        chat.append(ChatTurn(question: q))
        question = ""
        asking = true
        var request: [String: Any] = ["question": q, "history": history]
        if let scope = askScope { request["scope"] = scope }
        askId = serve.send("ask", request)
        if askId == 0 { finishAsk(error: "Juno's search engine is missing from the app.") }
    }

    /// The engine refuses a cloud answer until the user has agreed that passages of their files go to that service.
    func allowCloudAndRetry() {
        guard let kind = settings["provider"] as? String, let turn = chat.last else { return }
        let question = turn.question
        chat.removeLast()
        Task {
            var allowed = settings["cloud_ok"] as? [String] ?? []
            if !allowed.contains(kind) { allowed.append(kind) }
            await save(["cloud_ok": allowed])
            self.question = question
            submitAsk()
        }
    }

    func stopAsk() {
        serve.cancel(askId)
        if !chat.isEmpty { chat[chat.count - 1].stopped = true }
    }

    func newChat() {
        if asking { stopAsk() }
        chat = []
        askScope = nil
    }

    private func finishAsk(error: String? = nil) {
        asking = false
        if let error, !chat.isEmpty { chat[chat.count - 1].error = Engine.friendly(error) }
    }

    func ask(about hit: Hit) {
        question = "Summarize \(hit.filename)"
        askScope = hit.path
        chat = []
        page = .ask
        submitAsk()
    }

    func clearScope() { askScope = nil }

    // MARK: Models, keys, connections

    func loadModels() async {
        do { modelFiles = try await Engine.models(); modelError = nil } catch { modelError = error.localizedDescription }
    }

    func download(_ key: String) {
        guard modelProgress[key] == nil else { return }
        modelProgress[key] = "Starting…"
        Task {
            let activity = ProcessInfo.processInfo.beginActivity(options: .userInitiated, reason: "Downloading a model")
            defer { modelProgress[key] = nil; ProcessInfo.processInfo.endActivity(activity) }
            do { try await Engine.downloadModel(key) { line in Task { @MainActor in self.modelProgress[key] = line } } }
            catch { modelError = error.localizedDescription }
            await loadModels()
            serve.send("index", ["background": true])
        }
    }

    func remove(_ key: String) {
        Task {
            do { try await Engine.removeModel(key) } catch { modelError = error.localizedDescription }
            await loadModels()
        }
    }

    func loadKeys() async {
        var found: Set<String> = []
        for name in ["anthropic", "openai", "compatible"] where await Engine.hasKey(name) { found.insert(name) }
        savedKeys = found
    }

    func saveKey(_ name: String, _ value: String) async {
        do { try await Engine.putKey(name, value); keyError = nil } catch { keyError = error.localizedDescription }
        await loadKeys()
    }

    func deleteKey(_ name: String) async {
        do { try await Engine.deleteKey(name); keyError = nil } catch { keyError = error.localizedDescription }
        await loadKeys()
    }

    func loadConnections() async {
        do { connectTools = try await Engine.connectTools().filter(\.found); connectError = nil } catch { connectError = error.localizedDescription }
    }

    func setConnection(_ tool: ConnectTool, on: Bool) {
        Task {
            do { try await Engine.connect(on ? "add" : "remove", tool.id); connectError = nil } catch { connectError = error.localizedDescription }
            await loadConnections()
        }
    }

    // MARK: Files

    func open(_ hit: Hit) { NSWorkspace.shared.open(URL(fileURLWithPath: hit.path)) }
    func open(path: String) { NSWorkspace.shared.open(URL(fileURLWithPath: path)) }
    func reveal(path: String) { NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)]) }

    func copyPath(_ path: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(path, forType: .string)
    }

    // MARK: Folders and indexing

    /// Copies the models shipped inside the app into Juno's data folder so nothing needs downloading.
    nonisolated static func seedBundledModels() {
        let fm = FileManager.default
        guard let src = Bundle.main.resourceURL?.appendingPathComponent("models"),
              let names = try? fm.contentsOfDirectory(atPath: src.path) else { return }
        let home = ProcessInfo.processInfo.environment["JUNO_HOME"] ?? NSHomeDirectory() + "/Library/Application Support/Juno"
        let dest = URL(fileURLWithPath: home).appendingPathComponent("models")
        try? fm.createDirectory(at: dest, withIntermediateDirectories: true)
        for name in names {
            let target = dest.appendingPathComponent(name)
            if fm.fileExists(atPath: target.path) { continue }
            let tmp = dest.appendingPathComponent(".seed-\(name)")
            try? fm.removeItem(at: tmp)
            if (try? fm.copyItem(at: src.appendingPathComponent(name), to: tmp)) != nil { try? fm.moveItem(at: tmp, to: target) }
        }
    }

    func loadSetup() async {
        await Task.detached { AppModel.seedBundledModels() }.value
        requiredModels = await Engine.firstRunModels()
        await loadModels()
        setupLoaded = true
    }

    func finishSetup() {
        UserDefaults.standard.set(true, forKey: "setup_finished_v2")
        showSetup = false
        startContinuousIndexing()
    }

    func dismissSetup() { showSetup = false; startContinuousIndexing() }

    func downloadRequiredModels() {
        for key in requiredModels where !(modelFiles.first { $0.key == key }?.installed ?? false) { download(key) }
    }

    func addFolder() {
        let panel = NSOpenPanel()
        panel.canChooseDirectories = true
        panel.canChooseFiles = false
        panel.allowsMultipleSelection = true
        panel.prompt = "Add"
        panel.message = "Choose folders for Juno to search."
        guard panel.runModal() == .OK else { return }
        addFolders(panel.urls.map(\.path))
    }

    func addFolders(_ paths: [String]) {
        let added = paths.filter { !folders.contains($0) }
        guard !added.isEmpty else { return }
        Task { await addFoldersNow(added) }
    }

    func addFoldersNow(_ added: [String]) async {
        await save(["tracked_folders": folders + added])
        await reindex()
    }

    func removeFolder(_ path: String) { Task { await removeFolderNow(path) } }

    func removeFolderNow(_ path: String) async {
        await save(["tracked_folders": folders.filter { $0 != path }])
        await reindex()
    }

    /// The engine watches the folders and starts a background run after changes; this starts the first one.
    func startContinuousIndexing() {
        guard !watching else { return }
        watching = true
        serve.send("watch")
        if !folders.isEmpty, settings["auto_index"] as? Bool ?? true { serve.send("index", ["background": true]) }
    }

    func reindex() async {
        if !indexing { indexing = true; indexLine = "Starting…" }
        serve.send("watch")
        serve.send("index", ["background": false])
        await withCheckedContinuation { indexWaiters.append($0) }
    }

    private func serveEnded() {
        watching = false
        if asking { finishAsk(error: "Juno's engine stopped. Try again.") }
        searching = false
        if indexing { indexing = false; indexLine = "Indexing stopped — try Update Index"; resumeIndexWaiters() }
    }

    private func resumeIndexWaiters() {
        let waiting = indexWaiters
        indexWaiters = []
        waiting.forEach { $0.resume() }
    }

    private func decode<T: Decodable>(_ type: T.Type, _ object: Any?) -> T? {
        guard let object, JSONSerialization.isValidJSONObject(object), let data = try? JSONSerialization.data(withJSONObject: object) else { return nil }
        return try? JSONDecoder().decode(T.self, from: data)
    }

    private func handle(_ event: ServeClient.Event) {
        let id = event["id"] as? Int ?? 0
        switch event["type"] as? String ?? "" {
        case "results" where id == searchId:
            finishSearch(decode([Hit].self, event["results"]) ?? [], final: event["phase"] as? String == "meaning")
        case "done" where id == searchId:
            searching = false
            if searched == false || hits.isEmpty { searched = true }
            if let q = Optional(searchQuery), !hits.isEmpty { remember(q) }
        case "error" where id == searchId:
            searching = false
            notice = event["message"] as? String
        case "token" where id == askId:
            if !chat.isEmpty { chat[chat.count - 1].text += event["text"] as? String ?? "" }
        case "status" where id == askId:
            if !chat.isEmpty { chat[chat.count - 1].status = event["text"] as? String ?? "" }
        case "answer" where id == askId:
            if !chat.isEmpty, let a = decode(Answer.self, event["answer"]) {
                if let e = a.error { chat[chat.count - 1].error = Engine.friendly(e) } else { chat[chat.count - 1].answer = a }
            }
        case "error" where id == askId:
            finishAsk(error: event["message"] as? String ?? "The answer failed.")
        case "done" where id == askId:
            asking = false
        case "progress":
            indexing = true
            indexLine = [event["label"] as? String, event["count"] as? String].compactMap { $0 }.filter { !$0.isEmpty }.joined(separator: " · ")
            indexFraction = event["fraction"] as? Double
        case "indexed":
            indexing = false
            indexFraction = nil
            let state = event["state"] as? String ?? ""
            indexLine = state.hasPrefix("Up to date") ? "Index is up to date" : state
            if let n = event["notice"] as? [String: String], let title = n["title"], let text = n["text"] { indexNotice = (title, text); Notifier.post(title, text) }
            resumeIndexWaiters()
            if !query.isEmpty { submitSearch() }
        case "warning":
            notice = event["message"] as? String
        default: break
        }
    }

    func shutdown() { serve.stop() }

    // MARK: Settings

    func reloadSettings() async {
        if let s = try? await Engine.settings() { settings = s }
    }

    func save(_ changes: [String: Any]) async {
        do { settings = try await Engine.set(changes) } catch { notice = error.localizedDescription }
        applyAppearance()
    }

    func applyAppearance() {
        switch appearance {
        case "dark": NSApp.appearance = NSAppearance(named: .darkAqua)
        case "light": NSApp.appearance = NSAppearance(named: .aqua)
        default: NSApp.appearance = nil
        }
    }

    var launchAtLogin: Bool { SMAppService.mainApp.status == .enabled }

    func setLaunchAtLogin(_ on: Bool) {
        do { if on { try SMAppService.mainApp.register() } else { try SMAppService.mainApp.unregister() } }
        catch { notice = error.localizedDescription }
    }
}
