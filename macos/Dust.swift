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

private let ink = Color(red: 0.04, green: 0.14, blue: 0.26)
private let ocean = Color(red: 0.01, green: 0.39, blue: 0.76)
private let muted = Color(red: 0.29, green: 0.38, blue: 0.47)

extension Cache {
    var bulkItems: [Cache] {
        (parts.isEmpty ? [self] : parts).filter { $0.eligible && !$0.individual }
    }
    var style: (symbol: String, detail: String, color: Color) {
        switch name {
        case "Rust Cargo Cache": return ("shippingbox", "Registry packages and Git sources", Color(red: 0.86, green: 0.39, blue: 0.19))
        case "Go Cache": return ("chevron.left.forwardslash.chevron.right", "Modules, builds, tests and fuzzing", .cyan)
        case "npm Cache": return ("square.stack.3d.up", "Downloaded Node packages", .red)
        case "pnpm Store": return ("square.grid.2x2", "Shared package files", .orange)
        case "Yarn Cache": return ("archivebox", "Downloaded JavaScript packages", .blue)
        case "Xcode DerivedData": return ("hammer", "Build products and indexes", ocean)
        case "Homebrew Cache": return ("arrow.down.to.line", "Downloaded formulas and bottles", Color(red: 0.77, green: 0.55, blue: 0.12))
        default: return ("cube", eligible ? "Review before deletion" : "Inspect cache details", Color(red: 0.02, green: 0.62, blue: 0.65))
        }
    }
}

// Use the property wrapper on SDKs where the State macro requires full Xcode.
private typealias LocalState<Value> = State<Value>

struct Dashboard: View {
    private static let mascot = Bundle.main.url(forResource: "mascot", withExtension: "png")
        .flatMap { NSImage(contentsOf: $0) } ?? NSApp.applicationIconImage!

    @LocalState private var cleaner = Cleaner()
    @LocalState private var caches: [Cache] = []
    @LocalState private var pending: Review?
    @LocalState private var reviewedRows: [Cache] = []
    @LocalState private var setup = false
    @LocalState private var setupConfirmed = false
    @AppStorage("openedFullDiskAccess") private var openedSettings = false
    @LocalState private var busy = true
    @LocalState private var status = "Scanning caches…"
    @LocalState private var failure: String?
    @LocalState private var scan = 0
    @LocalState private var hop = 0
    @LocalState private var expanded: Set<String> = []
    @LocalState private var hovered: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    @MainActor
    private func prepare(_ selection: [Cache], bulk: Bool = false) async {
        guard setupConfirmed else { setup = true; return }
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
            failure = "Review expired. Rescan before cleaning."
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
                if !errors.isEmpty {
                    failure = errors.map { "\($0.name) — \($0.error)" }.joined(separator: "\n")
                }
                message = "Deleted \(results.count - errors.count) of \(results.count) items"
            }
            let items = try await cleaner.run().grouped
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.45)) {
                caches = items
                scan += 1
                hop += 1
            }
            status = message.isEmpty ? "Scanned " + Date.now.formatted(date: .omitted, time: .shortened) : message
        } catch {
            failure = error.localizedDescription
            caches = []
            status = "Scan unavailable"
        }
    }

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 8) {
                Image(systemName: "wind").foregroundStyle(ocean)
                    .symbolEffect(.bounce, value: reduceMotion ? 0 : scan)
                Text("dust").font(.system(size: 22, weight: .bold, design: .rounded))
                Spacer()
                if busy { ProgressView().controlSize(.small) }
                Text(status).font(.callout).foregroundStyle(muted)
                Button { Task { await refresh() } } label: {
                    Label("Rescan", systemImage: "arrow.clockwise")
                }.keyboardShortcut("r").disabled(busy)
            }.font(.title2).padding(.top, 6)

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
                            .keyframeAnimator(initialValue: 1.0, trigger: reduceMotion ? 0 : scan) { view, value in
                                view.opacity(value).offset(y: (1 - value) * 12)
                            } keyframes: { _ in
                                MoveKeyframe(0.0)
                                LinearKeyframe(0.0, duration: Double(index) * 0.065)
                                CubicKeyframe(1.0, duration: 0.35)
                            }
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
            Button { setup = true } label: {
                Label(setupConfirmed ? "Permanent deletion • Review Full Disk Access" : "Set up Full Disk Access to clean caches", systemImage: "lock.shield")
            }.buttonStyle(.plain)
                .foregroundStyle(muted).font(.callout).padding(.vertical, 12)
        }
        .padding(.horizontal, 28).frame(minWidth: 550, minHeight: 450)
        .foregroundStyle(ink).background(Color(red: 0.965, green: 0.982, blue: 1))
        .task { await refresh() }
        .alert("Set up Full Disk Access", isPresented: $setup) {
            Button("Open System Settings") {
                if let url = URL(string: "x-apple.systempreferences:com.apple.preference.security?Privacy_AllFiles"),
                   NSWorkspace.shared.open(url) { openedSettings = true }
            }
            if openedSettings {
                Button("I enabled Full Disk Access") {
                    setupConfirmed = true
                    Task { await refresh() }
                }
            }
            Button("Cancel", role: .cancel) {}
        } message: {
            Text("In Privacy & Security → Full Disk Access, add and enable Dust, then reopen it. This grants broad access to private files. Confirm setup manually before cleanup. Dust will still check each cache.")
        }
        .sheet(item: $pending) { review in
            VStack(alignment: .leading, spacing: 14) {
                Text("Permanently delete \(review.count) items (\(size(review.bytes)))?")
                    .font(.title2.bold())
                Text("This cannot be undone. Files bypass Trash.").foregroundStyle(.red)
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 10) {
                        ForEach(reviewedRows) { row in
                            Text(row.name + " · " + size(row.bytes)).fontWeight(.medium)
                            Text(row.impact).foregroundStyle(.secondary).textSelection(.enabled)
                            Divider()
                        }
                    }
                }.frame(maxHeight: 340)
                HStack {
                    Spacer()
                    Button("Cancel", role: .cancel) { pending = nil }.keyboardShortcut(.cancelAction)
                    Button("Permanently Delete", role: .destructive) {
                        pending = nil
                        Task { await refresh(review) }
                    }.buttonStyle(.borderedProminent).tint(.red)
                }
            }.padding(24).frame(width: 520)
        }
        .alert("Dust couldn’t finish", isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })) {
            Button("OK", role: .cancel) {}
        } message: { Text(failure ?? "") }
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
            Image(systemName: style.symbol).font(.system(size: 17, weight: .medium))
                .foregroundStyle(style.color).frame(width: 38, height: 38)
                .background(style.color.opacity(0.11), in: RoundedRectangle(cornerRadius: 10))
                .scaleEffect(hovered == cache.id && !reduceMotion ? 1.1 : 1)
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
