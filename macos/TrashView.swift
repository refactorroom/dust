import SwiftUI

private extension Array where Element == TrashItem {
    var logicalSize: String {
        size(reduce(Int64(0)) { $0 + Swift.min(Int64.max - $0, Int64(clamping: $1.bytes)) })
    }
}

struct TrashView: View {
    let mascot: NSImage
    let rescanTrigger: Int
    @Binding var hop: Int
    @Binding var busy: Bool
    @Binding var status: String

    @LocalState private var cleaner = TrashCleaner()
    @LocalState private var inventory: TrashInventory?
    @LocalState private var selected: Set<String> = []
    @LocalState private var pending: TrashPreview?
    @LocalState private var result: TrashReport?
    @LocalState private var error: String?

    private var choices: [TrashItem] {
        inventory?.items.filter { selected.contains($0.id) } ?? []
    }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 14) {
                    if let result { TrashResults(report: result) { self.result = nil } }
                    if let error { warning(error) }
                    if let inventory {
                        ForEach(inventory.warnings.indices, id: \.self) { index in
                            warning(worktreeText(inventory.warnings[index]))
                        }
                        if inventory.items.isEmpty && result == nil {
                            ContentUnavailableView {
                                Label("No verified items in Trash", systemImage: "trash")
                            } description: {
                                Text("Items Dust moves to Trash appear here when their receipts can be verified.")
                            }
                            .padding(.vertical, 24)
                        }
                        ForEach(inventory.items) { item in
                            HStack(alignment: .top, spacing: 12) {
                                Toggle("Select \(worktreeText(item.source))", isOn: selection(item.id))
                                    .toggleStyle(.checkbox)
                                    .labelsHidden()
                                TrashItemDetails(item: item)
                            }
                            Divider()
                        }
                    }
                }
                .padding(.vertical, 14)
            }
            .overlay {
                if busy && result == nil && inventory == nil { ProgressView(status) }
            }
            Divider()
            HStack {
                Text("Only verified items moved by Dust can be selected.")
                    .font(.callout).foregroundStyle(muted)
                Spacer()
                if !selected.isEmpty {
                    Button("Clear Selection") { selected.removeAll() }
                }
            }
            .padding(.vertical, 12)
        }
        .disabled(busy)
        .onChange(of: rescanTrigger) { _, _ in
            guard !busy, pending == nil else { return }
            busy = true
            Task { await refresh() }
        }
        .sheet(item: $pending) { preview in
            TrashReviewSheet(
                preview: preview,
                cancel: {
                    guard pending?.token == preview.token else { return }
                    pending = nil
                    busy = true
                    Task {
                        await cleaner.cancel(preview)
                        await refresh()
                        if inventory != nil { status = "Review canceled" }
                    }
                },
                confirm: { phrase in
                    guard !busy, pending?.token == preview.token, phrase == TrashPreview.phrase else { return }
                    pending = nil
                    busy = true
                    Task { await execute(preview, phrase: phrase) }
                }
            )
            .interactiveDismissDisabled()
        }
    }

    private var header: some View {
        HStack(spacing: 16) {
            Mascot(image: mascot, trigger: hop)
            VStack(alignment: .leading, spacing: 3) {
                Text(selected.isEmpty ? "Moved by Dust" : "Selected in Trash")
                    .foregroundStyle(muted).fontWeight(.medium)
                Text(selected.isEmpty ? inventory?.items.logicalSize ?? "—" : choices.logicalSize)
                    .font(.system(size: 32, weight: .semibold, design: .rounded))
                    .lineLimit(1).minimumScaleFactor(0.65)
                if let inventory {
                    Text("\(selected.count) of \(inventory.items.count) selected · Logical size")
                        .font(.callout).foregroundStyle(muted)
                }
            }
            Spacer()
            Button(action: prepare) {
                Label("Review Deletion", systemImage: "trash")
            }
            .buttonStyle(.borderedProminent).tint(ocean).controlSize(.large)
            .disabled(selected.isEmpty)
        }
        .padding(.vertical, 10)
    }

    private func warning(_ message: String) -> some View {
        Label {
            Text(verbatim: message).textSelection(.enabled)
        } icon: {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        }
        .font(.callout).padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 8))
    }

    private func selection(_ id: String) -> Binding<Bool> {
        Binding(get: { selected.contains(id) }, set: { include in
            if include { selected.insert(id) } else { selected.remove(id) }
        })
    }

    private func refresh() async {
        selected.removeAll()
        inventory = nil
        error = nil
        status = "Checking Trash…"
        defer { busy = false }
        do {
            let fresh = try await cleaner.list()
            inventory = fresh
            status = fresh.items.count == 1 ? "1 item" : "\(fresh.items.count) items"
            hop += 1
        } catch {
            self.error = error.localizedDescription
            status = "Scan unavailable"
        }
    }

    private func prepare() {
        let items = choices
        guard !items.isEmpty, pending == nil, !busy else { return }
        busy = true
        status = "Checking selection…"
        result = nil
        error = nil
        Task {
            defer { busy = false }
            do {
                pending = try await cleaner.preview(items)
                status = "Review selection"
            } catch {
                inventory = nil
                selected.removeAll()
                self.error = error.localizedDescription
                status = "Rescan required"
            }
        }
    }

    private func execute(_ preview: TrashPreview, phrase: String) async {
        selected.removeAll()
        inventory = nil
        status = "Deleting selected items…"
        do {
            result = try await cleaner.confirm(preview, phrase: phrase)
            await refresh()
        } catch {
            status = "Outcome unknown"
            self.error = "Dust couldn’t confirm which items were deleted. Check Trash and rescan before retrying. \(error.localizedDescription)"
            busy = false
        }
    }
}

private struct TrashItemDetails: View {
    let item: TrashItem

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack(alignment: .firstTextBaseline) {
                Text(verbatim: worktreeText((item.source as NSString).lastPathComponent))
                    .fontWeight(.semibold)
                Spacer()
                Text(size(Int64(clamping: item.bytes))).monospacedDigit()
            }
            Text("Moved \(Date(timeIntervalSince1970: Double(item.timestamp_unix)).formatted())")
                .font(.callout).foregroundStyle(muted)
            Text(verbatim: worktreeText(item.source))
                .font(.caption.monospaced()).textSelection(.enabled)
                .foregroundStyle(muted).fixedSize(horizontal: false, vertical: true)
            Text(verbatim: "In Trash · " + worktreeText(item.trashed))
                .font(.caption.monospaced()).textSelection(.enabled)
                .foregroundStyle(muted).fixedSize(horizontal: false, vertical: true)
        }
    }
}

private struct TrashReviewSheet: View {
    let preview: TrashPreview
    let cancel: () -> Void
    let confirm: (String) -> Void
    @LocalState private var phrase = ""

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label("Delete permanently?", systemImage: "exclamationmark.triangle")
                .font(.title2.bold())
            Text("\(preview.items.count) selected · \(preview.items.logicalSize) logical size")
                .foregroundStyle(muted)
            ScrollView {
                VStack(alignment: .leading, spacing: 12) {
                    ForEach(preview.items) { item in
                        TrashItemDetails(item: item)
                        Divider()
                    }
                }
            }.frame(height: 195)
            Text("You won’t be able to restore these items. Other items in Trash will stay where they are.")
                .fixedSize(horizontal: false, vertical: true)
            Text("Type **\(TrashPreview.phrase)** to confirm.")
            TextField("Confirmation", text: $phrase)
                .font(.body.monospaced()).textFieldStyle(.roundedBorder)
                .autocorrectionDisabled()
            Divider()
            HStack {
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.defaultAction)
                Spacer()
                Button("Delete Permanently", role: .destructive) { confirm(phrase) }
                    .buttonStyle(.borderedProminent).tint(.red)
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(phrase != TrashPreview.phrase)
            }
        }
        .onExitCommand(perform: cancel)
        .foregroundStyle(ink).padding(22).frame(width: 540).background(surface)
    }
}

private struct TrashResults: View {
    let report: TrashReport
    let dismiss: () -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Text("Deleted \(report.deleted) of \(report.outcomes.count)").font(.headline)
                Spacer()
                Button("Dismiss", action: dismiss)
            }
            HStack {
                metric("Free before", report.before)
                metric("Free after", report.after)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Observed change").font(.callout).foregroundStyle(muted)
                    Text(report.observedChange).font(.title3.bold()).foregroundStyle(ocean)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            }
            Text("Other disk activity and delayed space recovery can affect these readings.")
                .font(.callout).foregroundStyle(muted)
            Divider()
            ForEach(report.outcomes) { outcome in
                VStack(alignment: .leading, spacing: 3) {
                    Text(verbatim: "\(worktreeText(outcome.status.capitalized)) · \(worktreeText(outcome.source))")
                        .font(.caption.monospaced()).textSelection(.enabled)
                    if !outcome.message.isEmpty {
                        Text(verbatim: worktreeText(outcome.message))
                            .font(.callout).foregroundStyle(muted).textSelection(.enabled)
                    }
                }
            }
        }
        .padding(14).background(ocean.opacity(0.06), in: RoundedRectangle(cornerRadius: 12))
    }

    private func metric(_ label: String, _ bytes: UInt64?) -> some View {
        VStack(alignment: .leading, spacing: 4) {
            Text(label).font(.callout).foregroundStyle(muted)
            Text(bytes.map { size(Int64(clamping: $0)) } ?? "Unavailable")
                .font(.title3.weight(.medium)).monospacedDigit()
                .help(bytes.map { "\($0.formatted()) bytes" } ?? "Reading unavailable")
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}
