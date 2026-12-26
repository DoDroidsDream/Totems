import SwiftUI

/// The waveform strip: the whole file, purple turning grey as it plays, a
/// white playhead with an orange play mark for a crown. A touch seeks, and a
/// drag scrubs. [Liam, 2026-12-26] From border to border: no margin at the
/// sides.
///
/// [Liam, 2026-12-26] A loud file was "a block of bright blue": every peak
/// is near the top. He chose two drawings from mock-ups ("I like your G and
/// E", in the mock-ups' purples) and, with both on his phone, kept both:
/// Waveform Bars in the menu changes between them:
/// - the peaks in a dark tone with the loudness (RMS) in a light tone inside
///   them, a column a pixel;
/// - bars as tall as the loudness, 2 points wide and 3 apart.
/// The numbers of the mock-ups he chose from.
enum WaveLook {
    /// The loudness is drawn this much taller than it measures: at its true
    /// height it sits low in the strip even in a loud file.
    static let loudGain: CGFloat = 1.4
    static let barGain: CGFloat = 1.9
    static let (barWidth, barPitch): (CGFloat, CGFloat) = (2, 3)
}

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
            .onAppear { engine.waveColumns = Int((width * scale).rounded()) }
            .onChange(of: geo.size.width) { engine.waveColumns = Int((width * scale).rounded()) }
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
        // A column a pixel; the loudness of each beside its peaks.
        let filled = min(engine.waveFilled, engine.wave.count / 2, engine.loud.count)
        /// From `lo` to `hi` (1 is the strip's full height), on whole pixels.
        func column(_ x: CGFloat, _ w: CGFloat, _ lo: CGFloat, _ hi: CGFloat) -> CGRect {
            let y0 = ((mid - hi * half) * scale).rounded() / scale
            let y1 = max(((mid - lo * half) * scale).rounded() / scale, y0 + px)
            return CGRect(x: x, y: y0, width: w, height: y1 - y0)
        }
        if engine.waveBars {
            var (played, ahead) = (Path(), Path())
            let per = Int((WaveLook.barPitch * scale).rounded())
            var x = 0
            while x < filled {
                let part = engine.loud[x..<min(x + per, filled)]
                let level = min(CGFloat(part.reduce(0, +)) / CGFloat(part.count) * WaveLook.barGain, 1)
                let bar = column(CGFloat(x) * px, WaveLook.barWidth, -level, level)
                if let playX, bar.midX <= playX {
                    played.addRect(bar)
                } else {
                    ahead.addRect(bar)
                }
                x += per
            }
            context.fill(ahead, with: .color(Pal.waveBar))
            context.fill(played, with: .color(Pal.wavePlayed))
        } else {
            var (played, playedLoud, ahead, aheadLoud) = (Path(), Path(), Path(), Path())
            for x in 0..<filled {
                let (lo, hi) = (CGFloat(engine.wave[x * 2]), CGFloat(engine.wave[x * 2 + 1]))
                // The loudness never stands out of the peaks.
                let level = min(CGFloat(engine.loud[x]) * WaveLook.loudGain, hi, -lo)
                let peaks = column(CGFloat(x) * px, px, lo, hi)
                let before = playX.map { peaks.midX <= $0 } ?? false
                before ? played.addRect(peaks) : ahead.addRect(peaks)
                if level > 0 {
                    let inner = column(CGFloat(x) * px, px, -level, level)
                    before ? playedLoud.addRect(inner) : aheadLoud.addRect(inner)
                }
            }
            context.fill(ahead, with: .color(Pal.wavePeak))
            context.fill(aheadLoud, with: .color(Pal.waveLoud))
            context.fill(played, with: .color(Pal.wavePlayedPeak))
            context.fill(playedLoud, with: .color(Pal.wavePlayedLoud))
        }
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
