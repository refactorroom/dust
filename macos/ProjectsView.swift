import SwiftUI

private enum StackFilter: String, CaseIterable, Identifiable {
    case all = "All Stacks"
    case rust = "Rust"
    case node = "Node"
    case python = "Python"
    case mixed = "Mixed"

    var id: String { rawValue }
}

private enum SortOrder: String, CaseIterable, Identifiable {
    case sizeDesc = "Largest"
    case activityOldest = "Oldest"
    case activityNewest = "Newest"
    case nameAsc = "Name"

    var id: String { rawValue }
}

struct ProjectsView: View {
    let mascot: NSImage
    let rescanTrigger: Int
    @Binding var hop: Int
    @Binding var busy: Bool
    @Binding var status: String

    @LocalState private var cleaner = ProjectCleaner()
    @LocalState private var roots: [String] = []
    @LocalState private var projects: [ProjectEntry] = []
    @LocalState private var warnings: [String] = []
    @LocalState private var searchText = ""
    @LocalState private var stackFilter: StackFilter = .all
    @LocalState private var sortOrder: SortOrder = .sizeDesc
    @LocalState private var aggressive = false
    @LocalState private var olderThanDays: Int?
    @LocalState private var expanded: Set<String> = []
    @LocalState private var hovered: String?
    @LocalState private var selectedRowID: String?
    @LocalState private var lastReviewedRowID: String?
    @FocusState private var focusedRowID: String?
    @LocalState private var pending: Review?
    @LocalState private var skipDismissFocusRestore = false
    @LocalState private var reviewedRows: [Cache] = []
    @LocalState private var failure: FailureReport?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var filteredProjects: [ProjectEntry] {
        let query = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        let filtered = projects.filter { project in
            if stackFilter != .all && project.stack != stackFilter.rawValue {
                return false
            }
            if !query.isEmpty {
                let matchesName = project.name.lowercased().contains(query)
                let matchesRoot = project.root.lowercased().contains(query)
                let matchesArtifact = project.artifacts.contains { $0.kindLabel.lowercased().contains(query) }
                if !matchesName && !matchesRoot && !matchesArtifact {
                    return false
                }
            }
            return true
        }
        return filtered.sorted { lhs, rhs in
            switch sortOrder {
            case .sizeDesc:
                if lhs.total_bytes != rhs.total_bytes { return lhs.total_bytes > rhs.total_bytes }
                return lhs.name.localizedStandardCompare(rhs.name) == .orderedAscending
            case .activityOldest:
                let lAge = lhs.activity.age_days ?? -1
                let rAge = rhs.activity.age_days ?? -1
                if lAge != rAge { return lAge > rAge }
                return lhs.total_bytes > rhs.total_bytes
            case .activityNewest:
                let lAge = lhs.activity.age_days ?? Int.max
                let rAge = rhs.activity.age_days ?? Int.max
                if lAge != rAge { return lAge < rAge }
                return lhs.total_bytes > rhs.total_bytes
            case .nameAsc:
                return lhs.name.localizedStandardCompare(rhs.name) == .orderedAscending
            }
        }
    }

    private var visibleRowIDs: [String] {
        var ids: [String] = []
        for project in filteredProjects {
            ids.append(project.id)
            if expanded.contains(project.id) {
                for artifact in project.artifacts {
                    ids.append("artifact:\(artifact.id)")
                }
            }
        }
        return ids
    }

    private var totalFilteredBytes: Int64 {
        filteredProjects.reduce(0) { $0 + $1.total_bytes }
    }

    private var bulkEligiblePairs: [(project: ProjectEntry, artifact: ArtifactEntry)] {
        filteredProjects.flatMap { project in
            project.bulkEligibleArtifacts.map { (project, $0) }
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            summaryHeader
            controlsBar
                .padding(.bottom, 10)
            if !roots.isEmpty {
                rootsStrip
                    .padding(.bottom, 10)
            }
            if !warnings.isEmpty {
                warningsBanner
                    .padding(.bottom, 8)
            }
            Divider()
            projectList
            Divider()
            footerBar
        }
        .onChange(of: rescanTrigger) { _, _ in
            Task { await scan() }
        }
        .onChange(of: aggressive) { _, _ in
            if !roots.isEmpty { Task { await scan() } }
        }
        .onChange(of: olderThanDays) { _, _ in
            if !roots.isEmpty { Task { await scan() } }
        }
        .sheet(item: $pending, onDismiss: {
            if !skipDismissFocusRestore {
                restoreFocus()
            }
        }) { review in
            ReviewSheet(
                review: review,
                rows: reviewedRows,
                onCancel: { pending = nil },
                onConfirm: {
                    skipDismissFocusRestore = true
                    pending = nil
                    Task { await confirmTrash(review) }
                }
            )
        }
        .sheet(item: $failure) { report in
            FailureSheet(report: report)
        }
    }

    // MARK: - Header & Controls

    private var summaryHeader: some View {
        HStack(spacing: 21) {
            Mascot(image: mascot, trigger: hop)
                .onHover { if $0 { hop += 1 } }
            VStack(alignment: .leading, spacing: 3) {
                Text("Project artifacts").foregroundStyle(muted).fontWeight(.medium)
                Text(roots.isEmpty ? "Select folders" : (busy && projects.isEmpty ? "—" : size(totalFilteredBytes)))
                    .font(.system(size: 36, weight: .semibold, design: .rounded))
                    .lineLimit(1)
                    .minimumScaleFactor(0.65)
                    .contentTransition(reduceMotion ? .identity : .numericText(value: Double(totalFilteredBytes)))
            }
            Spacer()
            Button { pickFolders() } label: {
                Label(roots.isEmpty ? "Choose Folders…" : "Add Folders…", systemImage: "folder.badge.plus")
            }
            .controlSize(.large)
            .disabled(busy)

            Button {
                let pairs = bulkEligiblePairs
                Task {
                    await prepareReview(
                        pairs: pairs,
                        focusRowID: selectedRowID ?? focusedRowID
                    )
                }
            } label: {
                Label("Review Trash", systemImage: "trash")
                    .fontWeight(.semibold)
                    .padding(.horizontal, 9)
                    .padding(.vertical, 4)
            }
            .buttonStyle(.borderedProminent)
            .tint(ocean)
            .controlSize(.large)
            .disabled(busy || bulkEligiblePairs.isEmpty)
        }
        .padding(.vertical, 13)
    }

    private var controlsBar: some View {
        HStack(spacing: 10) {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .foregroundStyle(muted)
                    .font(.system(size: 12))
                TextField("Search projects…", text: $searchText)
                    .textFieldStyle(.plain)
                if !searchText.isEmpty {
                    Button { searchText = "" } label: {
                        Image(systemName: "xmark.circle.fill")
                            .foregroundStyle(muted)
                            .font(.system(size: 12))
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(.white, in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(ink.opacity(0.12), lineWidth: 1)
            )

            Picker("Stack", selection: $stackFilter) {
                ForEach(StackFilter.allCases) { item in
                    Text(item.rawValue).tag(item)
                }
            }
            .labelsHidden()
            .frame(width: 112)

            Picker("Sort", selection: $sortOrder) {
                ForEach(SortOrder.allCases) { item in
                    Text(item.rawValue).tag(item)
                }
            }
            .labelsHidden()
            .frame(width: 96)

            Picker("Older than", selection: $olderThanDays) {
                Text("Any age").tag(Int?.none)
                Text("7+ days").tag(Int?.some(7))
                Text("30+ days").tag(Int?.some(30))
                Text("90+ days").tag(Int?.some(90))
            }
            .labelsHidden()
            .frame(width: 96)

            Toggle("Aggressive", isOn: $aggressive)
                .toggleStyle(.checkbox)
                .font(.callout)
                .help("Include .next, .nuxt, dist, build, .turbo, .parcel-cache, and .venv")
        }
    }

    private var rootsStrip: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(roots, id: \.self) { root in
                    HStack(spacing: 5) {
                        Image(systemName: "folder.fill")
                            .font(.system(size: 10))
                            .foregroundStyle(ocean)
                        Text(displayPath(root))
                            .font(.system(size: 11.5, design: .monospaced))
                            .lineLimit(1)
                        Button {
                            roots.removeAll { $0 == root }
                            if roots.isEmpty {
                                projects = []
                                warnings = []
                                status = "Choose folders to scan"
                            } else {
                                Task { await scan() }
                            }
                        } label: {
                            Image(systemName: "xmark")
                                .font(.system(size: 9, weight: .bold))
                                .foregroundStyle(muted)
                        }
                        .buttonStyle(.plain)
                        .accessibilityLabel("Remove folder \(root)")
                    }
                    .padding(.horizontal, 8)
                    .padding(.vertical, 4)
                    .background(ink.opacity(0.05), in: Capsule())
                }
            }
        }
    }

    private var warningsBanner: some View {
        HStack(spacing: 8) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 12))
                .foregroundStyle(.orange)
            Text(warnings.joined(separator: " • "))
                .font(.caption)
                .foregroundStyle(ink)
                .lineLimit(2)
            Spacer()
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 6)
        .background(Color.orange.opacity(0.1), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
    }

    // MARK: - List

    private var projectList: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(filteredProjects) { project in
                        projectRow(project)
                        Divider().padding(.leading, 14)
                    }
                }
                .frame(maxWidth: .infinity)
            }
            .scrollBounceBehavior(.basedOnSize)
            .onChange(of: selectedRowID) { _, newID in
                guard let newID else { return }
                withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.15)) {
                    proxy.scrollTo(newID)
                }
            }
            .onChange(of: focusedRowID) { _, newID in
                guard let newID else { return }
                withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.15)) {
                    proxy.scrollTo(newID)
                }
            }
        }
        .onKeyPress(.upArrow) {
            moveSelection(delta: -1)
            return .handled
        }
        .onKeyPress(.downArrow) {
            moveSelection(delta: 1)
            return .handled
        }
        .overlay {
            if roots.isEmpty {
                ContentUnavailableView {
                    Label("No project folders selected", systemImage: "folder.badge.plus")
                } description: {
                    Text("Choose one or more workspace folders to inspect rebuildable build artifacts.")
                } actions: {
                    Button("Choose Folders…") { pickFolders() }
                        .buttonStyle(.borderedProminent)
                        .tint(ocean)
                }
            } else if filteredProjects.isEmpty && !busy {
                ContentUnavailableView(
                    projects.isEmpty ? "No project artifacts found" : "No matching projects",
                    systemImage: "tray"
                )
            }
        }
    }

    private func projectRow(_ project: ProjectEntry) -> some View {
        let isExpanded = expanded.contains(project.id)
        let isSelected = selectedRowID == project.id || focusedRowID == project.id
        let cleanable = project.bulkEligibleArtifacts

        return VStack(spacing: 0) {
            HStack(spacing: 10) {
                Button {
                    selectedRowID = project.id
                    focusedRowID = project.id
                    withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                        if !expanded.insert(project.id).inserted {
                            expanded.remove(project.id)
                        }
                    }
                } label: {
                    HStack(spacing: 10) {
                        Image(systemName: "chevron.right")
                            .font(.caption.bold())
                            .foregroundStyle(muted)
                            .rotationEffect(.degrees(isExpanded ? 90 : 0))
                            .frame(width: 12)

                        VStack(alignment: .leading, spacing: 3) {
                            HStack(spacing: 6) {
                                Text(project.name)
                                    .font(.system(size: 14, weight: .semibold))
                                    .foregroundStyle(ink)
                                badge(project.stack, tint: stackColor(project.stack))
                                if project.pinned {
                                    badge("Pinned", tint: .orange)
                                }
                                if project.shared_workspace {
                                    badge("Shared workspace", tint: ocean)
                                }
                                badge(
                                    project.activity.badgeText,
                                    tint: project.activity.isKnown ? muted : .orange
                                )
                                .help(project.activity.detailText)
                            }
                            Text(displayPath(project.root))
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(muted)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                        Spacer(minLength: 8)
                        Text(size(project.total_bytes))
                            .monospacedDigit()
                            .fontWeight(.medium)
                            .foregroundStyle(ink)
                    }
                    .contentShape(Rectangle())
                }
                .buttonStyle(.plain)
                .focused($focusedRowID, equals: project.id)
                .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")

                Button {
                    selectedRowID = project.id
                    Task { await togglePin(project) }
                } label: {
                    Image(systemName: project.pinned ? "pin.slash.fill" : "pin")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(project.pinned ? .orange : muted)
                        .frame(width: 26, height: 26)
                        .background(ink.opacity(0.05), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                }
                .buttonStyle(.plain)
                .help(project.pinned ? "Unpin project" : "Pin project")
                .accessibilityLabel(project.pinned ? "Unpin \(project.name)" : "Pin \(project.name)")
                .disabled(busy)

                Button {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: project.root)])
                } label: {
                    Image(systemName: "folder")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(muted)
                        .frame(width: 26, height: 26)
                        .background(ink.opacity(0.05), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
                }
                .buttonStyle(.plain)
                .help("Reveal in Finder")
                .accessibilityLabel("Reveal \(project.name) in Finder")

                Button("Trash") {
                    selectedRowID = project.id
                    Task {
                        await prepareReview(
                            pairs: cleanable.map { (project, $0) },
                            focusRowID: project.id
                        )
                    }
                }
                .controlSize(.small)
                .disabled(busy || cleanable.isEmpty)
                .help(
                    project.pinned
                        ? "Unpin project before cleaning"
                        : (cleanable.isEmpty && !project.anyEligibleArtifacts.isEmpty
                            ? "Expand project to review Expensive artifacts individually"
                            : "Move project artifacts to Trash")
                )
            }
            .id(project.id)
            .padding(.horizontal, 8)
            .padding(.vertical, 10)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(isSelected ? ocean.opacity(0.08) : (hovered == project.id ? ink.opacity(0.03) : .clear))
            )
            .onHover { inside in
                hovered = inside ? project.id : nil
            }

            if isExpanded {
                VStack(spacing: 6) {
                    ForEach(project.artifacts) { artifact in
                        artifactRow(project: project, artifact: artifact)
                    }
                }
                .padding(.leading, 30)
                .padding(.trailing, 8)
                .padding(.bottom, 10)
            }
        }
    }

    private func artifactRow(project: ProjectEntry, artifact: ArtifactEntry) -> some View {
        let rowID = "artifact:\(artifact.id)"
        let isSelected = selectedRowID == rowID || focusedRowID == rowID
        return VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 8) {
                Text(artifact.kindLabel)
                    .font(.system(size: 12.5, weight: .semibold, design: .monospaced))
                    .foregroundStyle(ink)
                if artifact.aggressive {
                    badge("Aggressive", tint: .purple)
                }
                if artifact.isIndividualOnly {
                    badge("Individual review", tint: .orange)
                }
                if !artifact.eligible {
                    badge("Blocked", tint: .red)
                }
                Spacer()
                Text(size(artifact.bytes))
                    .font(.system(size: 12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(muted)

                Button {
                    NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: artifact.path)])
                } label: {
                    Image(systemName: "folder")
                        .font(.system(size: 11))
                        .foregroundStyle(muted)
                }
                .buttonStyle(.plain)
                .help("Reveal artifact in Finder")

                Button("Trash") {
                    selectedRowID = rowID
                    Task {
                        await prepareReview(
                            pairs: [(project, artifact)],
                            focusRowID: rowID
                        )
                    }
                }
                .controlSize(.mini)
                .disabled(busy || project.pinned || !artifact.eligible)
            }
            .focusable()
            .focused($focusedRowID, equals: rowID)

            Text(artifact.evidence)
                .font(.caption)
                .foregroundStyle(muted)

            if let shared = artifact.shared {
                Text("Shared workspace: \(shared.evidence) (\(shared.members.count) members)")
                    .font(.caption)
                    .foregroundStyle(ocean)
            }

            if let blocked = artifact.blocked_reason {
                Text(blocked)
                    .font(.caption)
                    .foregroundStyle(.red)
            }
        }
        .padding(.horizontal, 10)
        .padding(.vertical, 8)
        .background(
            RoundedRectangle(cornerRadius: 8, style: .continuous)
                .fill(isSelected ? ocean.opacity(0.08) : ink.opacity(0.035))
        )
        .id(rowID)
    }

    private var footerBar: some View {
        HStack {
            Text("\(filteredProjects.count) project\(filteredProjects.count == 1 ? "" : "s")")
                .font(.callout)
                .foregroundStyle(muted)
            Spacer()
            if busy {
                Button("Cancel Scan") {
                    Task { await cleaner.cancelScan() }
                }
                .buttonStyle(.plain)
                .foregroundStyle(ocean)
                .font(.callout)
            }
        }
        .padding(.vertical, 10)
    }

    // MARK: - Helpers

    private func badge(_ text: String, tint: Color) -> some View {
        Text(text)
            .font(.system(size: 10.5, weight: .medium))
            .foregroundStyle(tint)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(tint.opacity(0.11), in: Capsule())
    }

    private func stackColor(_ stack: String) -> Color {
        switch stack {
        case "Rust": return Color(red: 0.76, green: 0.27, blue: 0.14)
        case "Node": return Color(red: 0.17, green: 0.56, blue: 0.73)
        case "Python": return Color(red: 0.22, green: 0.46, blue: 0.67)
        default: return ocean
        }
    }

    private func displayPath(_ path: String) -> String {
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if path == home { return "~" }
        if path.hasPrefix(home + "/") {
            return "~" + path.dropFirst(home.count)
        }
        return path
    }

    private func moveSelection(delta: Int) {
        let ids = visibleRowIDs
        guard !ids.isEmpty else { return }
        if let current = focusedRowID ?? selectedRowID, let idx = ids.firstIndex(of: current) {
            let next = min(max(idx + delta, 0), ids.count - 1)
            selectedRowID = ids[next]
            focusedRowID = ids[next]
        } else {
            let target = delta >= 0 ? ids.first : ids.last
            selectedRowID = target
            focusedRowID = target
        }
    }

    private func restoreFocus(targetID: String? = nil, previousIndex: Int? = nil) {
        let surviving = visibleRowIDs
        let candidate = targetID ?? lastReviewedRowID ?? selectedRowID
        let restored: String?
        if surviving.isEmpty {
            restored = nil
        } else if let candidate, surviving.contains(candidate) {
            restored = candidate
        } else if let previousIndex {
            restored = surviving[min(previousIndex, surviving.count - 1)]
        } else {
            restored = surviving.first
        }
        selectedRowID = restored
        DispatchQueue.main.async {
            focusedRowID = restored
        }
    }

    private func pickFolders() {
        let panel = NSOpenPanel()
        panel.canChooseFiles = false
        panel.canChooseDirectories = true
        panel.allowsMultipleSelection = true
        panel.canCreateDirectories = false
        panel.prompt = "Scan"
        panel.message = "Choose workspace or project folders to scan for build artifacts."
        guard panel.runModal() == .OK else { return }
        let chosen = panel.urls.map(\.path)
        var updated = roots
        for path in chosen where !updated.contains(path) {
            updated.append(path)
        }
        roots = updated
        Task { await scan() }
    }

    // MARK: - Actions

    @MainActor
    private func scan() async {
        guard !roots.isEmpty else {
            status = "Choose folders to scan"
            return
        }
        busy = true
        defer { busy = false }
        status = "Scanning projects…"
        do {
            let response = try await cleaner.scan(
                roots: roots,
                aggressive: aggressive,
                olderThanDays: olderThanDays
            )
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.35)) {
                projects = response.projects
                warnings = response.warnings
                hop += 1
            }
            if response.cancelled {
                status = "Scan cancelled"
            } else {
                status = "Scanned " + Date.now.formatted(date: .omitted, time: .shortened)
            }
        } catch {
            failure = FailureReport(message: error.localizedDescription)
            status = "Scan unavailable"
        }
    }

    @MainActor
    private func togglePin(_ project: ProjectEntry) async {
        busy = true
        defer { busy = false }
        do {
            try await cleaner.setPin(path: project.root, pinned: !project.pinned)
            await scan()
        } catch {
            failure = FailureReport(message: error.localizedDescription)
        }
    }

    @MainActor
    private func prepareReview(pairs: [(project: ProjectEntry, artifact: ArtifactEntry)], focusRowID: String?) async {
        guard !pairs.isEmpty else { return }
        lastReviewedRowID = focusRowID
        busy = true
        defer { busy = false }
        do {
            let ids = pairs.map(\.artifact.id)
            let review = try await cleaner.preview(ids: ids)
            reviewedRows = pairs.map { $0.artifact.toReviewCache(projectName: $0.project.name) }
            pending = review
        } catch {
            failure = FailureReport(message: "Review expired. Rescan before cleaning.")
        }
    }

    @MainActor
    private func confirmTrash(_ review: Review) async {
        busy = true
        let previousVisible = visibleRowIDs
        let targetID = lastReviewedRowID ?? selectedRowID
        let previousIndex = targetID.flatMap { previousVisible.firstIndex(of: $0) }
        defer {
            busy = false
            skipDismissFocusRestore = false
            restoreFocus(targetID: targetID, previousIndex: previousIndex)
        }
        status = "Moving reviewed items to Trash…"
        do {
            let results = try await cleaner.confirm(review)
            let errors = results.compactMap { result -> Cache? in
                guard let err = result.status.errorText else { return nil }
                return Cache(
                    id: result.target,
                    name: result.target,
                    bytes: result.bytes,
                    error: err,
                    impact: "",
                    eligible: false,
                    individual: false
                )
            }
            let movedCount = results.filter(\.status.isMoved).count
            let message = "Moved \(movedCount) of \(results.count) items to Trash"
            if !errors.isEmpty {
                failure = FailureReport(message: message, errors: errors)
            }
            await scan()
            status = message
        } catch {
            failure = FailureReport(message: error.localizedDescription)
            status = "Trash failed"
        }
    }
}
