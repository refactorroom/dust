import SwiftUI

/// Precision-drawn geometric Rust cogwheel shape (12 trapezoidal teeth with inner hub cutout).
private struct RustGearShape: Shape {
    func path(in rect: CGRect) -> Path {
        let center = CGPoint(x: rect.midX, y: rect.midY)
        let r = min(rect.width, rect.height) / 2
        let outerR = r
        let rootR = r * 0.80
        let holeR = r * 0.56
        let teeth = 12
        let step = (2 * Double.pi) / Double(teeth)

        var path = Path()
        for i in 0..<teeth {
            let base = Double(i) * step
            let a0 = base - step * 0.24
            let a1 = base - step * 0.14
            let a2 = base + step * 0.14
            let a3 = base + step * 0.24

            let p0 = CGPoint(x: center.x + rootR * cos(a0), y: center.y + rootR * sin(a0))
            let p1 = CGPoint(x: center.x + outerR * cos(a1), y: center.y + outerR * sin(a1))
            let p2 = CGPoint(x: center.x + outerR * cos(a2), y: center.y + outerR * sin(a2))
            let p3 = CGPoint(x: center.x + rootR * cos(a3), y: center.y + rootR * sin(a3))

            if i == 0 {
                path.move(to: p0)
            } else {
                path.addLine(to: p0)
            }
            path.addLine(to: p1)
            path.addLine(to: p2)
            path.addLine(to: p3)
        }
        path.closeSubpath()

        // Inner circular cutout (even-odd fill creates a crisp ring)
        path.addEllipse(in: CGRect(
            x: center.x - holeR,
            y: center.y - holeR,
            width: holeR * 2,
            height: holeR * 2
        ))
        return path
    }
}

/// Authentic pnpm 4-block geometric mark (top 3 + bottom-right 2 arrangement).
private struct PnpmMark: View {
    let color: Color
    var body: some View {
        let cell: CGFloat = 5.2
        let gap: CGFloat = 1.6
        VStack(spacing: gap) {
            HStack(spacing: gap) {
                RoundedRectangle(cornerRadius: 1).fill(color).frame(width: cell, height: cell)
                RoundedRectangle(cornerRadius: 1).fill(color).frame(width: cell, height: cell)
                RoundedRectangle(cornerRadius: 1).fill(color).frame(width: cell, height: cell)
            }
            HStack(spacing: gap) {
                Color.clear.frame(width: cell, height: cell)
                RoundedRectangle(cornerRadius: 1).fill(color.opacity(0.65)).frame(width: cell, height: cell)
                RoundedRectangle(cornerRadius: 1).fill(color).frame(width: cell, height: cell)
            }
            HStack(spacing: gap) {
                RoundedRectangle(cornerRadius: 1).fill(color.opacity(0.65)).frame(width: cell, height: cell)
                RoundedRectangle(cornerRadius: 1).fill(color.opacity(0.65)).frame(width: cell, height: cell)
                RoundedRectangle(cornerRadius: 1).fill(color.opacity(0.65)).frame(width: cell, height: cell)
            }
        }
    }
}

/// Clean geometric mug silhouette for Homebrew.
private struct BrewMark: View {
    let color: Color
    var body: some View {
        ZStack {
            // Mug body + handle
            HStack(alignment: .center, spacing: 0) {
                VStack(spacing: 1.5) {
                    // Foam cap
                    Capsule()
                        .fill(color.opacity(0.45))
                        .frame(width: 13, height: 3.5)
                    // Glass vessel with vertical flutes
                    RoundedRectangle(cornerRadius: 2.5, style: .continuous)
                        .fill(color)
                        .frame(width: 12, height: 13)
                        .overlay {
                            HStack(spacing: 2.5) {
                                Capsule().fill(.white.opacity(0.45)).frame(width: 1.4, height: 7.5)
                                Capsule().fill(.white.opacity(0.45)).frame(width: 1.4, height: 7.5)
                            }
                        }
                }
                // Handle
                RoundedRectangle(cornerRadius: 2.5, style: .continuous)
                    .strokeBorder(color, lineWidth: 2)
                    .frame(width: 5.5, height: 8.5)
                    .offset(x: -1.5, y: 2)
            }
        }
    }
}

/// Crisp, restrained macOS tool tile for each developer cache.
struct CacheIcon: View {
    let cache: Cache
    var size: CGFloat = 38

    private var group: String { cache.groupName }
    private var accent: Color { cache.style.color }
    private var radius: CGFloat { size >= 38 ? 10 : 8.5 }

    var body: some View {
        ZStack {
            RoundedRectangle(cornerRadius: radius, style: .continuous)
                .fill(.white)
                .overlay(
                    RoundedRectangle(cornerRadius: radius, style: .continuous)
                        .strokeBorder(ink.opacity(0.10), lineWidth: 1)
                )

            glyph
                .scaleEffect(size / 38.0)
        }
        .frame(width: size, height: size)
        .accessibilityHidden(true)
    }

    @ViewBuilder
    private var glyph: some View {
        switch group {
        case "Rust Cargo Cache":
            ZStack {
                RustGearShape()
                    .fill(accent, style: FillStyle(eoFill: true))
                    .frame(width: 22, height: 22)
                Text("R")
                    .font(.system(size: 10.5, weight: .black, design: .serif))
                    .foregroundStyle(accent)
            }

        case "Go Cache":
            HStack(spacing: 1.5) {
                VStack(alignment: .trailing, spacing: 2) {
                    Capsule().fill(accent.opacity(0.55)).frame(width: 5, height: 1.5)
                    Capsule().fill(accent.opacity(0.8)).frame(width: 6.5, height: 1.5)
                    Capsule().fill(accent.opacity(0.55)).frame(width: 4, height: 1.5)
                }
                Text("go")
                    .font(.system(size: 14.5, weight: .heavy, design: .rounded))
                    .italic()
                    .tracking(-0.8)
                    .foregroundStyle(accent)
            }
            .offset(x: -0.5)

        case "gopls":
            VStack(spacing: 0) {
                Text("go")
                    .font(.system(size: 9.5, weight: .bold, design: .monospaced))
                    .foregroundStyle(accent.opacity(0.75))
                Text("pls")
                    .font(.system(size: 10, weight: .heavy, design: .monospaced))
                    .foregroundStyle(accent)
                    .offset(y: -2)
            }

        case "golangci-lint":
            ZStack(alignment: .bottomTrailing) {
                Text("gl")
                    .font(.system(size: 13.5, weight: .bold, design: .monospaced))
                    .tracking(-0.6)
                    .foregroundStyle(accent)
                Circle()
                    .fill(accent)
                    .frame(width: 4.5, height: 4.5)
                    .offset(x: 3, y: -1)
            }
            .offset(x: -1)

        case "Homebrew Cache":
            BrewMark(color: accent)

        case "npm Cache":
            Text("npm")
                .font(.system(size: 11, weight: .black, design: .monospaced))
                .tracking(-0.5)
                .foregroundStyle(accent)

        case "pnpm Store":
            PnpmMark(color: accent)

        case "Yarn Cache":
            Text("yarn")
                .font(.system(size: 10, weight: .heavy, design: .rounded))
                .tracking(-0.3)
                .foregroundStyle(accent)

        case "Xcode DerivedData":
            Image(systemName: "hammer.fill")
                .font(.system(size: 15, weight: .semibold))
                .foregroundStyle(accent)

        case "pip Cache":
            Text("pip")
                .font(.system(size: 11.5, weight: .heavy, design: .monospaced))
                .tracking(-0.4)
                .foregroundStyle(accent)

        case "uv Cache":
            Text("uv")
                .font(.system(size: 13.5, weight: .black, design: .monospaced))
                .tracking(-0.5)
                .foregroundStyle(accent)

        case "Docker Build Cache", "Docker Dangling Images":
            VStack(spacing: 2) {
                HStack(spacing: 2) {
                    RoundedRectangle(cornerRadius: 1).fill(accent).frame(width: 4.5, height: 4)
                    RoundedRectangle(cornerRadius: 1).fill(accent).frame(width: 4.5, height: 4)
                }
                HStack(spacing: 2) {
                    RoundedRectangle(cornerRadius: 1).fill(accent).frame(width: 4.5, height: 4)
                    RoundedRectangle(cornerRadius: 1).fill(accent).frame(width: 4.5, height: 4)
                    RoundedRectangle(cornerRadius: 1).fill(accent).frame(width: 4.5, height: 4)
                }
                Capsule().fill(accent.opacity(0.85)).frame(width: 19, height: 3.5)
            }

        case "Gradle Cache":
            Text("gr")
                .font(.system(size: 13, weight: .heavy, design: .monospaced))
                .foregroundStyle(accent)

        case "Maven Cache":
            Text("mv")
                .font(.system(size: 12.5, weight: .heavy, design: .monospaced))
                .foregroundStyle(accent)

        default:
            Text(monogram(for: group))
                .font(.system(size: 12.5, weight: .bold, design: .monospaced))
                .tracking(-0.4)
                .foregroundStyle(accent)
        }
    }

    private func monogram(for name: String) -> String {
        let cleaned = name.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleaned.isEmpty else { return "··" }
        let words = cleaned.split { !$0.isLetter && !$0.isNumber }
        if words.count >= 2, let a = words[0].first, let b = words[1].first {
            return String([a, b]).lowercased()
        }
        return String(cleaned.prefix(2)).lowercased()
    }
}
