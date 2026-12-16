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
        guard let executable = Bundle.main.executableURL else { throw CocoaError(.fileNoSuchFile) }
        let task = Process()
        task.executableURL = executable.deletingLastPathComponent().appendingPathComponent("dust-cli")
        task.arguments = ["--desktop", "--permanent", "--yes"]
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
        process = task
        input = commands.fileHandleForWriting
        output = pipe.fileHandleForReading
        let response: Response = try receive()
        guard response.version == 1 else { throw CocoaError(.fileReadCorruptFile) }
        return response.rows
    }
}
