import Foundation

struct TrashItem: Decodable, Identifiable, Sendable {
    let id: String
    let source: String
    let trashed: String
    let timestamp_unix: UInt64
    let bytes: UInt64

    func matches(_ item: TrashItem) -> Bool {
        id == item.id && timestamp_unix == item.timestamp_unix && bytes == item.bytes
            && source.utf8.elementsEqual(item.source.utf8)
            && trashed.utf8.elementsEqual(item.trashed.utf8)
    }
}

struct TrashInventory: Decodable, Sendable {
    let items: [TrashItem]
    let warnings: [String]
}

struct TrashPreview: Decodable, Identifiable, Sendable {
    static let phrase = "DELETE SELECTED"
    let token: String
    let items: [TrashItem]
    var id: String { token }
}

struct TrashReport: Decodable, Sendable {
    struct Outcome: Decodable, Identifiable, Sendable {
        let id: String
        let source: String
        let status: String
        let message: String
    }
    let outcomes: [Outcome]
    let before: UInt64?
    let after: UInt64?

    var deleted: Int { outcomes.filter { $0.status == "deleted" }.count }

    var observedChange: String {
        guard let before, let after else { return "Unavailable" }
        if after == before { return "0 B" }
        let increase = after > before
        let delta = increase ? after - before : before - after
        return (increase ? "+" : "−") + size(Int64(clamping: delta))
    }
}

private struct TrashRequest: Encodable {
    let action: String
    var ids: [String]?
    var token: String?
    var phrase: String?
}

private struct TrashReply: Decodable {
    let inventory: TrashInventory?
    let preview: TrashPreview?
    let report: TrashReport?
    let canceled: Bool?
    let error: String?
}

private struct TrashError: LocalizedError {
    let errorDescription: String?
    init(_ message: String) { errorDescription = message }
}

// The bundled helper owns the deletion plan. A new list starts a new review.
// Never reconnect or replay a confirmation after losing a response.
actor TrashCleaner {
    private var session: DustProcessSession?
    private var pending: TrashPreview?

    private func request(_ message: TrashRequest) throws -> TrashReply {
        guard let session, session.isRunning else {
            throw TrashError("The Trash review expired. Rescan to start again.")
        }
        do {
            try session.send(message)
            let reply = try session.receive(TrashReply.self)
            if let error = reply.error { throw TrashError(worktreeText(error)) }
            return reply
        } catch {
            session.close()
            self.session = nil
            throw error
        }
    }

    func list() throws -> TrashInventory {
        pending = nil
        if session?.isRunning != true {
            session?.close()
            session = try DustProcessSession(arguments: ["trash", "desktop"])
        }
        guard let result = try request(TrashRequest(action: "list")).inventory,
              result.items.allSatisfy({ !$0.id.isEmpty }),
              Set(result.items.map(\.id)).count == result.items.count else {
            throw TrashError("Dust couldn’t verify this list. Rescan Trash.")
        }
        return result
    }

    func preview(_ selected: [TrashItem]) throws -> TrashPreview {
        pending = nil
        guard !selected.isEmpty else { throw TrashError("Select at least one item.") }
        let ids = selected.map(\.id)
        guard let review = try request(TrashRequest(action: "preview", ids: ids)).preview,
              !review.token.isEmpty, review.items.count == selected.count,
              zip(review.items.sorted { $0.id < $1.id }, selected.sorted { $0.id < $1.id })
                .allSatisfy({ $0.matches($1) }) else {
            throw TrashError("The selected items changed. Rescan Trash and review them again.")
        }
        pending = review
        return review
    }

    func cancel(_ review: TrashPreview) {
        guard pending?.token == review.token else { return }
        pending = nil
        if (try? request(TrashRequest(action: "cancel")).canceled) != true {
            session?.close()
            session = nil
        }
    }

    func confirm(_ review: TrashPreview, phrase: String) throws -> TrashReport {
        guard let approval = pending, approval.token == review.token,
              phrase == TrashPreview.phrase else {
            throw TrashError("The Trash review is incomplete or expired.")
        }
        pending = nil
        let message = TrashRequest(action: "confirm", token: approval.token, phrase: phrase)
        guard let result = try request(message).report,
              result.outcomes.count == approval.items.count,
              zip(result.outcomes.sorted { $0.id < $1.id }, approval.items.sorted { $0.id < $1.id })
                .allSatisfy({ $0.id == $1.id && $0.source.utf8.elementsEqual($1.source.utf8) }) else {
            throw TrashError("Dust couldn’t verify the deletion results.")
        }
        return result
    }

    deinit { session?.close() }
}
