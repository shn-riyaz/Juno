import Foundation

/// One passage of a file that matched a search.
struct Hit: Identifiable, Hashable, Decodable {
    let segmentId: Int
    let path: String
    let filename: String
    let folder: String
    let kind: String
    let fileType: String
    let location: String
    let snippet: String
    let score: Double
    let size: Int
    let modified: String
    let notes: [String]?

    var id: Int { segmentId }

    enum CodingKeys: String, CodingKey {
        case segmentId = "segment_id", path, filename, folder, kind, fileType = "file_type", location, snippet, score, size, modified, notes
    }
}

struct Citation: Identifiable, Hashable, Decodable {
    let n: Int
    let number: Int?
    let path: String
    let filename: String
    let location: String
    let text: String
    var id: Int { n }
}

struct Flag: Hashable, Decodable {
    let sentence: String
    let reasons: [String]
}

struct Answer: Decodable {
    let answer: String
    let citations: [Citation]
    let grounded: Bool
    let flags: [Flag]
    let refused: String?
    let error: String?

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: Keys.self)
        answer = (try? c.decode(String.self, forKey: .answer)) ?? ""
        citations = (try? c.decode([Citation].self, forKey: .citations)) ?? []
        grounded = (try? c.decode(Bool.self, forKey: .grounded)) ?? false
        flags = (try? c.decode([Flag].self, forKey: .flags)) ?? []
        refused = try? c.decode(String.self, forKey: .refused)
        error = try? c.decode(String.self, forKey: .error)
    }

    enum Keys: String, CodingKey { case answer, citations, grounded, flags, refused, error }
}

final class LockedData: @unchecked Sendable {
    private let lock = NSLock()
    private var data = Data()
    func append(_ more: Data) { lock.lock(); data.append(more); lock.unlock() }
    var value: Data { lock.lock(); defer { lock.unlock() }; return data }
}

final class LockedFlag: @unchecked Sendable {
    private let lock = NSLock()
    private var flag = false
    func set() { lock.lock(); flag = true; lock.unlock() }
    var value: Bool { lock.lock(); defer { lock.unlock() }; return flag }
}

final class LockedText: @unchecked Sendable {
    private let lock = NSLock()
    private var text = ""
    func append(_ more: String) { lock.lock(); text += more; lock.unlock() }
    var value: String { lock.lock(); defer { lock.unlock() }; return text }
}

struct EngineError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

/// Runs the bundled `juno-rs` engine: search, indexing, settings and answers all come from Juno's Rust core.
struct Engine {
    static var binary: URL? {
        if let override = ProcessInfo.processInfo.environment["JUNO_RS"] { return URL(fileURLWithPath: override) }
        let bundled = Bundle.main.bundleURL.appendingPathComponent("Contents/Helpers/juno-rs")
        return FileManager.default.isExecutableFile(atPath: bundled.path) ? bundled : nil
    }

    /// Runs the engine and returns stdout. `onLine` receives each stderr line as the engine writes it.
    /// The process runs off Swift's task pool, stops if the calling task is cancelled, and is ended after `timeout` seconds.
    @discardableResult
    static func run(_ args: [String], input: String? = nil, timeout: TimeInterval? = nil, onLine: (@Sendable (String) -> Void)? = nil) async throws -> Data {
        guard let binary else { throw EngineError(message: "Juno's search engine is missing from the app.") }
        let process = Process()
        process.executableURL = binary
        process.arguments = args
        let out = Pipe(), err = Pipe()
        process.standardOutput = out
        process.standardError = err
        let inPipe = Pipe()
        if input != nil { process.standardInput = inPipe }
        let outBox = LockedData(), errBox = LockedText(), timedOut = LockedFlag()
        out.fileHandleForReading.readabilityHandler = { outBox.append($0.availableData) }
        err.fileHandleForReading.readabilityHandler = { handle in
            let data = handle.availableData
            guard !data.isEmpty, let text = String(data: data, encoding: .utf8) else { return }
            errBox.append(text)
            if let onLine { text.split(whereSeparator: \.isNewline).forEach { onLine(String($0)) } }
        }
        return try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { (cont: CheckedContinuation<Data, Error>) in
                process.terminationHandler = { p in
                    out.fileHandleForReading.readabilityHandler = nil
                    err.fileHandleForReading.readabilityHandler = nil
                    outBox.append(out.fileHandleForReading.readDataToEndOfFile())
                    if timedOut.value {
                        cont.resume(throwing: EngineError(message: "Juno took too long to answer. Try again in a moment."))
                    } else if p.terminationStatus != 0 {
                        let message = errBox.value.trimmingCharacters(in: .whitespacesAndNewlines)
                        cont.resume(throwing: p.terminationReason == .uncaughtSignal ? CancellationError() : EngineError(message: message.isEmpty ? "The engine stopped unexpectedly." : message))
                    } else {
                        cont.resume(returning: outBox.value)
                    }
                }
                do { try process.run() } catch { cont.resume(throwing: error); return }
                if let input {
                    inPipe.fileHandleForWriting.write(Data(input.utf8))
                    try? inPipe.fileHandleForWriting.close()
                }
                if let timeout {
                    DispatchQueue.global().asyncAfter(deadline: .now() + timeout) {
                        if process.isRunning { timedOut.set(); process.terminate() }
                    }
                }
            }
        } onCancel: {
            if process.isRunning { process.terminate() }
        }
    }

    static func search(_ query: String, limit: Int = 60) async throws -> [Hit] {
        let data = try await run(["search", "--limit", String(limit), query], timeout: 20)
        return try JSONDecoder().decode([Hit].self, from: data)
    }

    static func ask(_ question: String, scope: String? = nil) async throws -> Answer {
        let data = try await run(["ask", "--json"] + (scope.map { ["--scope", $0] } ?? []) + [question])
        let line = data.split(separator: UInt8(ascii: "\n")).last.map { Data($0) } ?? data
        let answer = try JSONDecoder().decode(Answer.self, from: line)
        if let error = answer.error { throw EngineError(message: friendly(error)) }
        return answer
    }

    /// The engine words some errors for Windows; say them the Mac way.
    static func friendly(_ error: String) -> String {
        if error.contains("Settings → Advanced → API keys") { return error.replacingOccurrences(of: "Settings → Advanced → API keys", with: "Settings → AI") }
        if error.contains("Choose a chat model") { return "Pick a model first: open Settings → AI, choose where answers come from, and pick or type a model name." }
        if error.contains("llama.cpp") { return "Answering on this Mac isn't available yet. In Settings → AI, choose Claude Code, Codex, Anthropic, OpenAI or a compatible server." }
        return error
    }

    static func settings() async throws -> [String: Any] {
        let data = try await run(["settings"])
        return (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    static func set(_ changes: [String: Any]) async throws -> [String: Any] {
        let pairs = try changes.map { key, value -> String in
            let json = try JSONSerialization.data(withJSONObject: value, options: [.fragmentsAllowed])
            return "\(key)=\(String(decoding: json, as: UTF8.self))"
        }
        let data = try await run(["settings", "set"] + pairs)
        return (try JSONSerialization.jsonObject(with: data) as? [String: Any]) ?? [:]
    }

    static func index(onLine: @escaping @Sendable (String) -> Void) async throws {
        try await run(["index"], onLine: onLine)
    }
}


struct ModelFile: Identifiable, Decodable, Hashable {
    let key: String
    let label: String
    let size: Int
    let `where`: String
    let downloadable: Bool
    var id: String { key }
    var installed: Bool { `where` != "missing" }
}

struct ConnectTool: Identifiable, Decodable, Hashable {
    let id: String
    let name: String
    let found: Bool
    let state: String
    let detail: String
}

extension Engine {
    static func models() async throws -> [ModelFile] {
        struct Reply: Decodable { let files: [ModelFile] }
        return try JSONDecoder().decode(Reply.self, from: try await run(["models"])).files
    }

    static func firstRunModels() async -> [String] {
        struct Reply: Decodable { let first_run: [String] }
        guard let d = try? await run(["models"]), let r = try? JSONDecoder().decode(Reply.self, from: d) else { return [] }
        return r.first_run
    }

    static func downloadModel(_ key: String, onLine: @escaping @Sendable (String) -> Void) async throws {
        try await run(["models", "download", key], onLine: onLine)
    }

    static func removeModel(_ key: String) async throws { try await run(["models", "remove", key]) }

    static func hasKey(_ name: String) async -> Bool {
        guard let data = try? await run(["keys", "get", "Juno", name]) else { return false }
        return !String(decoding: data, as: UTF8.self).trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
    }

    static func putKey(_ name: String, _ value: String) async throws { try await run(["keys", "put", "Juno", name, "-"], input: value) }
    static func deleteKey(_ name: String) async throws { try await run(["keys", "delete", "Juno", name]) }

    static func connectTools() async throws -> [ConnectTool] {
        struct Reply: Decodable { let tools: [ConnectTool] }
        return try JSONDecoder().decode(Reply.self, from: try await run(["connect"])).tools
    }

    static func connect(_ action: String, _ tool: String) async throws { try await run(["connect", action, tool]) }
}
