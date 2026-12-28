import Foundation

struct Cache: Identifiable, Sendable, Decodable {
    let id: String
    let name: String
    let bytes: Int64
    let error: String
    let impact: String
    let eligible: Bool
    let individual: Bool
    var parts: [Cache] = []
    var title: String { name.components(separatedBy: " / ").last ?? name }
    enum CodingKeys: CodingKey { case id, name, bytes, error, impact, eligible, individual }
}

struct Review: Decodable, Sendable, Identifiable {
    var id: String { token }
    let token: String
    let mode: String
    let count: Int
    let bytes: Int64
}

private struct Response: Decodable {
    let version: Int
    let rows: [Cache]
}

extension Array where Element == Cache {
    var grouped: [Cache] {
        let groups = Dictionary(grouping: self) { cache in
            cache.name.components(separatedBy: " / ")[0]
        }
        var caches = [Cache]()
        for (name, rows) in groups {
            let bytes = rows.total
            guard bytes > 0 else { continue }
            if rows.count == 1 && rows[0].name == name {
                caches.append(rows[0])
            } else {
                let parts = rows.sorted { $0.bytes > $1.bytes }
                caches.append(Cache(id: "group-" + name, name: name, bytes: bytes, error: "", impact: "", eligible: false, individual: false, parts: parts))
            }
        }
        return caches.sorted { $0.bytes > $1.bytes }
    }

    var total: Int64 { reduce(0) { $0 + $1.bytes } }
}

func size(_ bytes: Int64) -> String {
    ByteCountFormatter.string(fromByteCount: bytes, countStyle: .file)
}

private func makeDustProcess(arguments: [String]) throws -> (Process, FileHandle, FileHandle) {
    guard let executable = Bundle.main.executableURL else { throw CocoaError(.fileNoSuchFile) }
    let task = Process()
    task.executableURL = executable.deletingLastPathComponent().appendingPathComponent("dust-cli")
    task.arguments = arguments
    var env = ProcessInfo.processInfo.environment
    // Finder launches do not inherit the interactive shell's PATH.
    let home = env["HOME"] ?? FileManager.default.homeDirectoryForCurrentUser.path
    let versions = home + "/.nvm/versions/node"
    let nodes = (try? FileManager.default.contentsOfDirectory(atPath: versions)) ?? []
    let paths = [env["PATH"] ?? "/usr/bin:/bin", "/opt/homebrew/bin", "/usr/local/bin",
                 "/usr/local/go/bin", home + "/Library/pnpm", home + "/Library/pnpm/bin"]
    env["PATH"] = (paths + nodes.sorted { $0.localizedStandardCompare($1) == .orderedDescending }
        .map { versions + "/" + $0 + "/bin" }).joined(separator: ":")
    task.environment = env
    task.currentDirectoryURL = FileManager.default.homeDirectoryForCurrentUser
    let pipe = Pipe()
    task.standardOutput = pipe
    let commands = Pipe()
    task.standardInput = commands
    try task.run()
    return (task, commands.fileHandleForWriting, pipe.fileHandleForReading)
}

// Keep process I/O off the UI thread, including pipe reads for large error reports.
actor Cleaner {
    private var process: Process?
    private var input: FileHandle?
    private var output: FileHandle?

    private func receive<T: Decodable>() throws -> T {
        guard let output else { throw CocoaError(.fileReadUnknown) }
        var data = Data()
        while data.last != 10 {
            let chunk = output.availableData
            guard !chunk.isEmpty else { throw CocoaError(.fileReadCorruptFile) }
            data.append(chunk)
        }
        return try JSONDecoder().decode(T.self, from: data)
    }

    private func send<T: Encodable>(_ value: T) throws {
        guard let input, process?.isRunning == true else { throw CocoaError(.fileWriteUnknown) }
        try input.write(contentsOf: JSONEncoder().encode(value) + Data([10]))
    }

    func preview(_ selection: [Cache]) throws -> Review {
        try send(["preview": selection.map(\.id)])
        let result: Review = try receive()
        guard result.mode == "permanent", result.count == selection.count else {
            throw CocoaError(.fileReadCorruptFile)
        }
        return result
    }

    func run(_ review: Review? = nil) throws -> [Cache] {
        if let review {
            try send(["confirm": review.token])
            let response: Response = try receive()
            return response.rows
        }
        try input?.close()
        if process?.isRunning == true { process?.terminate() }
        let (task, writeHandle, readHandle) = try makeDustProcess(arguments: ["--desktop", "--permanent", "--yes"])
        process = task
        input = writeHandle
        output = readHandle
        let response: Response = try receive()
        guard response.version == 1 else { throw CocoaError(.fileReadCorruptFile) }
        return response.rows
    }

    deinit {
        try? input?.close()
        if process?.isRunning == true { process?.terminate() }
    }
}

// MARK: - Project Explorer Models & Protocol

struct WorkspaceOwnership: Decodable, Sendable, Hashable {
    let workspace_root: String
    let members: [String]
    let evidence: String
}

struct ProjectActivity: Decodable, Sendable, Hashable {
    let status: String
    let age_days: Int?
    let reason: String?

    var isKnown: Bool { status == "known" }
    var badgeText: String {
        if isKnown, let days = age_days {
            return days == 0 ? "Active today" : "\(days)d inactive"
        }
        return "Activity unknown"
    }
    var detailText: String {
        if isKnown, let days = age_days {
            return days == 0 ? "Modified today" : "Last activity \(days) day\(days == 1 ? "" : "s") ago"
        }
        return reason ?? "Activity could not be determined"
    }
}

struct ArtifactEntry: Identifiable, Decodable, Sendable, Hashable {
    let id: String
    let path: String
    let kind: String
    let bytes: Int64
    let aggressive: Bool
    let shared: WorkspaceOwnership?
    let recovery: String
    let eligible: Bool
    let blocked_reason: String?
    let evidence: String

    var kindLabel: String {
        switch kind {
        case "NodeModules": return "node_modules"
        case "CargoTarget": return "target"
        case "Next": return ".next"
        case "Nuxt": return ".nuxt"
        case "Dist": return "dist"
        case "Build": return "build"
        case "PyCache": return "__pycache__"
        case "PythonVenv": return ".venv"
        case "Turbo": return ".turbo"
        case "ParcelCache": return ".parcel-cache"
        default: return kind
        }
    }

    var isIndividualOnly: Bool { recovery == "Expensive" }

    func toReviewCache(projectName: String) -> Cache {
        let note = blocked_reason ?? (recovery == "Expensive"
            ? "Unverified or expensive to rebuild; requires individual review."
            : "Rebuildable project artifact; moves safely to Trash.")
        let detailEvidence = shared?.evidence ?? evidence
        return Cache(
            id: id,
            name: "\(projectName) / \(kindLabel)",
            bytes: bytes,
            error: "",
            impact: "\(path) — \(detailEvidence) — \(note)",
            eligible: eligible,
            individual: isIndividualOnly
        )
    }
}

struct ProjectEntry: Identifiable, Decodable, Sendable, Hashable {
    var id: String { root }
    let root: String
    let name: String
    let stack: String
    let manifest: String
    let activity: ProjectActivity
    let pinned: Bool
    let shared_workspace: Bool
    let artifacts: [ArtifactEntry]
    let total_bytes: Int64

    var bulkEligibleArtifacts: [ArtifactEntry] {
        guard !pinned else { return [] }
        return artifacts.filter { $0.eligible && !$0.isIndividualOnly }
    }

    var anyEligibleArtifacts: [ArtifactEntry] {
        guard !pinned else { return [] }
        return artifacts.filter(\.eligible)
    }
}

struct ProjectScanResponse: Decodable, Sendable {
    let version: Int
    let projects: [ProjectEntry]
    let warnings: [String]
    let cancelled: Bool
}

private struct PinResponse: Decodable {
    let ok: Bool
}

enum CleanOutcome: Decodable, Sendable {
    case moved(String)
    case deleted
    case cancelled
    case freed
    case dryRun
    case skipped(String)
    case error(String)

    init(from decoder: Decoder) throws {
        if let single = try? decoder.singleValueContainer(),
           let str = try? single.decode(String.self) {
            switch str {
            case "Deleted": self = .deleted
            case "Cancelled": self = .cancelled
            case "Freed": self = .freed
            case "DryRun": self = .dryRun
            default: self = .error(str)
            }
            return
        }
        let container = try decoder.container(keyedBy: CodingKeys.self)
        if let path = try container.decodeIfPresent(String.self, forKey: .Moved) {
            self = .moved(path)
        } else if let reason = try container.decodeIfPresent(String.self, forKey: .Skipped) {
            self = .skipped(reason)
        } else if let reason = try container.decodeIfPresent(String.self, forKey: .Error) {
            self = .error(reason)
        } else {
            self = .error("Unknown cleanup status")
        }
    }

    private enum CodingKeys: String, CodingKey {
        case Moved, Skipped, Error
    }

    var isMoved: Bool {
        if case .moved = self { return true }
        return false
    }

    var errorText: String? {
        switch self {
        case .moved, .deleted, .freed, .dryRun: return nil
        case .cancelled: return "Cancelled"
        case .skipped(let reason): return "Skipped: \(reason)"
        case .error(let reason): return reason
        }
    }
}

struct ProjectCleanResult: Decodable, Sendable {
    let target: String
    let category: String
    let bytes: Int64
    let status: CleanOutcome
}

private struct ProjectConfirmResponse: Decodable, Sendable {
    let results: [ProjectCleanResult]
}

private struct ProjectScanPayload: Encodable, Sendable {
    let scan: ScanArgs
    struct ScanArgs: Encodable, Sendable {
        let roots: [String]
        let aggressive: Bool
        let older_than_days: Int?
    }
}

private struct ProjectPinPayload: Encodable, Sendable {
    let pin: String
    let pinned: Bool
}

private struct ProjectPreviewPayload: Encodable, Sendable {
    let preview: PreviewArgs
    struct PreviewArgs: Encodable, Sendable {
        let ids: [String]
        let mode: String
    }
}

final class DustProcessSession: @unchecked Sendable {
    private let process: Process
    private let input: FileHandle
    private let output: FileHandle
    private let writeLock = NSLock()
    private var isClosed = false

    init(arguments: [String]) throws {
        let (task, writeHandle, readHandle) = try makeDustProcess(arguments: arguments)
        self.process = task
        self.input = writeHandle
        self.output = readHandle
    }

    var isRunning: Bool {
        writeLock.lock()
        defer { writeLock.unlock() }
        return !isClosed && process.isRunning
    }

    func send<T: Encodable>(_ value: T) throws {
        let encoded = try JSONEncoder().encode(value) + Data([10])
        writeLock.lock()
        defer { writeLock.unlock() }
        guard !isClosed, process.isRunning else { throw CocoaError(.fileWriteUnknown) }
        try input.write(contentsOf: encoded)
    }

    func receive<T: Decodable>(_ type: T.Type) throws -> T {
        var data = Data()
        while data.last != 10 {
            let chunk = output.availableData
            guard !chunk.isEmpty else { throw CocoaError(.fileReadCorruptFile) }
            data.append(chunk)
        }
        return try JSONDecoder().decode(T.self, from: data)
    }

    func close() {
        writeLock.lock()
        if !isClosed {
            isClosed = true
            try? input.close()
            if process.isRunning { process.terminate() }
        }
        writeLock.unlock()
    }
}

actor ProjectCleaner {
    private var session: DustProcessSession?
    private var isBusy = false
    private var waiters: [CheckedContinuation<Void, Never>] = []

    private func ensureRunning() throws -> DustProcessSession {
        if let session, session.isRunning {
            return session
        }
        session?.close()
        let fresh = try DustProcessSession(arguments: ["--desktop-projects"])
        session = fresh
        return fresh
    }

    private func withSerialIO<T: Sendable>(
        _ operation: @Sendable @escaping (DustProcessSession) throws -> T
    ) async throws -> T {
        while isBusy {
            await withCheckedContinuation { cont in
                waiters.append(cont)
            }
        }
        isBusy = true
        defer {
            isBusy = false
            if !waiters.isEmpty {
                waiters.removeFirst().resume()
            }
        }
        let active = try ensureRunning()
        do {
            return try await withCheckedThrowingContinuation { cont in
                DispatchQueue.global(qos: .userInitiated).async {
                    do {
                        cont.resume(returning: try operation(active))
                    } catch {
                        cont.resume(throwing: error)
                    }
                }
            }
        } catch {
            active.close()
            if session === active {
                session = nil
            }
            throw error
        }
    }

    func scan(roots: [String], aggressive: Bool, olderThanDays: Int?) async throws -> ProjectScanResponse {
        let payload = ProjectScanPayload(
            scan: .init(roots: roots, aggressive: aggressive, older_than_days: olderThanDays)
        )
        return try await withSerialIO { session in
            try session.send(payload)
            let response = try session.receive(ProjectScanResponse.self)
            guard response.version == 2 else { throw CocoaError(.fileReadCorruptFile) }
            return response
        }
    }

    func cancelScan() {
        try? session?.send(["cancel": true])
    }

    func setPin(path: String, pinned: Bool) async throws {
        let payload = ProjectPinPayload(pin: path, pinned: pinned)
        try await withSerialIO { session in
            try session.send(payload)
            let response = try session.receive(PinResponse.self)
            guard response.ok else { throw CocoaError(.fileWriteUnknown) }
        }
    }

    func preview(ids: [String]) async throws -> Review {
        let payload = ProjectPreviewPayload(preview: .init(ids: ids, mode: "trash"))
        return try await withSerialIO { session in
            try session.send(payload)
            let result = try session.receive(Review.self)
            guard result.mode == "trash" else { throw CocoaError(.fileReadCorruptFile) }
            return result
        }
    }

    func confirm(_ review: Review) async throws -> [ProjectCleanResult] {
        let token = review.token
        return try await withSerialIO { session in
            try session.send(["confirm": token])
            let response = try session.receive(ProjectConfirmResponse.self)
            return response.results
        }
    }

    deinit {
        session?.close()
    }
}
