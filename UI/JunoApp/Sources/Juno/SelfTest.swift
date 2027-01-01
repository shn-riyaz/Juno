import AppKit
import Foundation

/// `Juno --selftest`: plays user scenarios against the real engine and prints a scored report.
@MainActor
enum SelfTest {
    private static var rows: [(String, String, Bool, String)] = []

    private static func check(_ persona: String, _ name: String, _ ok: Bool, _ detail: String = "") {
        rows.append((persona, name, ok, detail))
    }

    /// A search now answers through the engine process: wait for it to finish.
    private static func settle(_ model: AppModel) async {
        try? await Task.sleep(for: .milliseconds(200))
        while model.searching { try? await Task.sleep(for: .milliseconds(100)) }
    }

    static func run() async -> Int32 {
        let env = ProcessInfo.processInfo.environment
        guard let docs = env["JUNO_TEST_DOCS"] else { print("JUNO_TEST_DOCS missing"); return 2 }
        let model = AppModel()
        await model.reloadSettings()

        // Maya: opens Juno for the first time
        check("Maya (first launch)", "starts with no folders", model.folders.isEmpty, "\(model.folders)")
        check("Maya (first launch)", "settings load from the engine", !model.settings.isEmpty)
        model.query = "budget"; await model.runSearch("budget"); await settle(model)
        check("Maya (first launch)", "searching before indexing doesn't crash", model.hits.isEmpty)
        await model.addFoldersNow([docs])
        check("Maya (first launch)", "adding a folder saves it", model.folders == [docs], "\(model.folders)")
        check("Maya (first launch)", "indexing finishes with a message", !model.indexing && !model.indexLine.isEmpty, model.indexLine)

        // Dev: looks up documents and code
        model.query = "budget"; await model.runSearch("budget"); await settle(model)
        check("Dev (searcher)", "finds a file by words in it", model.hits.contains { $0.filename == "budget.txt" }, "\(model.hits.map(\.filename))")
        check("Dev (searcher)", "first result is selected for the inspector", model.selected?.filename == "budget.txt")
        check("Dev (searcher)", "result shows a location and snippet", model.hits.first.map { !$0.location.isEmpty && $0.snippet.contains("budget") } ?? false)
        model.filter = .images
        check("Dev (searcher)", "Images filter hides text files", model.visibleHits.isEmpty)
        model.filter = .documents
        check("Dev (searcher)", "Documents filter keeps text files", !model.visibleHits.isEmpty)
        model.filter = .all
        model.query = "plan"; await model.runSearch("plan"); await settle(model)
        model.sort = .name
        let names = model.visibleHits.map(\.filename)
        check("Dev (searcher)", "sorting by name orders results", names == names.sorted { $0.localizedStandardCompare($1) == .orderedAscending }, "\(names)")
        model.sort = .relevance
        check("Dev (searcher)", "recent searches are remembered", model.recents.contains("budget") && model.recents.first == "plan", "\(model.recents)")
        if let hit = model.hits.first { model.copyPath(hit.path); check("Dev (searcher)", "Copy Path puts the path on the clipboard", NSPasteboard.general.string(forType: .string) == hit.path) }
        model.query = "zzzzqqqq"; await model.runSearch("zzzzqqqq"); await settle(model)
        check("Dev (searcher)", "a search with no match shows an empty state", model.hits.isEmpty && model.searched)
        model.query = "budget  "; model.submitSearch(); try? await Task.sleep(for: .seconds(2))
        check("Dev (searcher)", "extra spaces still find results", !model.hits.isEmpty)

        // Priya: asks questions
        await model.save(["provider": "compatible", "compatible_base_url": "http://127.0.0.1:\(env["JUNO_TEST_PORT"] ?? "0")/v1", "model": "test"])
        model.question = "How much does the marketing budget grow?"
        model.submitAsk()
        while model.asking { try? await Task.sleep(for: .milliseconds(100)) }
        check("Priya (asker)", "gets an answer", model.answer?.answer.isEmpty == false, model.askError ?? model.answer?.answer ?? "")
        check("Priya (asker)", "answer cites a source file", model.answer?.citations.contains { $0.filename == "budget.txt" } ?? false, "\(model.answer?.citations.map(\.filename) ?? [])")
        check("Priya (asker)", "answer is marked as grounded", model.answer?.grounded == true)
        if let hit = model.hits.first(where: { $0.filename == "budget.txt" }) {
            model.ask(about: hit)
            while model.asking { try? await Task.sleep(for: .milliseconds(100)) }
            check("Priya (asker)", "Ask About This limits the answer to that file", model.askScope == hit.path && model.answer != nil, model.askError ?? "")
            model.clearScope()
            check("Priya (asker)", "scope can be cleared", model.askScope == nil)
        }
        await model.save(["provider": "anthropic"])
        await model.loadKeys()
        if !model.savedKeys.contains("anthropic") {
            model.question = "How much does the marketing budget grow?"; model.submitAsk()
            while model.asking { try? await Task.sleep(for: .milliseconds(100)) }
            check("Priya (asker)", "a cloud service needs consent, then a key, each with a clear message", (model.askError ?? "").contains("Allow sending passages"), model.askError ?? "answer: \(model.answer?.answer ?? "nil") refused: \(model.answer?.refused ?? "-")")
        }

        if model.askError?.contains("Allow sending passages") == true {
            model.allowCloudAndRetry()
            try? await Task.sleep(for: .seconds(1))
            while model.asking { try? await Task.sleep(for: .milliseconds(100)) }
            check("Priya (asker)", "after consent, a missing key is said plainly", (model.askError ?? "").lowercased().contains("key"), model.askError ?? "")
            await model.save(["cloud_ok": []])
        }

        // Sam: privacy and settings
        await model.save(["theme": "dark"]); await model.reloadSettings()
        check("Sam (settings)", "theme setting round-trips", model.appearance == "dark")
        await model.save(["theme": "system"])
        await model.save(["auto_index": false]); await model.reloadSettings()
        check("Sam (settings)", "toggle setting round-trips", model.settings["auto_index"] as? Bool == false)
        await model.save(["auto_index": true])
        let hadKey = await Engine.hasKey("openai")
        if !hadKey {
            await model.saveKey("openai", "sk-selftest-0000")
            check("Sam (settings)", "API key saves to the Keychain", model.savedKeys.contains("openai"), model.keyError ?? "")
            await model.deleteKey("openai")
            check("Sam (settings)", "API key can be removed", !model.savedKeys.contains("openai"))
        }
        await model.removeFolderNow(docs)
        check("Sam (settings)", "removing a folder stops tracking it", model.folders.isEmpty)
        await model.runSearch("budget"); await settle(model)
        check("Sam (settings)", "removed folder's files leave the results", model.hits.isEmpty, "\(model.hits.map(\.filename))")

        // Lee: power user with AI tools and models
        await model.loadModels()
        check("Lee (power user)", "model list loads", model.modelFiles.count >= 3 && model.modelError == nil, model.modelError ?? "")
        check("Lee (power user)", "search model is offered for download", model.modelFiles.first { $0.key == "embed-text" }?.downloadable == true)
        check("Lee (power user)", "the search engine is offered for download on this Mac", model.modelFiles.first { $0.key == "engine" }?.downloadable == true)
        await model.loadConnections()
        check("Lee (power user)", "AI tool list loads without error", model.connectError == nil, model.connectError ?? "")
        check("Lee (power user)", "only tools found on this Mac are listed", model.connectTools.allSatisfy(\.found))

        // Updates: only the exact Apple-silicon DMG, with its published checksum
        let sha = String(repeating: "a", count: 64)
        func release(_ assets: [[String: Any]]) -> Data {
            try! JSONSerialization.data(withJSONObject: ["tag_name": "v9.9.9", "assets": assets])
        }
        func asset(_ name: String, digest: String?) -> [String: Any] {
            var a: [String: Any] = ["name": name, "browser_download_url": "https://github.com/shn-riyaz/Juno/releases/download/v9.9.9/\(name)"]
            if let digest { a["digest"] = digest }
            return a
        }
        check("Updates", "the exact arm64 DMG with a checksum is accepted", Updater.parse(release([asset("Juno-9.9.9-macos-arm64.dmg", digest: "sha256:" + sha)]))?.sha256 == sha)
        check("Updates", "the universal DMG is not taken for it", Updater.parse(release([asset("Juno-9.9.9-macos-universal.dmg", digest: "sha256:" + sha)])) == nil)
        check("Updates", "a DMG without a published checksum is refused", Updater.parse(release([asset("Juno-9.9.9-macos-arm64.dmg", digest: nil)])) == nil)
        check("Updates", "a DMG of another version is refused", Updater.parse(release([asset("Juno-9.9.8-macos-arm64.dmg", digest: "sha256:" + sha)])) == nil)

        // Report
        var passed = 0
        var last = ""
        for (persona, name, ok, detail) in rows {
            if persona != last { print("\n\(persona)"); last = persona }
            print("  \(ok ? "PASS" : "FAIL")  \(name)\(ok || detail.isEmpty ? "" : "  → \(detail)")")
            if ok { passed += 1 }
        }
        let score = Double(passed) / Double(max(rows.count, 1)) * 10
        print("\nFunctional: \(passed)/\(rows.count)  score \(String(format: "%.1f", score))/10")
        return passed == rows.count ? 0 : 1
    }
}
