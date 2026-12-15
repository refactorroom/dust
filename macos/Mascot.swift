import SwiftUI

/// A short hop and trail of dust when a scan finishes or the pointer arrives.
struct Mascot: View {
    let image: NSImage
    let trigger: Int
    @Environment(\.accessibilityReduceMotion) private var reduceMotion

    var body: some View {
        Image(nsImage: image).resizable().scaledToFit()
            .frame(width: 96, height: 96)
            .keyframeAnimator(initialValue: 0.0, trigger: reduceMotion ? 0 : trigger) { view, t in
                let hop = max(0, sin(min(1, t * 1.9) * .pi))
                view.rotationEffect(.degrees(-7 * hop), anchor: .bottom)
                    .offset(y: -9 * hop)
                    .overlay {
                        ForEach(0..<7, id: \.self) { index in
                            let phase = min(1, max(0, t * 1.7 - Double(index) * 0.1))
                            let side: Double = index.isMultiple(of: 2) ? -1 : 1
                            Image(systemName: index.isMultiple(of: 3) ? "sparkle" : "circle.fill")
                                .font(.system(size: index.isMultiple(of: 3) ? 14 : 5))
                                .foregroundStyle(index.isMultiple(of: 2) ? Color.cyan : Color.blue)
                                .opacity(sin(phase * .pi))
                                .offset(x: side * (28 + phase * 27),
                                        y: 39 - phase * Double(40 + index * 7))
                        }
                    }
            } keyframes: { _ in
                MoveKeyframe(0.0)
                LinearKeyframe(1.0, duration: 1.35)
            }
            .accessibilityHidden(true)
    }
}
