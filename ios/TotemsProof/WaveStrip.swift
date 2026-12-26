import SwiftUI

/// The waveform strip, as on the desktop: the whole file, blue turning grey
/// as it plays, a white playhead with an orange play mark for a crown. A touch seeks, and a
/// drag scrubs. [Liam, 2026-12-26] From border to border: no margin at the
/// sides.
struct WaveStrip: View {
    @ObservedObject var engine: Engine
    @Environment(\.displayScale) private var scale
    @State private var touched = -1
    /// A finger is on the strip (false again also when the touch is called off).
    @GestureState private var pressed = false

    var body: some View {
        GeometryReader { geo in
            let width = max(geo.size.width, 1)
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
                        engine.seek(fraction: Double(touch.location.x / width))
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
        let s = engine.status
        let live = engine.current != nil && s.state != 0
        let fraction = live && engine.length > 0 ? min(max(s.position / engine.length, 0), 1) : 0
        let playX = fraction > 0 ? CGFloat(fraction) * width : nil
        let (mid, half) = (size.height / 2, size.height / 2 - 4)
        var (played, ahead) = (Path(), Path())
        for x in 0..<min(engine.waveFilled, engine.wave.count / 2, Int(width)) {
            let (lo, hi) = (CGFloat(engine.wave[x * 2]), CGFloat(engine.wave[x * 2 + 1]))
            let y0 = ((mid - hi * half) * scale).rounded() / scale
            let y1 = max(((mid - lo * half) * scale).rounded() / scale, y0 + px)
            let column = CGRect(x: CGFloat(x), y: y0, width: 1, height: y1 - y0)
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
            // The crown, flush under the strip's top line. [Liam, 2026-12-26]
            // A small play mark, a tenth smaller than the square it was
            // (6 points), with its back on the playhead: it never leaves
            // the line. The square was kept whole inside the strip, so at
            // the file's start and end it stood beside the line ("gets
            // pushed"); the mark runs out over the strip's right edge
            // instead, in the last 5 points.
            let side: CGFloat = 5.4
            var crown = Path()
            crown.move(to: CGPoint(x: x, y: 0))
            crown.addLine(to: CGPoint(x: x + side, y: side / 2))
            crown.addLine(to: CGPoint(x: x, y: side))
            crown.closeSubpath()
            context.stroke(crown, with: .color(Pal.line), style: StrokeStyle(lineWidth: 2 * px, lineJoin: .miter))
            context.fill(crown, with: .color(Pal.crown))
        }
    }
}
