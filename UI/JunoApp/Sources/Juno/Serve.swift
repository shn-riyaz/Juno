import Foundation

/// The long-lived `juno-rs serve` process: the engine stays loaded, and every request streams JSON lines back.
/// Events arrive on the main queue. When the process ends, the next request starts a new one.
final class ServeClient: @unchecked Sendable {
    typealias Event = [String: Any]

    private let lock = NSLock()
    private var process: Process?
    private var input: FileHandle?
    private var nextId = 0
    private let onEvent: (Event) -> Void
    private let onExit: () -> Void

    init(onEvent: @escaping (Event) -> Void, onExit: @escaping () -> Void = {}) {
        self.onEvent = onEvent
        self.onExit = onExit
    }

    /// Sends a request and returns its id (0 when the engine is missing).
    @discardableResult
    func send(_ cmd: String, _ fields: [String: Any] = [:]) -> Int {
        lock.lock(); defer { lock.unlock() }
        guard ensureRunning() else { return 0 }
        nextId += 1
        var message = fields
        message["cmd"] = cmd
        message["id"] = nextId
        write(message)
        return nextId
    }

    func cancel(_ id: Int) {
        guard id > 0 else { return }
        lock.lock(); defer { lock.unlock() }
        if process?.isRunning == true { write(["cmd": "cancel", "target": id]) }
    }

    func stop() {
        lock.lock(); defer { lock.unlock() }
        if process?.isRunning == true { write(["cmd": "quit"]) }
        try? input?.close()
    }

    private func write(_ message: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: message), let input else { return }
        try? input.write(contentsOf: data + Data("\n".utf8))
    }

    private func ensureRunning() -> Bool {
        if process?.isRunning == true { return true }
        guard let binary = Engine.binary else { return false }
        let p = Process()
        p.executableURL = binary
        p.arguments = ["serve"]
        let stdin = Pipe(), stdout = Pipe()
        p.standardInput = stdin
        p.standardOutput = stdout
        p.standardError = FileHandle.nullDevice
        var pending = Data()
        let deliver = onEvent
        stdout.fileHandleForReading.readabilityHandler = { handle in
            let chunk = handle.availableData
            if chunk.isEmpty { handle.readabilityHandler = nil; return }
            pending.append(chunk)
            while let newline = pending.firstIndex(of: UInt8(ascii: "\n")) {
                let line = pending.subdata(in: pending.startIndex..<newline)
                pending.removeSubrange(pending.startIndex...newline)
                if let event = (try? JSONSerialization.jsonObject(with: line)) as? Event {
                    DispatchQueue.main.async { deliver(event) }
                }
            }
        }
        p.terminationHandler = { [onExit] _ in DispatchQueue.main.async { onExit() } }
        do { try p.run() } catch { return false }
        process = p
        input = stdin.fileHandleForWriting
        return true
    }
}

/// One turn of a conversation in Ask Juno.
struct ChatTurn: Identifiable {
    let id = UUID()
    let question: String
    var text = ""
    var answer: Answer?
    var status = ""
    var error: String?
    var stopped = false
}
