import SwiftUI

private func storage(_ bytes: UInt64) -> String {
    size(Int64(clamping: bytes))
}

private func detail(_ value: String) -> some View {
    Text(verbatim: worktreeText(value))
        .font(.system(.caption, design: .monospaced))
        .foregroundStyle(muted)
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
}

private struct Selection: Identifiable {
    let review: WorktreeReview
    let artifact: WorktreeArtifact?
    var id: String { review.token }
}

struct WorktreesView: View {
    let mascot: NSImage
    let rescanTrigger: Int
    @Binding var hop: Int
    @Binding var busy: Bool
    @Binding var status: String

    @LocalState private var cleaner = WorktreeCleaner()
    @LocalState private var roots: [String] = []
    @LocalState private var report: WorktreeReport?
    @LocalState private var pending: Selection?
    @LocalState private var notice: String?
    @LocalState private var error: String?
    @LocalState private var reviewFailure: FailureReport?

    var body: some View {
        VStack(spacing: 0) {
            header
            if !roots.isEmpty { locations }
            Divider()
            ScrollView {
                LazyVStack(alignment: .leading, spacing: 12) {
                    if let notice {
                        HStack(alignment: .top) {
                            Text(verbatim: notice).textSelection(.enabled)
                            Spacer()
                            Button("Dismiss") { self.notice = nil }
                        }
                    }
                    if let error { warning(error) }
                    if let report {
                        ForEach(report.warnings.indices, id: \.self) { index in
                            warning(worktreeText(report.warnings[index]))
                        }
                        inventory(report)
                        if report.worktrees.isEmpty && report.warnings.isEmpty {
                            Text("No linked worktrees found in these locations.").foregroundStyle(muted)
                        }
                    }
                }
                .padding(.vertical, 12)
            }
            .overlay {
                if roots.isEmpty {
                    ContentUnavailableView {
                        Label("Find linked worktrees", systemImage: "arrow.triangle.branch")
                    } description: {
                        Text("Choose a repository, a checkout or a folder containing worktrees. Only selected locations are scanned.")
                    } actions: {
                        Button("Scan Codex Worktrees") {
                            let home = FileManager.default.homeDirectoryForCurrentUser
                            add([home.appendingPathComponent(".codex/worktrees").path])
                        }
                        .help("Scan ~/.codex/worktrees")
                    }
                } else if busy && report == nil && notice == nil {
                    ProgressView(status)
                }
            }
            Divider()
            Text("Builds and dependencies go to Trash. Removing a checkout bypasses Trash and requires 30 days of inactivity plus your confirmation.")
                .font(.callout).foregroundStyle(muted)
                .frame(maxWidth: .infinity, alignment: .leading)
                .padding(.vertical, 10)
        }
        .disabled(busy)
        .onChange(of: rescanTrigger) { _, _ in rescan() }
        .sheet(item: $reviewFailure) { report in FailureSheet(report: report) }
        .sheet(item: $pending) { choice in
            WorktreeReviewSheet(
                selection: choice,
                cancel: {
                    pending = nil
                    status = "Review canceled"
                    Task { await cleaner.cancel(choice.review) }
                },
                confirm: { acknowledged, idle in
                    guard pending?.id == choice.id, !busy else { return }
                    pending = nil
                    busy = true
                    Task { await execute(choice.review, acknowledged: acknowledged, idle: idle) }
                }
            )
            .interactiveDismissDisabled()
        }
    }

    private var header: some View {
        HStack(spacing: 16) {
            Mascot(image: mascot, trigger: hop)
            VStack(alignment: .leading, spacing: 4) {
                Text("Detected artifacts").foregroundStyle(muted).fontWeight(.medium)
                Text(report.map { storage($0.detected_bytes) } ?? "—")
                    .font(.system(size: 32, weight: .semibold, design: .rounded))
                    .lineLimit(1).minimumScaleFactor(0.65)
                if let report {
                    let partial = report.worktrees.contains { !$0.complete }
                    Text("\(storage(report.eligible_bytes)) eligible\(partial ? " · Partial scan" : "")")
                        .font(.callout).foregroundStyle(muted)
                }
            }
            Spacer()
            Button(action: chooseFolders) {
                Label(roots.isEmpty ? "Choose Folders…" : "Add Folders…", systemImage: "folder.badge.plus")
            }
            .buttonStyle(.borderedProminent).tint(ocean).controlSize(.large)
            .keyboardShortcut("o")
        }.padding(.vertical, 10)
    }

    private var locations: some View {
        ScrollView(.horizontal) {
            HStack(spacing: 16) {
                ForEach(roots.indices, id: \.self) { index in
                    let path = worktreeText(roots[index])
                    HStack(spacing: 5) {
                        Image(systemName: "folder").foregroundStyle(ocean)
                        Text(verbatim: path).font(.caption.monospaced())
                        Button {
                            roots.remove(at: index)
                            rescan()
                        } label: {
                            Image(systemName: "xmark.circle.fill")
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Stop scanning \(path)")
                    }
                }
            }
        }.padding(.bottom, 10)
    }

    private func warning(_ message: String) -> some View {
        HStack(alignment: .top) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            Text(verbatim: message).textSelection(.enabled)
        }
        .font(.callout)
        .padding(10).frame(maxWidth: .infinity, alignment: .leading)
        .background(Color.orange.opacity(0.10), in: RoundedRectangle(cornerRadius: 8))
    }

    private func inventory(_ report: WorktreeReport) -> some View {
        let groups = Dictionary(grouping: report.worktrees) { Data($0.repository.utf8) }
        return ForEach(groups.keys.sorted(by: { $0.lexicographicallyPrecedes($1) }), id: \.self) { key in
            if let trees = groups[key], let first = trees.first {
                HStack {
                    Image(systemName: "folder.fill").foregroundStyle(ocean)
                    Text(verbatim: worktreeText(first.repository)).textSelection(.enabled)
                }.font(.headline)
                ForEach(trees) { tree in
                    CheckoutRow(tree: tree) { artifact, base in
                        prepare(tree, artifact: artifact, base: base)
                    }
                    Divider()
                }
            }
        }
    }

    private func chooseFolders() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.showsHiddenFiles = true
        panel.allowsMultipleSelection = true
        panel.canCreateDirectories = false
        panel.prompt = "Scan"
        panel.message = "Select repositories, linked checkouts or worktree locations."
        guard panel.runModal() == .OK else { return }
        add(panel.urls.map(\.path))
    }

    private func add(_ paths: [String]) {
        for path in paths where !roots.contains(where: { $0.utf8.elementsEqual(path.utf8) }) {
            roots.append(path)
        }
        rescan()
    }

    private func rescan() {
        guard !busy, pending == nil else { return }
        report = nil
        error = nil
        guard !roots.isEmpty else {
            notice = nil
            status = "Choose a location"
            return
        }
        busy = true
        Task { await scan() }
    }

    private func scan() async {
        status = "Scanning worktrees…"
        defer { busy = false }
        do {
            let result = try await cleaner.scan(roots)
            report = result
            status = result.worktrees.count == 1 ? "1 worktree" : "\(result.worktrees.count) worktrees"
            hop += 1
        } catch {
            self.error = error.localizedDescription
            status = "Scan unavailable"
        }
    }

    private func prepare(_ tree: Worktree, artifact: WorktreeArtifact?, base: String?) {
        guard !busy, pending == nil else { return }
        busy = true
        status = "Checking selection…"
        error = nil
        Task {
            defer { busy = false }
            do {
                let review = try await cleaner.preview(tree, artifact: artifact, base: base)
                pending = Selection(review: review, artifact: artifact)
                status = "Review selection"
            } catch {
                reviewFailure = FailureReport(message: error.localizedDescription)
                status = "Review unavailable"
            }
        }
    }

    private func execute(_ review: WorktreeReview, acknowledged: Bool, idle: Bool) async {
        report = nil
        error = nil
        status = review.summary.action == .remove ? "Removing worktree…" : "Moving to Trash…"
        do {
            let result = try await cleaner.confirm(review, acknowledged: acknowledged, idle: idle)
            let heading = "\(worktreeText(result.status.capitalized)) · \(storage(result.bytes))"
            notice = [heading, worktreeText(result.path), worktreeText(result.message)].joined(separator: "\n")
            if result.status == "moved" || result.status == "removed" {
                await scan()
            } else {
                status = "Rescan required"
                busy = false
            }
        } catch {
            status = "Outcome unknown"
            let path = review.summary.targets.first ?? review.summary.path
            notice = "Outcome unknown for \(worktreeText(path)). Inspect the location and rescan before retrying."
            self.error = error.localizedDescription
            busy = false
        }
    }
}

private struct CheckoutRow: View {
    let tree: Worktree
    let prepare: (WorktreeArtifact?, String?) -> Void
    @LocalState private var base: Data?

    var body: some View {
        DisclosureGroup {
            VStack(alignment: .leading, spacing: 9) {
                detail("HEAD  \(tree.head)")
                detail(tree.activity)
                Text("\(tree.locked ? "Locked" : "Unlocked") · \(tree.pinned ? "Pin applies" : "No pin")")
                    .font(.callout).foregroundStyle(muted)
                Text("Artifacts · \(storage(tree.detected_bytes)) detected · \(storage(tree.eligible_bytes)) eligible")
                    .fontWeight(.medium)
                ForEach(tree.artifacts) { artifact in
                    artifactRow(artifact)
                }
                Divider()
                removal
            }.padding(.vertical, 8)
        } label: {
            VStack(alignment: .leading, spacing: 4) {
                HStack(spacing: 8) {
                    Text(verbatim: worktreeText(tree.branch ?? "Detached HEAD")).fontWeight(.semibold)
                    if tree.pinned { Text("Pinned").font(.caption.bold()) }
                    if tree.locked { Text("Locked").font(.caption.bold()) }
                    Spacer()
                    Text(tree.age_days.map { "\($0)d since activity" } ?? "Age unknown")
                        .foregroundStyle(muted).font(.caption)
                    Text("\(storage(tree.bytes))\(tree.complete ? "" : " · Partial")")
                        .monospacedDigit()
                }
                detail(tree.path)
            }
        }
    }

    private func artifactRow(_ artifact: WorktreeArtifact) -> some View {
        let action = WorktreeAction(rawValue: artifact.kind)
        return VStack(alignment: .leading, spacing: 5) {
            HStack {
                Text(verbatim: worktreeText((artifact.path as NSString).lastPathComponent)).fontWeight(.semibold)
                Text(storage(artifact.bytes)).monospacedDigit()
                Spacer()
                if let action, action != .remove {
                    Button("\(action.title)…") { prepare(artifact, nil) }
                        .disabled(artifact.blocked != nil)
                        .help("Review \(worktreeText(artifact.path))")
                } else {
                    Text("Inspection only").font(.callout)
                }
            }
            detail(artifact.path)
            detail(artifact.evidence)
            if let reason = artifact.blocked {
                Text("Blocked · \(worktreeText(reason))").font(.callout)
            } else if artifact.expensive {
                Text("A rebuild or reinstall may need network access.").font(.callout)
            }
        }
        .padding(10).background(ink.opacity(0.04), in: RoundedRectangle(cornerRadius: 8))
    }

    @ViewBuilder
    private var removal: some View {
        if let reason = tree.blocked {
            Text("Removal blocked · \(worktreeText(reason))").font(.callout)
        } else if tree.bases.isEmpty {
            Text("Removal blocked · No other local base branch is available.").font(.callout)
        } else {
            HStack {
                Picker("Local base", selection: $base) {
                    Text("Choose branch…").tag(Data?.none)
                    ForEach(tree.bases.indices, id: \.self) { index in
                        let branch = tree.bases[index]
                        Text(verbatim: worktreeText(branch)).tag(Optional(Data(branch.utf8)))
                    }
                }
                Button("Remove Worktree…") {
                    guard let base, let branch = tree.bases.first(where: { Data($0.utf8) == base }) else { return }
                    prepare(nil, branch)
                }
                    .disabled(base == nil)
            }
        }
    }
}

private struct WorktreeReviewSheet: View {
    let selection: Selection
    let cancel: () -> Void
    let confirm: (Bool, Bool) -> Void

    @LocalState private var acknowledged = false
    @LocalState private var idle = false

    private var summary: WorktreeSummary { selection.review.summary }
    private var removal: Bool { summary.action == .remove }
    private var needsWarning: Bool { summary.unmerged && !acknowledged }

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            Label(needsWarning ? "Unmerged branch" : summary.action.title,
                  systemImage: removal ? "exclamationmark.triangle.fill" : "trash")
                .font(.title2.bold())
                .foregroundStyle(removal ? Color(red: 0.62, green: 0.11, blue: 0.14) : ocean)
            Text("\(storage(summary.bytes)) selected · Logical size").fontWeight(.medium)
            Divider()
            ScrollView {
                VStack(alignment: .leading, spacing: 10) {
                    field("Repository", summary.repository)
                    field("Checkout", summary.path)
                    field("Branch", summary.branch ?? "Detached HEAD")
                    field("HEAD", summary.head)
                    if let base = summary.base, let commit = summary.base_head {
                        field("Local base", base)
                        field("Base commit", commit)
                        Text(summary.unmerged ? "Unmerged into this base" : "Merged into this base")
                            .fontWeight(.medium)
                    }
                    field("Activity", summary.activity)
                    if let artifact = selection.artifact {
                        field("Move to Trash", artifact.path)
                        field("Evidence", artifact.evidence)
                    }
                }
            }
            .frame(height: 235)
            if needsWarning {
                Text("This branch contains work outside the selected base. Removing the checkout keeps the local branch and its commits. They may exist only on this computer.")
            } else {
                Text(verbatim: worktreeText(summary.impact))
                    .fixedSize(horizontal: false, vertical: true)
                if removal {
                    Toggle("I confirm this checkout is idle, including editors, builds and agents.", isOn: $idle)
                        .toggleStyle(.checkbox)
                } else {
                    Text("The checkout and source files stay in place.").fontWeight(.medium)
                }
            }
            Divider()
            HStack {
                Button("Cancel", role: .cancel, action: cancel).keyboardShortcut(.defaultAction)
                Spacer()
                if needsWarning {
                    Button("I Understand · Continue") { acknowledged = true }
                        .keyboardShortcut(.return, modifiers: .command)
                } else {
                    Button(removal ? "Remove Worktree" : "Move to Trash", role: removal ? .destructive : nil) {
                        confirm(acknowledged, idle)
                    }
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(removal && !idle)
                }
            }
        }
        .onExitCommand(perform: cancel)
        .foregroundStyle(ink)
        .padding(22)
        .frame(width: 540)
        .background(surface)
    }

    private func field(_ name: String, _ value: String) -> some View {
        VStack(alignment: .leading, spacing: 2) {
            Text(name).font(.callout.bold())
            detail(value)
        }
    }
}
