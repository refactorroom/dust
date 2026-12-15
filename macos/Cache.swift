import Foundation

struct Cache: Identifiable, Sendable {
    let name: String
    let bytes: Int64
    let error: String
    var parts: [Cache] = []
    var title: String { name.components(separatedBy: " / ").last ?? name }
    var id: String { name }

    static func read(_ data: Data) throws -> [Cache] {
        try String(decoding: data, as: UTF8.self).split(separator: "\n").map { line in
            let fields = line.split(separator: "\t", omittingEmptySubsequences: false)
            guard fields.count == 3, let bytes = Int64(fields[1]), bytes >= 0 else {
                throw CocoaError(.fileReadCorruptFile)
            }
            return Cache(name: String(fields[0]), bytes: bytes, error: String(fields[2]))
        }
    }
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
                caches.append(Cache(name: name, bytes: bytes, error: "", parts: parts))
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
    func run(_ selection: [Cache] = []) throws -> [Cache] {
        guard let executable = Bundle.main.executableURL else { throw CocoaError(.fileNoSuchFile) }
        let task = Process()
        task.executableURL = executable.deletingLastPathComponent().appendingPathComponent("dust-cli")
        task.arguments = ["--desktop"] + (selection.isEmpty ? ["--dry-run", "--details"] :
            ["--trash", "--yes"] + selection.flatMap { ["--cache", $0.name] })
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
        try task.run()
        let data = pipe.fileHandleForReading.readDataToEndOfFile()
        task.waitUntilExit()
        guard task.terminationStatus == 0 else { throw CocoaError(.executableRuntimeMismatch) }
        return try Cache.read(data)
    }
}
