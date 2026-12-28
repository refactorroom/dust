import Foundation

// Preserve the exact UTF-8 paths used by Git. Only escape them for display.
func worktreeText(_ value: String) -> String {
    var text = ""
    for scalar in value.unicodeScalars {
        switch scalar.properties.generalCategory {
        case .control, .format, .lineSeparator, .paragraphSeparator:
            text += "\\u{\(String(scalar.value, radix: 16))}"
        default:
            if scalar == "\\" { text.append("\\") }
            text.unicodeScalars.append(scalar)
        }
    }
    return text
}

struct WorktreeReport: Decodable, Sendable {
    let worktrees: [Worktree]
    let warnings: [String]
    let detected_bytes: UInt64
    let eligible_bytes: UInt64
}

struct Worktree: Decodable, Identifiable, Sendable {
    var id: Data { Data(path.utf8) }
    let path: String
    let repository: String
    let branch: String?
    let head: String
    let age_days: UInt64?
    let activity: String
    let locked: Bool
    let pinned: Bool
    let bytes: UInt64
    let complete: Bool
    let blocked: String?
    let bases: [String]
    let artifacts: [WorktreeArtifact]
    let detected_bytes: UInt64
    let eligible_bytes: UInt64
}

struct WorktreeArtifact: Decodable, Identifiable, Sendable {
    var id: Data { Data(path.utf8) }
    let path: String
    let kind: String
    let bytes: UInt64
    let blocked: String?
    let expensive: Bool
    let evidence: String
}

enum WorktreeAction: String, Codable, Sendable {
    case build, dependency, remove

    var title: String {
        switch self {
        case .build: "Clean Builds"
        case .dependency: "Clean Dependencies"
        case .remove: "Remove Worktree"
        }
    }
}

struct WorktreeSummary: Decodable, Sendable {
    let action: WorktreeAction
    let path: String
    let repository: String
    let branch: String?
    let head: String
    let base: String?
    let base_head: String?
    let unmerged: Bool
    let bytes: UInt64
    let targets: [String]
    let impact: String
    let activity: String
}

struct WorktreeReview: Decodable, Identifiable, Sendable {
    var id: String { token }
    let token: String
    let summary: WorktreeSummary
}

struct WorktreeOutcome: Decodable, Sendable {
    let path: String
    let status: String
    let bytes: UInt64
    let message: String
}

private struct ScanRequest: Encodable {
    let op = "scan"
    let roots: [String]
}

private struct PreviewRequest: Encodable {
    let op = "preview"
    let path: String
    let action: WorktreeAction
    let targets: [String]
    let base: String?
}

private struct ConfirmRequest: Encodable {
    let op = "confirm"
    let token: String
    let acknowledge_unmerged: Bool
    let idle: Bool
}

private struct WorktreeResults: Decodable {
    let results: [WorktreeOutcome]
}

private struct WorktreeError: LocalizedError {
    let message: String
    var errorDescription: String? { message }
}

private struct Reply<Value: Decodable>: Decodable {
    let value: Value

    private enum CodingKeys: CodingKey { case error }

    init(from decoder: Decoder) throws {
        let fields = try decoder.container(keyedBy: CodingKeys.self)
        if let error = try fields.decodeIfPresent(String.self, forKey: .error) {
            throw WorktreeError(message: worktreeText(error))
        }
        value = try Value(from: decoder)
    }
}

// Scan, preview and confirm share a single helper and its one-use approvals.
// Never reconnect or replay an action when a reply is missing.
actor WorktreeCleaner {
    private var session: DustProcessSession?
    private var pendingToken: String?

    private func request<T: Decodable>(_ payload: some Encodable) throws -> T {
        guard let session, session.isRunning else {
            throw WorktreeError(message: "Worktree session expired. Scan again.")
        }
        do {
            try session.send(payload)
            return try session.receive(Reply<T>.self).value
        } catch let error as WorktreeError {
            throw error
        } catch {
            session.close()
            self.session = nil
            throw error
        }
    }

    func scan(_ roots: [String]) throws -> WorktreeReport {
        pendingToken = nil
        if session?.isRunning != true {
            session?.close()
            session = try DustProcessSession(arguments: ["worktrees", "desktop"])
        }
        return try request(ScanRequest(roots: roots))
    }

    func preview(_ tree: Worktree, artifact: WorktreeArtifact?, base: String?) throws -> WorktreeReview {
        pendingToken = nil
        let action: WorktreeAction
        if let artifact {
            guard let kind = WorktreeAction(rawValue: artifact.kind), kind != .remove,
                  artifact.blocked == nil, base == nil else {
                throw WorktreeError(message: "This artifact is unavailable for cleanup.")
            }
            action = kind
        } else {
            guard tree.blocked == nil, let base,
                  tree.bases.contains(where: { $0.utf8.elementsEqual(base.utf8) }) else {
                throw WorktreeError(message: "Select a local base branch before reviewing removal.")
            }
            action = .remove
        }
        let targets = artifact.map { [$0.path] } ?? []
        let review: WorktreeReview = try request(PreviewRequest(
            path: tree.path, action: action, targets: targets, base: base
        ))
        let summary = review.summary
        guard !review.token.isEmpty, summary.action == action,
              summary.path.utf8.elementsEqual(tree.path.utf8),
              summary.repository.utf8.elementsEqual(tree.repository.utf8),
              summary.branch.map({ Data($0.utf8) }) == tree.branch.map({ Data($0.utf8) }),
              summary.head == tree.head,
              summary.base.map({ Data($0.utf8) }) == base.map({ Data($0.utf8) }),
              summary.targets.map({ Data($0.utf8) }) == targets.map({ Data($0.utf8) }),
              action == .remove ? (summary.base_head?.isEmpty == false && summary.branch != nil) : !summary.unmerged
        else {
            throw WorktreeError(message: "The worktree changed. Scan again before reviewing.")
        }
        pendingToken = review.token
        return review
    }

    func cancel(_ review: WorktreeReview) {
        if pendingToken == review.token { pendingToken = nil }
    }

    func confirm(_ review: WorktreeReview, acknowledged: Bool, idle: Bool) throws -> WorktreeOutcome {
        let summary = review.summary
        guard pendingToken == review.token, !summary.unmerged || acknowledged,
              summary.action != .remove || idle else {
            throw WorktreeError(message: "The review is incomplete or expired. Scan again.")
        }
        pendingToken = nil
        let reply: WorktreeResults = try request(ConfirmRequest(
            token: review.token, acknowledge_unmerged: acknowledged, idle: idle
        ))
        let expected = summary.targets.first ?? summary.path
        guard reply.results.count == 1, let outcome = reply.results.first,
              outcome.path.utf8.elementsEqual(expected.utf8) else {
            throw WorktreeError(message: "The helper returned an unexpected result.")
        }
        return outcome
    }

    deinit { session?.close() }
}
