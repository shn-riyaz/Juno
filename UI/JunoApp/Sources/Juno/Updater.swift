import AppKit
import Foundation
import SwiftUI

/// Compares dotted release versions such as `0.2.5` or `v1.10`.
enum UpdateVersion {
    static func parts(_ v: String) -> [Int] {
        var s = v.trimmingCharacters(in: .whitespaces)
        if s.hasPrefix("v") || s.hasPrefix("V") { s.removeFirst() }
        let core = s.split(whereSeparator: { $0 == "-" || $0 == "+" }).first.map(String.init) ?? s
        return core.split(separator: ".").map { Int($0) ?? 0 }
    }

    static func isNewer(_ candidate: String, than current: String) -> Bool {
        let a = parts(candidate), b = parts(current)
        for i in 0..<max(a.count, b.count) {
            let x = i < a.count ? a[i] : 0, y = i < b.count ? b[i] : 0
            if x != y { return x > y }
        }
        return false
    }
}

struct UpdateRelease: Equatable {
    let version: String
    let dmgURL: URL
    let pageURL: URL?
    let notes: String
    /// The release's own SHA-256 for the DMG (GitHub's asset digest).
    let sha256: String
}

enum UpdateState: Equatable {
    case idle
    case checking
    case downloading(Double)
    case installing
    case failed(String)
}

/// Watches the GitHub releases of Juno for a newer DMG and, on request, downloads it and reinstalls the app.
@MainActor @Observable
final class Updater {
    static let repo = "shn-riyaz/Juno"
    static let checkInterval: Duration = .seconds(30 * 60)

    var available: UpdateRelease?
    var state: UpdateState = .idle
    var dismissedVersion: String?
    var lastChecked: Date?

    private var loop: Task<Void, Never>?
    private let env = ProcessInfo.processInfo.environment

    var currentVersion: String {
        env["JUNO_APP_VERSION"]
            ?? Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String
            ?? "0"
    }

    var apiURL: URL {
        URL(string: env["JUNO_UPDATE_API"] ?? "https://api.github.com/repos/\(Self.repo)/releases/latest")!
    }

    /// Where the new app is installed: the running bundle, or /Applications when running from a build folder.
    var installTarget: URL {
        if let t = env["JUNO_UPDATE_TARGET"] { return URL(fileURLWithPath: t) }
        let bundle = Bundle.main.bundleURL
        return bundle.pathExtension == "app" ? bundle : URL(fileURLWithPath: "/Applications/Juno.app")
    }

    var showBanner: Bool { available != nil && available?.version != dismissedVersion }
    var busy: Bool {
        switch state {
        case .checking, .downloading, .installing: true
        default: false
        }
    }

    func startChecking() {
        guard loop == nil else { return }
        loop = Task {
            while !Task.isCancelled {
                if automaticChecksAllowed() { await check() }
                try? await Task.sleep(for: Self.checkInterval)
            }
        }
    }

    static func parse(_ data: Data) -> UpdateRelease? {
        guard let json = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              json["draft"] as? Bool != true, json["prerelease"] as? Bool != true,
              let tag = json["tag_name"] as? String,
              let assets = json["assets"] as? [[String: Any]] else { return nil }
        var version = tag
        if version.hasPrefix("v") { version.removeFirst() }
        // only this exact asset: a release also carries other DMGs (Intel or universal) this app must not install
        let wanted = "Juno-\(version)-macos-arm64.dmg"
        guard let asset = assets.first(where: { $0["name"] as? String == wanted }),
              let link = asset["browser_download_url"] as? String, let url = URL(string: link),
              url.scheme == "https", url.host == "github.com" || url.host == "objects.githubusercontent.com" || env_allows(url),
              let digest = asset["digest"] as? String, digest.hasPrefix("sha256:"), digest.count == 71 else { return nil }
        return UpdateRelease(version: version, dmgURL: url, pageURL: (json["html_url"] as? String).flatMap(URL.init),
                             notes: json["body"] as? String ?? "", sha256: String(digest.dropFirst(7)).lowercased())
    }

    /// Tests serve a release from localhost; nothing else may leave github.com.
    private static func env_allows(_ url: URL) -> Bool {
        ProcessInfo.processInfo.environment["JUNO_UPDATE_API"] != nil && url.host == "localhost"
    }

    /// Set by the app: whether Settings allows automatic checks.
    var automaticChecksAllowed: () -> Bool = { true }

    /// Checks GitHub once. `userInitiated` reports "up to date" and errors instead of staying silent.
    func check(userInitiated: Bool = false) async {
        guard !busy else { return }
        state = .checking
        defer { if case .checking = state { state = .idle } }
        do {
            var req = URLRequest(url: apiURL, timeoutInterval: 20)
            req.setValue("application/vnd.github+json", forHTTPHeaderField: "Accept")
            req.setValue("Juno/\(currentVersion)", forHTTPHeaderField: "User-Agent")
            let (data, resp) = try await URLSession.shared.data(for: req)
            if let code = (resp as? HTTPURLResponse)?.statusCode, code != 200 { throw UpdateError.http(code) }
            lastChecked = Date()
            if let release = Self.parse(data), UpdateVersion.isNewer(release.version, than: currentVersion) {
                if available?.version != release.version { dismissedVersion = nil }
                available = release
            } else {
                available = nil
            }
        } catch {
            if userInitiated { state = .failed("Couldn't check for updates: \(error.localizedDescription)") }
        }
    }

    /// Menu action: checks now and tells the user the result when there is nothing to update.
    func checkFromMenu() async {
        await check(userInitiated: true)
        if available != nil { dismissedVersion = nil; return }
        let alert = NSAlert()
        if case .failed(let m) = state { alert.messageText = "Update check failed"; alert.informativeText = m; state = .idle }
        else { alert.messageText = "Juno is up to date"; alert.informativeText = "You have version \(currentVersion), the latest release." }
        alert.runModal()
    }

    /// Downloads the DMG, then hands the swap to a helper script that waits for Juno to quit, replaces the app and reopens it.
    func install() async {
        guard let release = available, !busy else { return }
        state = .downloading(0)
        do {
            let dmg = try await Downloader.fetch(release.dmgURL) { [weak self] p in
                Task { @MainActor in if case .downloading = self?.state { self?.state = .downloading(p) } }
            }
            state = .installing
            guard try Self.sha256(of: dmg) == release.sha256 else {
                try? FileManager.default.removeItem(at: dmg)
                throw UpdateError.verify("The download doesn't match the checksum GitHub published for it.")
            }
            let mount = try await Task.detached { try Self.mount(dmg) }.value
            guard let source = Self.findApp(in: mount) else {
                Self.unmount(mount)
                throw UpdateError.noApp
            }
            do { try Self.verifyApp(source, version: release.version) } catch {
                Self.unmount(mount)
                try? FileManager.default.removeItem(at: dmg)
                throw error
            }
            let script = try Self.writeScript()
            let p = Process()
            p.executableURL = URL(fileURLWithPath: "/bin/bash")
            p.arguments = [script.path, String(ProcessInfo.processInfo.processIdentifier), source.path,
                           installTarget.path, mount.path, dmg.path]
            p.standardOutput = FileHandle.nullDevice
            p.standardError = FileHandle.nullDevice
            try p.run()
            NSApp.terminate(nil)
        } catch {
            state = .failed("Update failed: \(error.localizedDescription)")
        }
    }

    // MARK: helpers

    nonisolated static func sha256(of file: URL) throws -> String {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/shasum")
        p.arguments = ["-a", "256", file.path]
        let out = Pipe()
        p.standardOutput = out
        try p.run()
        let data = out.fileHandleForReading.readDataToEndOfFile()
        p.waitUntilExit()
        return String(decoding: data, as: UTF8.self).split(separator: " ").first.map { String($0).lowercased() } ?? ""
    }

    /// The new app must be Juno, at the version the release says, with an intact signature. Any failure keeps the old app.
    static func verifyApp(_ app: URL, version: String) throws {
        guard let info = NSDictionary(contentsOf: app.appendingPathComponent("Contents/Info.plist")),
              info["CFBundleIdentifier"] as? String == "app.juno.mac" else { throw UpdateError.verify("The update isn't Juno.") }
        guard info["CFBundleShortVersionString"] as? String == version else {
            throw UpdateError.verify("The update is version \(info["CFBundleShortVersionString"] as? String ?? "?"), not \(version).")
        }
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/codesign")
        p.arguments = ["--verify", "--strict", app.path]
        p.standardError = FileHandle.nullDevice
        try p.run(); p.waitUntilExit()
        guard p.terminationStatus == 0 else { throw UpdateError.verify("The update's signature is damaged.") }
    }

    nonisolated static func mount(_ dmg: URL) throws -> URL {
        let dir = FileManager.default.temporaryDirectory.appendingPathComponent("juno-update-\(UUID().uuidString)")
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/hdiutil")
        p.arguments = ["attach", dmg.path, "-nobrowse", "-readonly", "-noverify", "-noautoopen", "-mountpoint", dir.path]
        let err = Pipe()
        p.standardOutput = FileHandle.nullDevice
        p.standardError = err
        try p.run()
        p.waitUntilExit()
        guard p.terminationStatus == 0 else {
            let msg = String(data: err.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
            throw UpdateError.mount(msg.trimmingCharacters(in: .whitespacesAndNewlines))
        }
        return dir
    }

    nonisolated static func unmount(_ mount: URL) {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/usr/bin/hdiutil")
        p.arguments = ["detach", mount.path, "-quiet", "-force"]
        try? p.run()
        p.waitUntilExit()
    }

    /// The new app sits at the top of the disk image, or in the hidden `.payload` folder of the slide-to-install image.
    static func findApp(in mount: URL) -> URL? {
        for rel in ["Juno.app", ".payload/Juno.app"] {
            let u = mount.appendingPathComponent(rel)
            if FileManager.default.fileExists(atPath: u.path) { return u }
        }
        return nil
    }

    static func writeScript() throws -> URL {
        let url = FileManager.default.temporaryDirectory.appendingPathComponent("juno-update-\(UUID().uuidString).sh")
        let body = """
        #!/bin/bash
        # args: pid of Juno, new app, app to replace, mounted image, downloaded dmg
        PID="$1"; SRC="$2"; DEST="$3"; MNT="$4"; DMG="$5"
        while kill -0 "$PID" 2>/dev/null; do sleep 0.3; done
        NEW="$DEST.updating"; OLD="$DEST.old"
        rm -rf "$NEW" "$OLD"
        if ditto "$SRC" "$NEW"; then
          if [ -e "$DEST" ]; then mv "$DEST" "$OLD"; fi
          if mv "$NEW" "$DEST"; then rm -rf "$OLD"; else rm -rf "$NEW"; [ -e "$OLD" ] && mv "$OLD" "$DEST"; fi
        fi
        xattr -cr "$DEST" 2>/dev/null
        hdiutil detach "$MNT" -quiet -force 2>/dev/null
        rmdir "$MNT" 2>/dev/null
        rm -f "$DMG" "$0"
        [ "${JUNO_UPDATE_NO_RELAUNCH:-}" = 1 ] || open "$DEST"
        """
        try body.write(to: url, atomically: true, encoding: .utf8)
        return url
    }
}

enum UpdateError: LocalizedError {
    case http(Int), noApp, mount(String), download(String), verify(String)
    var errorDescription: String? {
        switch self {
        case .http(let c): "GitHub answered with status \(c)."
        case .noApp: "The downloaded disk image doesn't contain Juno.app."
        case .mount(let m): "The disk image couldn't be opened. \(m)"
        case .download(let m), .verify(let m): m
        }
    }
}

/// Downloads a file and reports progress from 0 to 1.
private final class Downloader: NSObject, URLSessionDownloadDelegate {
    private var continuation: CheckedContinuation<URL, Error>?
    private let progress: (Double) -> Void
    private var session: URLSession?

    private init(progress: @escaping (Double) -> Void) { self.progress = progress }

    static func fetch(_ url: URL, progress: @escaping (Double) -> Void) async throws -> URL {
        let d = Downloader(progress: progress)
        let session = URLSession(configuration: .ephemeral, delegate: d, delegateQueue: nil)
        d.session = session
        defer { session.finishTasksAndInvalidate() }
        return try await withCheckedThrowingContinuation { c in
            d.continuation = c
            session.downloadTask(with: url).resume()
        }
    }

    func urlSession(_ s: URLSession, downloadTask: URLSessionDownloadTask, didWriteData _: Int64, totalBytesWritten w: Int64,
                    totalBytesExpectedToWrite t: Int64) {
        if t > 0 { progress(Double(w) / Double(t)) }
    }

    func urlSession(_ s: URLSession, downloadTask: URLSessionDownloadTask, didFinishDownloadingTo location: URL) {
        if let code = (downloadTask.response as? HTTPURLResponse)?.statusCode, code != 200 {
            continuation?.resume(throwing: UpdateError.http(code)); continuation = nil; return
        }
        let dest = FileManager.default.temporaryDirectory.appendingPathComponent("Juno-update-\(UUID().uuidString).dmg")
        do {
            try FileManager.default.moveItem(at: location, to: dest)
            continuation?.resume(returning: dest)
        } catch {
            continuation?.resume(throwing: error)
        }
        continuation = nil
    }

    func urlSession(_ s: URLSession, task: URLSessionTask, didCompleteWithError error: Error?) {
        if let error { continuation?.resume(throwing: error); continuation = nil }
    }
}

/// The popup shown at the top of the window when a newer release exists.
struct UpdateBanner: View {
    @Environment(Updater.self) private var updater

    var body: some View {
        if let release = updater.available, updater.showBanner {
            HStack(spacing: 12) {
                Image(systemName: "arrow.down.circle.fill").font(.system(size: 20)).foregroundStyle(Theme.accent)
                VStack(alignment: .leading, spacing: 2) {
                    Text("Juno \(release.version) is available").font(.system(size: 13, weight: .semibold)).foregroundStyle(Theme.text)
                    Text(subtitle).font(.system(size: 12)).foregroundStyle(Theme.secondary)
                }
                Spacer()
                if case .downloading(let p) = updater.state {
                    ProgressView(value: p).frame(width: 120)
                } else if updater.state == .installing {
                    ProgressView().controlSize(.small)
                } else {
                    Button("Later") { updater.dismissedVersion = release.version }
                        .buttonStyle(GlassButtonStyle()).accessibilityLabel("Later")
                    Button("Update") { Task { await updater.install() } }
                        .glassButton(primary: true).accessibilityLabel("Update Juno")
                }
            }
            .padding(.horizontal, 16).padding(.vertical, 10)
            .background(Theme.bodyLight)
            .overlay(alignment: .bottom) { Divider() }
            .transition(.move(edge: .top).combined(with: .opacity))
        }
    }

    private var subtitle: String {
        switch updater.state {
        case .downloading(let p): "Downloading… \(Int(p * 100))%"
        case .installing: "Installing. Juno will restart."
        case .failed(let m): m
        default: "You have \(updater.currentVersion). Update reinstalls Juno with the latest release."
        }
    }
}
