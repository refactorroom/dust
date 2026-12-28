import SwiftUI

private let crimson = Color(red: 0.84, green: 0.17, blue: 0.20)
private let crimsonInk = Color(red: 0.62, green: 0.11, blue: 0.14)

private struct CacheImpact {
    let path: String?
    let evidence: String?
    let note: String

    init(raw: String) {
        let parts = raw.components(separatedBy: " — ")
        if parts.count >= 3 {
            let p = parts[0].trimmingCharacters(in: .whitespacesAndNewlines)
            let e = parts[1].trimmingCharacters(in: .whitespacesAndNewlines)
            let n = parts.dropFirst(2).joined(separator: " — ").trimmingCharacters(in: .whitespacesAndNewlines)
            path = p.isEmpty ? nil : p
            evidence = e.isEmpty ? nil : e
            note = n
        } else if parts.count == 2 {
            let first = parts[0].trimmingCharacters(in: .whitespacesAndNewlines)
            let second = parts[1].trimmingCharacters(in: .whitespacesAndNewlines)
            if first.hasPrefix("/") {
                path = first
                evidence = nil
            } else {
                path = nil
                evidence = first.isEmpty ? nil : first
            }
            note = second
        } else {
            path = nil
            evidence = nil
            note = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        }
    }

    var displayPath: String? {
        guard let path, !path.isEmpty else { return nil }
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        if path == home { return "~" }
        if path.hasPrefix(home + "/") {
            return "~" + path.dropFirst(home.count)
        }
        return path
    }
}

private struct ReviewGroup: Identifiable {
    let id: String
    let name: String
    let items: [Cache]
    let bytes: Int64
    let style: (symbol: String, detail: String, color: Color)
    let sharedEvidence: String?
    let sharedNote: String?

    static func build(from rows: [Cache]) -> [ReviewGroup] {
        let grouped = Dictionary(grouping: rows) { $0.groupName }
        return grouped.map { name, members in
            let sorted = members.sorted { $0.bytes > $1.bytes }
            let impacts = sorted.map { CacheImpact(raw: $0.impact) }
            let distinctEvidence = Set(impacts.compactMap(\.evidence).filter { !$0.isEmpty })
            let distinctNotes = Set(impacts.map(\.note).filter { !$0.isEmpty })
            return ReviewGroup(
                id: name,
                name: name,
                items: sorted,
                bytes: sorted.total,
                style: sorted[0].style,
                sharedEvidence: distinctEvidence.count == 1 ? distinctEvidence.first : nil,
                sharedNote: distinctNotes.count == 1 ? distinctNotes.first : nil
            )
        }
        .sorted { $0.bytes > $1.bytes }
    }
}

struct ReviewSheet: View {
    let review: Review
    let rows: [Cache]
    let onCancel: () -> Void
    let onConfirm: () -> Void

    @LocalState private var expanded: Set<String> = []
    @LocalState private var showAllForGroup: Set<String> = []
    @LocalState private var hoveredGroup: String?
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    private var purgesGo: Bool { rows.contains { $0.groupName == "Go Cache" } }
    private var isTrash: Bool { review.mode == "trash" }
    private var accentColor: Color { isTrash ? ocean : crimson }
    private var bannerTextColor: Color { isTrash ? ocean : crimsonInk }
    private var groups: [ReviewGroup] { ReviewGroup.build(from: rows) }
    private var itemWord: String { review.count == 1 ? "item" : "items" }
    private var allExpanded: Bool { !groups.isEmpty && groups.allSatisfy { expanded.contains($0.id) } }

    var body: some View {
        VStack(spacing: 0) {
            header
            Divider().overlay(ink.opacity(0.08))
            content
            Divider().overlay(ink.opacity(0.08))
            footer
        }
        .frame(width: 560)
        .background(surface)
        .foregroundStyle(ink)
    }

    // MARK: - Header

    private var header: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(alignment: .center, spacing: 14) {
                ZStack {
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .fill(
                            LinearGradient(
                                colors: [accentColor.opacity(0.14), accentColor.opacity(0.06)],
                                startPoint: .topLeading,
                                endPoint: .bottomTrailing
                            )
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 12, style: .continuous)
                                .strokeBorder(accentColor.opacity(0.22), lineWidth: 1)
                        )
                    Image(systemName: isTrash ? "trash" : "trash.slash.fill")
                        .font(.system(size: 19, weight: .semibold))
                        .foregroundStyle(accentColor)
                }
                .frame(width: 44, height: 44)
                .accessibilityHidden(true)

                VStack(alignment: .leading, spacing: 2) {
                    Text(isTrash
                         ? "Move \(review.count) \(itemWord) to Trash?"
                         : "Permanently delete \(review.count) \(itemWord)?")
                        .font(.system(size: 17, weight: .bold, design: .rounded))
                        .foregroundStyle(ink)
                    Text(size(review.bytes) + (isTrash ? " will be moved to Trash" : purgesGo ? " estimated" : " will be freed immediately"))
                        .font(.system(size: 13.5, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(muted)
                }
                Spacer(minLength: 0)
            }

            HStack(spacing: 8) {
                Image(systemName: isTrash ? "info.circle.fill" : "exclamationmark.triangle.fill")
                    .font(.system(size: 12, weight: .semibold))
                    .foregroundStyle(accentColor)
                Text(isTrash
                     ? "Items can be restored from Trash."
                     : purgesGo
                     ? "Permanent deletion includes the entire Go build cache, even new entries. Downloaded modules are kept."
                     : "This cannot be undone. Files bypass Trash and are removed immediately.")
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(bannerTextColor)
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 11)
            .padding(.vertical, 8)
            .background(accentColor.opacity(0.07), in: RoundedRectangle(cornerRadius: 9, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(accentColor.opacity(0.18), lineWidth: 1)
            )

            if groups.count > 1 && review.bytes > 0 {
                breakdownBar
            }
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 18)
        .background(.white)
    }

    private var breakdownBar: some View {
        VStack(alignment: .leading, spacing: 6) {
            GeometryReader { bounds in
                HStack(spacing: 1.5) {
                    ForEach(groups) { group in
                        let share = Double(group.bytes) / Double(max(1, review.bytes))
                        let pct = Int((share * 100).rounded())
                        Rectangle()
                            .fill(group.style.color)
                            .frame(width: max(3, bounds.size.width * share - 1.5))
                            .opacity(hoveredGroup == nil || hoveredGroup == group.id ? 1 : 0.3)
                            .help("\(group.name) · \(size(group.bytes)) (\(pct)%)")
                    }
                }
            }
            .frame(height: 7)
            .background(ink.opacity(0.07))
            .clipShape(Capsule())
            .accessibilityHidden(true)
        }
    }

    // MARK: - Content

    @ViewBuilder
    private var content: some View {
        if rows.count == 1, let item = rows.first {
            singleItemCard(item)
                .padding(.horizontal, 22)
                .padding(.vertical, 16)
        } else {
            VStack(spacing: 10) {
                HStack {
                    Text(groups.count == 1 ? "Category summary" : "Breakdown by category")
                        .font(.system(size: 12, weight: .semibold))
                        .foregroundStyle(muted)
                        .textCase(.uppercase)
                        .tracking(0.4)
                    Spacer()
                    Button {
                        withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                            if allExpanded {
                                expanded.removeAll()
                            } else {
                                expanded = Set(groups.map(\.id))
                            }
                        }
                    } label: {
                        Text(allExpanded ? "Collapse all" : "Inspect items")
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(ocean)
                    }
                    .buttonStyle(.plain)
                }
                .padding(.horizontal, 22)
                .padding(.top, 14)

                ScrollView {
                    LazyVStack(spacing: 10) {
                        ForEach(groups) { group in
                            groupCard(group)
                        }
                    }
                    .padding(.horizontal, 22)
                    .padding(.bottom, 16)
                }
                .frame(maxHeight: 340)
                .scrollBounceBehavior(.basedOnSize)
            }
        }
    }

    private func singleItemCard(_ item: Cache) -> some View {
        let impact = CacheImpact(raw: item.impact)
        return VStack(alignment: .leading, spacing: 12) {
            HStack(spacing: 12) {
                CacheIcon(cache: item, size: 36)

                VStack(alignment: .leading, spacing: 2) {
                    Text(item.name)
                        .font(.system(size: 14, weight: .semibold))
                    if let evidence = impact.evidence {
                        Text(evidence)
                            .font(.system(size: 12))
                            .foregroundStyle(muted)
                    }
                }
                Spacer()
                Text(size(item.bytes))
                    .font(.system(size: 14, weight: .semibold))
                    .monospacedDigit()
            }

            if let displayPath = impact.displayPath, let fullPath = impact.path {
                HStack(spacing: 8) {
                    Text(displayPath)
                        .font(.system(size: 11.5, design: .monospaced))
                        .foregroundStyle(ink.opacity(0.82))
                        .lineLimit(2)
                        .truncationMode(.middle)
                        .textSelection(.enabled)
                        .help(fullPath)
                    Spacer(minLength: 4)
                    revealButton(path: fullPath)
                }
                .padding(.horizontal, 10)
                .padding(.vertical, 8)
                .background(ink.opacity(0.035), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
            }

            if !impact.note.isEmpty {
                Text(impact.note)
                    .font(.system(size: 12.5))
                    .foregroundStyle(muted)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .padding(14)
        .background(.white, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(ink.opacity(0.09), lineWidth: 1)
        )
    }

    private func groupCard(_ group: ReviewGroup) -> some View {
        let isExpanded = expanded.contains(group.id)
        let isHovered = hoveredGroup == group.id
        let share = review.bytes > 0 ? Int((Double(group.bytes) / Double(review.bytes) * 100).rounded()) : 0
        let limit = 40
        let showingAll = showAllForGroup.contains(group.id)
        let visibleItems = showingAll ? group.items : Array(group.items.prefix(limit))

        return VStack(alignment: .leading, spacing: 0) {
            Button {
                withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                    if !expanded.insert(group.id).inserted {
                        expanded.remove(group.id)
                    }
                }
            } label: {
                HStack(spacing: 12) {
                    CacheIcon(cache: group.items[0], size: 34)

                    VStack(alignment: .leading, spacing: 2) {
                        HStack(spacing: 7) {
                            Text(group.name)
                                .font(.system(size: 13.5, weight: .semibold))
                                .foregroundStyle(ink)
                            if group.items.count > 1 {
                                Text("\(group.items.count) items")
                                    .font(.system(size: 11, weight: .medium))
                                    .foregroundStyle(muted)
                                    .padding(.horizontal, 7)
                                    .padding(.vertical, 1.5)
                                    .background(ink.opacity(0.055), in: Capsule())
                            }
                        }

                        if let sharedEvidence = group.sharedEvidence {
                            Text(sharedEvidence)
                                .font(.system(size: 11.5))
                                .foregroundStyle(muted)
                                .lineLimit(1)
                        } else if group.items.count == 1, let displayPath = CacheImpact(raw: group.items[0].impact).displayPath {
                            Text(displayPath)
                                .font(.system(size: 11, design: .monospaced))
                                .foregroundStyle(muted)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }

                    Spacer(minLength: 8)

                    VStack(alignment: .trailing, spacing: 1) {
                        Text(size(group.bytes))
                            .font(.system(size: 13.5, weight: .semibold))
                            .monospacedDigit()
                            .foregroundStyle(ink)
                        if groups.count > 1 {
                            Text("\(share)%")
                                .font(.system(size: 11, weight: .medium))
                                .monospacedDigit()
                                .foregroundStyle(muted)
                        }
                    }

                    Image(systemName: "chevron.right")
                        .font(.system(size: 11, weight: .bold))
                        .foregroundStyle(muted.opacity(0.8))
                        .rotationEffect(.degrees(isExpanded ? 90 : 0))
                        .frame(width: 14)
                }
                .padding(.horizontal, 13)
                .padding(.vertical, 11)
                .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityValue(isExpanded ? "Expanded" : "Collapsed")

            if let note = group.sharedNote {
                Text(note)
                    .font(.system(size: 11.5))
                    .foregroundStyle(muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.leading, 59)
                    .padding(.trailing, 14)
                    .padding(.bottom, 11)
            }

            if isExpanded {
                Divider().overlay(ink.opacity(0.07))
                VStack(spacing: 0) {
                    ForEach(Array(visibleItems.enumerated()), id: \.element.id) { idx, item in
                        itemRow(item, groupSharedNote: group.sharedNote, groupSharedEvidence: group.sharedEvidence)
                        if idx < visibleItems.count - 1 {
                            Divider().overlay(ink.opacity(0.05)).padding(.leading, 13)
                        }
                    }

                    if !showingAll && group.items.count > limit {
                        Divider().overlay(ink.opacity(0.06))
                        Button {
                            withAnimation(reduceMotion ? nil : .easeInOut(duration: 0.18)) {
                                _ = showAllForGroup.insert(group.id)
                            }
                        } label: {
                            Text("Show all \(group.items.count) items (\(group.items.count - limit) more)")
                                .font(.system(size: 12, weight: .medium))
                                .foregroundStyle(ocean)
                                .frame(maxWidth: .infinity)
                                .padding(.vertical, 9)
                                .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                    }
                }
                .background(group.style.color.opacity(0.03))
            }
        }
        .background(.white, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(isHovered ? group.style.color.opacity(0.35) : ink.opacity(0.09), lineWidth: 1)
        )
        .onHover { inside in
            withAnimation(reduceMotion ? nil : .easeOut(duration: 0.13)) {
                hoveredGroup = inside ? group.id : nil
            }
        }
    }

    private func itemRow(_ item: Cache, groupSharedNote: String?, groupSharedEvidence: String?) -> some View {
        let impact = CacheImpact(raw: item.impact)
        let showItemNote = !impact.note.isEmpty && impact.note != groupSharedNote
        let showItemEvidence = impact.evidence != nil && impact.evidence != groupSharedEvidence

        return VStack(alignment: .leading, spacing: 3) {
            HStack(spacing: 8) {
                Text(item.title)
                    .font(.system(size: 12.5, weight: .medium))
                    .foregroundStyle(ink)
                    .lineLimit(1)
                if showItemEvidence, let evidence = impact.evidence {
                    Text("· \(evidence)")
                        .font(.system(size: 11.5))
                        .foregroundStyle(muted)
                        .lineLimit(1)
                }
                Spacer(minLength: 8)
                Text(size(item.bytes))
                    .font(.system(size: 12, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(ink.opacity(0.78))
                if let fullPath = impact.path {
                    revealButton(path: fullPath)
                }
            }

            if let displayPath = impact.displayPath, let fullPath = impact.path {
                Text(displayPath)
                    .font(.system(size: 11, design: .monospaced))
                    .foregroundStyle(muted.opacity(0.9))
                    .lineLimit(1)
                    .truncationMode(.middle)
                    .textSelection(.enabled)
                    .help(fullPath)
            }

            if showItemNote {
                Text(impact.note)
                    .font(.system(size: 11.5))
                    .foregroundStyle(muted)
                    .fixedSize(horizontal: false, vertical: true)
                    .padding(.top, 1)
            }
        }
        .padding(.horizontal, 13)
        .padding(.vertical, 8)
    }

    private func revealButton(path: String) -> some View {
        Button {
            NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
        } label: {
            Image(systemName: "folder")
                .font(.system(size: 11, weight: .medium))
                .foregroundStyle(muted)
                .frame(width: 22, height: 22)
                .background(ink.opacity(0.05), in: RoundedRectangle(cornerRadius: 6, style: .continuous))
        }
        .buttonStyle(.plain)
        .help("Reveal in Finder")
        .accessibilityLabel("Reveal \(path) in Finder")
    }

    // MARK: - Footer

    private var footer: some View {
        HStack(spacing: 10) {
            Text("\(review.count) \(itemWord) · \(size(review.bytes))")
                .font(.system(size: 12.5, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(muted)
            Spacer()
            Button("Cancel", role: .cancel, action: onCancel)
                .keyboardShortcut(.cancelAction)
                .controlSize(.large)
            if isTrash {
                Button(action: onConfirm) {
                    Label("Move to Trash", systemImage: "trash")
                        .fontWeight(.semibold)
                        .padding(.horizontal, 4)
                }
                .buttonStyle(.borderedProminent)
                .tint(ocean)
                .controlSize(.large)
            } else {
                Button(role: .destructive, action: onConfirm) {
                    Label("Permanently Delete", systemImage: "trash.fill")
                        .fontWeight(.semibold)
                        .padding(.horizontal, 4)
                }
                .buttonStyle(.borderedProminent)
                .tint(crimson)
                .controlSize(.large)
            }
        }
        .padding(.horizontal, 22)
        .padding(.vertical, 14)
        .background(.white)
    }
}
