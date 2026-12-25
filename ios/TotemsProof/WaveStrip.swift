import SwiftUI

/// The waveform strip, as on the desktop: the whole file, blue turning grey
/// as it plays, a white playhead with an orange crown. A touch seeks, and a
/// drag scrubs; in a pad it goes to the start or the end.
struct WaveStrip: View {
    @ObservedObject var engine: Engine
    @Environment(\.displayScale) private var scale
    @State private var touched = -1
    /// A finger is on the strip (false again also when the touch is called off).
    @GestureState private var pressed = false

    var body: some View {
        GeometryReader { geo in
            let width = max(geo.size.width - wavePad * 2, 1)
            Canvas { context, size in
                draw(&context, size, width)
            }
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { touch in
                    // One seek a column: a finger at rest sends none.
                    let column = Int(touch.location.x)
                    if column != touched {
                        touched = column
                        engine.seek(fraction: Double((touch.location.x - wavePad) / width))
                    }
                }
                .updating($pressed) { _, pressed, _ in pressed = true }
                .onEnded { _ in touched = -1 })
            // A file that ends under the finger waits there: the next one
            // plays once the finger is lifted.
            .onChange(of: pressed) { engine.hold(pressed) }
            .onAppear { engine.waveColumns = Int(width) }
            .onChange(of: geo.size.width) { engine.waveColumns = Int(width) }
        }
        .background(Pal.bg)
        .accessibilityElement()
        .accessibilityIdentifier("waveform")
    }

    private func draw(_ context: inout GraphicsContext, _ size: CGSize, _ width: CGFloat) {
        let px = 1 / scale
        for x in [0, size.width - wavePad] {
            context.fill(Path(CGRect(x: x, y: 0, width: wavePad, height: size.height)), with: .color(Pal.frame))
        }
        let s = engine.status
        let live = engine.current != nil && s.state != 0
        let fraction = live && engine.length > 0 ? min(max(s.position / engine.length, 0), 1) : 0
        let playX = fraction > 0 ? wavePad + CGFloat(fraction) * width : nil
        let (mid, half) = (size.height / 2, size.height / 2 - 4)
        var (played, ahead) = (Path(), Path())
        for x in 0..<min(engine.waveFilled, engine.wave.count / 2, Int(width)) {
            let (lo, hi) = (CGFloat(engine.wave[x * 2]), CGFloat(engine.wave[x * 2 + 1]))
            let y0 = ((mid - hi * half) * scale).rounded() / scale
            let y1 = max(((mid - lo * half) * scale).rounded() / scale, y0 + px)
            let column = CGRect(x: wavePad + CGFloat(x), y: y0, width: 1, height: y1 - y0)
            if let playX, column.midX <= playX {
                played.addRect(column)
            } else {
                ahead.addRect(column)
            }
        }
        context.fill(ahead, with: .color(Pal.accent))
        context.fill(played, with: .color(Pal.wavePlayed))
        if engine.waveFailed {
            context.draw(Text("No preview").font(.system(size: 12)).foregroundColor(Pal.dim), at: CGPoint(x: size.width / 2, y: mid))
        }
        // Not while loading, and not once the sound has ended.
        if let playX, s.state != 3, s.loading == 0 {
            let x = (playX * scale).rounded() / scale
            context.fill(Path(CGRect(x: x, y: 0, width: px, height: size.height)), with: .color(Pal.playhead))
            // The crown, flush under the strip's top line, whole inside the strip.
            let half: CGFloat = 3
            let cx = min(max(x, wavePad + half + px), size.width - wavePad - half - px)
            let crown = CGRect(x: cx - half, y: 0, width: half * 2, height: half * 2)
            context.fill(Path(crown.insetBy(dx: -px, dy: 0).union(CGRect(x: cx - half - px, y: 0, width: half * 2 + px * 2, height: half * 2 + px))), with: .color(Pal.line))
            context.fill(Path(crown), with: .color(Pal.crown))
        }
    }
}
