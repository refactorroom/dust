import SwiftUI

@main
struct DustApp: App {
    var body: some Scene {
        Window("Dust", id: "dashboard") {
            Dashboard().preferredColorScheme(.light)
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 650, height: 670)
        .windowResizability(.contentMinSize)
    }
}

let ink = Color(red: 0.04, green: 0.14, blue: 0.26)
let ocean = Color(red: 0.01, green: 0.39, blue: 0.76)
let muted = Color(red: 0.29, green: 0.38, blue: 0.47)
let surface = Color(red: 0.965, green: 0.982, blue: 1)

extension Cache {
    var groupName: String {
        name.components(separatedBy: " / ")[0]
    }
    var bulkItems: [Cache] {
        (parts.isEmpty ? [self] : parts).filter { $0.eligible && !$0.individual }
    }
    var style: (symbol: String, detail: String, color: Color) {
        switch groupName {
        case "Rust Cargo Cache": return ("gearshape", "Registry packages and Git sources", Color(red: 0.76, green: 0.27, blue: 0.14))
        case "Go Cache": return ("chevron.left.forwardslash.chevron.right", "Builds and tests · Keeps downloaded modules", Color(red: 0.00, green: 0.62, blue: 0.78))
        case "gopls": return ("text.magnifyingglass", "Go language server index cache", Color(red: 0.06, green: 0.46, blue: 0.43))
        case "golangci-lint": return ("checkmark.seal", "Go linter analysis cache", Color(red: 0.05, green: 0.56, blue: 0.53))
        case "npm Cache": return ("shippingbox", "Downloaded Node packages", Color(red: 0.78, green: 0.21, blue: 0.21))
        case "pnpm Store": return ("square.grid.2x2", "Shared package files", Color(red: 0.88, green: 0.48, blue: 0.11))
        case "Yarn Cache": return ("archivebox", "Downloaded JavaScript packages", Color(red: 0.17, green: 0.56, blue: 0.73))
        case "Xcode DerivedData": return ("hammer", "Build products and indexes", ocean)
        case "Homebrew Cache": return ("mug", "Downloaded formulas and bottles", Color(red: 0.77, green: 0.49, blue: 0.09))
        case "pip Cache": return ("shippingbox", "Downloaded Python wheels and packages", Color(red: 0.22, green: 0.46, blue: 0.67))
        case "uv Cache": return ("bolt", "Python packages and virtual environments", Color(red: 0.43, green: 0.34, blue: 0.81))
        case "Docker Build Cache": return ("cube.transparent", "BuildKit layers and cache mounts", Color(red: 0.05, green: 0.60, blue: 0.86))
        case "Docker Dangling Images": return ("square.stack", "Untagged container image layers", Color(red: 0.08, green: 0.48, blue: 0.78))
        case "Gradle Cache": return ("cube", "Build outputs and downloaded artifacts", Color(red: 0.09, green: 0.54, blue: 0.45))
        case "Maven Cache": return ("cube", "Local Java repository artifacts", Color(red: 0.72, green: 0.26, blue: 0.22))
        default: return ("folder", eligible ? "Review before deletion" : "Inspect cache details", Color(red: 0.24, green: 0.42, blue: 0.56))
        }
    }
}

// Use the property wrapper on SDKs where the State macro requires full Xcode.
typealias LocalState<Value> = State<Value>

private enum DashboardTab: String, CaseIterable, Identifiable {
    case global = "Global Caches"
    case projects = "Projects"
    case worktrees = "Worktrees"
    case trash = "Trash"

    var id: String { rawValue }
}

struct Dashboard: View {
    private static let mascot = Bundle.main.url(forResource: "mascot", withExtension: "png")
        .flatMap { NSImage(contentsOf: $0) } ?? NSApp.applicationIconImage!

    @LocalState private var tab: DashboardTab = .global
    @LocalState private var cleaner = Cleaner()
    @LocalState private var caches: [Cache] = []
    @LocalState private var pending: Review?
    @LocalState private var reviewedRows: [Cache] = []
    @LocalState private var showingAccessHelp = false
    @LocalState private var busy = true
    @LocalState private var projectsBusy = false
    @LocalState private var worktreesBusy = false
    @LocalState private var trashBusy = false
    @LocalState private var status = "Scanning caches…"
    @LocalState private var projectsStatus = "Choose folders to scan"
    @LocalState private var worktreesStatus = "Choose a location"
    @LocalState private var trashStatus = "Checking Trash…"
    @LocalState private var failure: FailureReport?
    @LocalState private var scan = 0
    @LocalState private var projectRescan = 0
    @LocalState private var worktreeRescan = 0
    @LocalState private var trashRescan = 0
    @LocalState private var hop = 0
    @LocalState private var expanded: Set<String> = []
    @LocalState private var hovered: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @MainActor
    private func prepare(_ selection: [Cache], bulk: Bool = false) async {
        let rows = selection.flatMap { $0.parts.isEmpty ? [$0] : $0.parts }
            .filter { $0.eligible && (!bulk || !$0.individual) }
        guard !rows.isEmpty else { return }
        busy = true
        defer { busy = false }
        do {
            let review = try await cleaner.preview(rows)
            reviewedRows = rows
            pending = review
        } catch {
            failure = FailureReport(message: "Review expired. Rescan before cleaning.")
        }
    }

    @MainActor
    private func refresh(_ selection: Review? = nil) async {
        pending = nil
        hovered = nil
        busy = true
        defer { busy = false }
        status = selection == nil ? "Scanning caches…" : "Permanently deleting reviewed items…"
        do {
            var message = ""
            if let selection {
                let results = try await cleaner.run(selection)
                let errors = results.filter { !$0.error.isEmpty }
                message = "Deleted \(results.count - errors.count) of \(results.count) items"
                if errors.isEmpty && reviewedRows.contains(where: { $0.groupName == "Go Cache" }) {
                    message += " · \(size(results.total)) removed"
                }
                if !errors.isEmpty {
                    failure = FailureReport(message: message, errors: errors)
                }
            }
            let items = try await cleaner.run().grouped
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.45)) {
                caches = items
                scan += 1
                hop += 1
            }
            status = message.isEmpty ? "Scanned " + Date.now.formatted(date: .omitted, time: .shortened) : message
        } catch {
            if failure != nil {
                failure?.details.append("Rescan failed. " + error.localizedDescription)
            } else {
                failure = FailureReport(message: error.localizedDescription)
            }
            caches = []
            status = "Scan unavailable"
        }
    }

    private var activeBusy: Bool {
        switch tab {
        case .global: busy
        case .projects: projectsBusy
        case .worktrees: worktreesBusy
        case .trash: trashBusy
        }
    }

    private var activeStatus: String {
        switch tab {
        case .global: status
        case .projects: projectsStatus
        case .worktrees: worktreesStatus
        case .trash: trashStatus
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "wind").foregroundStyle(ocean)
                    .symbolEffect(.bounce, value: reduceMotion ? 0 : scan)
                Text("dust").font(.system(size: 22, weight: .bold, design: .rounded))
                Picker("View", selection: $tab) {
                    ForEach(DashboardTab.allCases) { item in
                        Text(item.rawValue).tag(item)
                    }
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .font(.body)
                .frame(width: 334)
                .padding(.leading, 4)
                .disabled(trashBusy)
                .onChange(of: tab) { _, next in
                    if next == .trash { trashRescan += 1 }
                }
                Spacer(minLength: 0)
                if activeBusy { ProgressView().controlSize(.small) }
                Text(activeStatus).font(.callout).foregroundStyle(muted).lineLimit(1).help(activeStatus)
                Button {
                    switch tab {
                    case .global:
                        Task { await refresh() }
                    case .projects:
                        projectRescan += 1
                    case .worktrees:
                        worktreeRescan += 1
                    case .trash:
                        trashRescan += 1
                    }
                } label: {
                    Label("Rescan", systemImage: "arrow.clockwise")
                }.keyboardShortcut("r").disabled(activeBusy)
            }.font(.title2).padding(.top, 6)

            ZStack {
                globalContent
                    .opacity(tab == .global ? 1 : 0)
                    .allowsHitTesting(tab == .global)
                    .accessibilityHidden(tab != .global)
                    .disabled(tab != .global)

                ProjectsView(
                    mascot: Self.mascot,
                    rescanTrigger: projectRescan,
                    hop: $hop,
                    busy: $projectsBusy,
                    status: $projectsStatus
                )
                .opacity(tab == .projects ? 1 : 0)
                .allowsHitTesting(tab == .projects)
                .accessibilityHidden(tab != .projects)
                .disabled(tab != .projects)

                WorktreesView(
                    mascot: Self.mascot,
                    rescanTrigger: worktreeRescan,
                    hop: $hop,
                    busy: $worktreesBusy,
                    status: $worktreesStatus
                )
                .opacity(tab == .worktrees ? 1 : 0)
                .allowsHitTesting(tab == .worktrees)
                .accessibilityHidden(tab != .worktrees)
                .disabled(tab != .worktrees)

                TrashView(
                    mascot: Self.mascot,
                    rescanTrigger: trashRescan,
                    hop: $hop,
                    busy: $trashBusy,
                    status: $trashStatus
                )
                .opacity(tab == .trash ? 1 : 0)
                .allowsHitTesting(tab == .trash)
                .accessibilityHidden(tab != .trash)
                .disabled(tab != .trash)
            }
        }
        .padding(.horizontal, 28).frame(minWidth: 600, minHeight: 450)
        .foregroundStyle(ink).background(surface)
        .task { await refresh() }
        .alert("Full Disk Access Help", isPresented: $showingAccessHelp) {
            Button("Open System Settings") {
                if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles") {
                    NSWorkspace.shared.open(url)
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("If a cache reports an access issue, you can enable Dust in Privacy & Security → Full Disk Access. This grants broad access to private files. Reopen Dust or rescan after changing the setting.")
        }
        .sheet(item: $pending) { review in
            ReviewSheet(
                review: review,
                rows: reviewedRows,
                onCancel: { pending = nil },
                onConfirm: {
                    pending = nil
                    Task { await refresh(review) }
                }
            )
        }
        .sheet(item: $failure) { report in
            FailureSheet(report: report)
        }
    }

    @ViewBuilder
    private var globalContent: some View {
        VStack(spacing: 0) {
            HStack(spacing: 21) {
                Mascot(image: Self.mascot, trigger: hop)
                    .onHover { if $0 { hop += 1 } }
                VStack(alignment: .leading, spacing: 3) {
                    Text("Cache size").foregroundStyle(muted).fontWeight(.medium)
                    Text(busy && caches.isEmpty ? "—" : size(caches.total))
                        .font(.system(size: 36, weight: .semibold, design: .rounded))
                        .lineLimit(1).minimumScaleFactor(0.65)
                        .contentTransition(reduceMotion ? .identity : .numericText(value: Double(caches.total)))
                }
                Spacer()
                Button { Task { await prepare(caches, bulk: true) } } label: {
                    Label("Review Cleanup", systemImage: "trash").fontWeight(.semibold)
                        .padding(.horizontal, 9).padding(.vertical, 4)
                }.buttonStyle(.borderedProminent).tint(ocean).controlSize(.large)
                    .disabled(busy || !caches.contains { !$0.bulkItems.isEmpty })
            }.padding(.vertical, 13)
            chart.padding(.bottom, 20)

            HStack {
                Text("Developer caches").font(.headline)
                Spacer()
                Text("Largest first").foregroundStyle(muted).font(.callout)
            }.padding(.bottom, 10)
            Divider()
            ScrollView {
                VStack(spacing: 0) {
                    ForEach(Array(caches.enumerated()), id: \.element.id) { index, cache in
                        row(cache)
                            .transition(reduceMotion ? .identity : .opacity.combined(with: .offset(y: 14))
                                .animation(.easeOut(duration: 0.38).delay(Double(index) * 0.075)))
                        Divider().padding(.leading, 54)
                    }
                }
                .frame(maxWidth: .infinity)
            }.scrollBounceBehavior(.basedOnSize).overlay {
                if caches.isEmpty && !busy {
                    ContentUnavailableView(status == "Scan unavailable" ? "Try scanning again" : "No caches found",
                                           systemImage: "tray")
                }
            }
            Divider()
            Button { showingAccessHelp = true } label: {
                Label("Full Disk Access Help", systemImage: "lock.shield")
            }.buttonStyle(.plain)
                .foregroundStyle(muted).font(.callout).padding(.vertical, 12)
        }
    }

    private var chart: some View {
        GeometryReader { bounds in
            HStack(spacing: 0) {
                ForEach(caches) { item in
                    let share = Double(item.bytes) / Double(caches.total)
                    Rectangle().fill(item.style.color)
                        .frame(width: bounds.size.width * share)
                        .opacity(hovered == nil || hovered == item.id ? 1 : 0.35)
                        .help(item.name + " · " + size(item.bytes))
                }
            }
        }
        .frame(height: 8).background(ink.opacity(0.07)).clipShape(Capsule())
        .keyframeAnimator(initialValue: 1.0, trigger: reduceMotion ? 0 : scan) { view, fraction in
            view.mask(alignment: .leading) { Rectangle().scaleEffect(x: fraction, anchor: .leading) }
        } keyframes: { _ in
            MoveKeyframe(0.0)
            CubicKeyframe(1.0, duration: 0.85)
        }
        .accessibilityHidden(true)
    }

    private func row(_ cache: Cache) -> some View {
        let style = cache.style
        return VStack(spacing: 0) {
            HStack(spacing: 14) {
                if cache.parts.isEmpty {
                    summary(cache)
                } else {
                    Button {
                        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                            if !expanded.insert(cache.id).inserted { expanded.remove(cache.id) }
                        }
                    } label: {
                        summary(cache).contentShape(Rectangle())
                    }
                    .buttonStyle(.plain)
                    .accessibilityValue(expanded.contains(cache.id) ? "Expanded" : "Collapsed")
                }
                cleanButton(cache)
            }
            .frame(height: 59).padding(.horizontal, 3)
            .contentShape(Rectangle())
            .onHover { inside in
                withAnimation(reduceMotion ? nil : .easeOut(duration: 0.13)) {
                    hovered = inside ? cache.id : nil
                }
            }
            if expanded.contains(cache.id) {
                VStack(spacing: 0) {
                    ForEach(cache.parts) { part in
                        HStack(spacing: 14) {
                            Text(part.title)
                            Spacer()
                            Text(size(part.bytes)).monospacedDigit().foregroundStyle(muted)
                            cleanButton(part)
                        }
                        .frame(height: 38)
                    }
                }
                .padding(.leading, 16).padding(.trailing, 3).padding(.vertical, 4)
                .background(style.color.opacity(0.055), in: RoundedRectangle(cornerRadius: 9))
                .padding(.leading, 54).padding(.bottom, 8)
            }
        }
    }

    private func cleanButton(_ cache: Cache) -> some View {
        Button("Clean") { Task { await prepare([cache], bulk: !cache.parts.isEmpty) } }
            .accessibilityLabel("Clean \(cache.name)").controlSize(.large)
            .tint(hovered == cache.id ? ocean : nil)
            .help(cache.impact)
            .disabled(busy || (cache.parts.isEmpty ? !cache.eligible : cache.bulkItems.isEmpty))
    }

    private func summary(_ cache: Cache) -> some View {
        let style = cache.style
        return HStack(spacing: 14) {
            CacheIcon(cache: cache, size: 38)
                .scaleEffect(hovered == cache.id && !reduceMotion ? 1.04 : 1)
            VStack(alignment: .leading, spacing: 3) {
                Text(cache.name).font(.system(size: 14, weight: .semibold))
                Text(style.detail).foregroundStyle(muted).font(.callout)
            }
            if !cache.parts.isEmpty {
                Image(systemName: "chevron.right").font(.caption.bold()).foregroundStyle(muted)
                    .rotationEffect(.degrees(expanded.contains(cache.id) ? 90 : 0))
            }
            Spacer()
            Text(size(cache.bytes)).monospacedDigit().fontWeight(.medium)
        }
    }
}
