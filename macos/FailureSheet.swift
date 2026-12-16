import SwiftUI

struct FailureReport: Identifiable {
    let id = UUID()
    var details: [String]

    init(message: String, errors: [Cache] = []) {
        details = [message]
        let groups = Dictionary(grouping: errors, by: \.error)
        for reason in groups.keys.sorted() {
            let paths = groups[reason, default: []].map(\.name)
            let heading = reason == #"Skipped("identity, ownership, evidence or contents changed")"#
                ? "Dust skipped these items because they changed or could no longer be verified. Rescan before trying again."
                : reason
            details.append(heading + "\n\n" + paths.joined(separator: "\n"))
        }
    }
}

struct FailureSheet: View {
    let report: FailureReport
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        VStack(alignment: .leading, spacing: 16) {
            Label("Dust couldn’t finish", systemImage: "exclamationmark.triangle")
                .font(.title3.bold())
            ScrollView {
                VStack(alignment: .leading, spacing: 14) {
                    ForEach(report.details.indices, id: \.self) { index in
                        Text(verbatim: report.details[index])
                            .fixedSize(horizontal: false, vertical: true)
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                }
                .textSelection(.enabled)
                .padding(.trailing, 12)
            }
            .frame(height: report.details.count == 1 ? 80 : 260)
            Divider()
            HStack {
                Button("Copy Details") {
                    let pasteboard = NSPasteboard.general
                    pasteboard.clearContents()
                    pasteboard.setString(report.details.joined(separator: "\n\n"), forType: .string)
                }
                Spacer()
                Button("Done") { dismiss() }
                    .keyboardShortcut(.defaultAction)
            }
        }
        .padding(22)
        .frame(width: 500)
        .background(surface)
    }
}
