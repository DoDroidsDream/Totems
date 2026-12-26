import SwiftUI

/// The waveform strip: the whole file, purple turning grey as it plays, a
/// white playhead with a white play mark for a crown. A touch seeks, and a
/// drag scrubs. [Liam, 2026-12-26] From border to border: no margin at the
/// sides.
///
/// [Liam, 2026-12-26] A loud file was "a block of bright blue": every peak
/// is near the top. From mock-ups, in their purples: the peaks in a dark
/// tone with the loudness (RMS) in a light tone inside them, a column a
/// pixel. (A second drawing, bars as tall as the loudness, was on his phone
/// beside it for a day and taken out: "I like the other version more". It
/// is kept in docs/ARCHITECTURE.md, "The bars, put by".)
/// The number of the mock-up he chose.
enum WaveLook {
    /// The loudness is drawn this much taller than it measures: at its true
    /// height it sits low in the strip even in a loud file.
    static let loudGain: CGFloat = 1.4
}

struct WaveStrip: View {
    @ObservedObject var engine: Engine
    @ObservedObject private var feed: WaveFeed
    @Environment(\.displayScale) private var scale
    @State private var touched = -1
    /// Where the finger is, while it is down: the playhead stands there,
    /// since a drag's seeks come one in a while (Engine.scrub).
    @State private var finger: CGFloat?
    /// A finger is on the strip (false again also when the touch is called off).
    @GestureState private var pressed = false

    init(engine: Engine) {
        self.engine = engine
        feed = engine.strip
    }

    var body: some View {
        GeometryReader { geo in
            let width = max(geo.size.width, 1)
            let (columns, s) = (feed.columns, engine.status)
            ZStack(alignment: .topLeading) {
                // What is still to come, whole; over it what has played, as
                // far as the playhead. Neither is drawn again as it moves.
                WaveColumns(wave: columns.wave, loud: columns.loud, filled: columns.filled, peak: Pal.wavePeak, inner: Pal.waveLoud, scale: scale)
                    .equatable()
                // Not stopped; the mark not while loading, nor once the sound has ended.
                Played(playhead: engine.playhead, columns: columns, live: engine.current != nil && s.state != 0,
                       marked: s.state != 3 && s.loading == 0, length: engine.length, finger: finger, width: width, scale: scale)
                if columns.failed {
                    Text("No preview")
                        .font(.system(size: 12))
                        .foregroundColor(Pal.dim)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
            .clipped()
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 0)
                .onChanged { touch in
                    // A finger at rest sends nothing; the playhead goes with it.
                    let column = Int(touch.location.x)
                    if column != touched {
                        // (Not `touched < 0`: left of the strip every move was a first one.)
                        engine.scrub(fraction: Double(touch.location.x / width), first: finger == nil)
                        touched = column
                        finger = min(max(touch.location.x, 0), width)
                    }
                }
                .updating($pressed) { _, pressed, _ in pressed = true }
                // Also here, should a flick be over before `pressed` is seen to change.
                .onEnded { _ in
                    (touched, finger) = (-1, nil)
                    engine.hold(false)
                })
            // A file that ends under the finger waits there: the next one
            // plays once the finger is lifted.
            .onChange(of: pressed) {
                engine.hold(pressed)
                if !pressed {
                    (touched, finger) = (-1, nil)
                }
            }
            .onAppear { engine.waveColumns = Int((width * scale).rounded()) }
            .onChange(of: geo.size.width) { engine.waveColumns = Int((width * scale).rounded()) }
        }
        .background(Pal.bg)
        .accessibilityElement()
        .accessibilityIdentifier("waveform")
    }
}

/// What has played, uncovered as far as the playhead, and the playhead
/// over it. [Liam, 2026-12-26: the app "when entering and exiting, is also
/// pretty laggy"] The one part of the strip that is worked out again as
/// the file plays, and nothing in it is drawn again for that: the played
/// tones are cut off at the playhead (a frame; it was a mask) and the mark
/// is moved (it was drawn anew 30 times a second).
private struct Played: View {
    @ObservedObject var playhead: Playhead
    let columns: WaveFeed.Columns
    let live: Bool
    let marked: Bool
    let length: Double
    let finger: CGFloat?
    let width: CGFloat
    let scale: CGFloat

    var body: some View {
        let x = place
        ZStack(alignment: .topLeading) {
            WaveColumns(wave: columns.wave, loud: columns.loud, filled: columns.filled, peak: Pal.wavePlayedPeak, inner: Pal.wavePlayedLoud, scale: scale)
                .equatable()
                .frame(width: width)
                .frame(width: x ?? 0, alignment: .leading)
                .clipped()
            if let x, marked {
                PlayMark(scale: scale)
                    .equatable()
                    .frame(width: PlayMark.width)
                    .offset(x: x - PlayMark.lead)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topLeading)
        .allowsHitTesting(false)
    }

    /// Where the playhead stands, on a whole pixel; nil at rest.
    private var place: CGFloat? {
        let fraction = live && length > 0 ? min(max(playhead.position / length, 0), 1) : 0
        let x = live ? finger ?? (fraction > 0 ? CGFloat(fraction) * width : nil) : nil
        return x.map { ($0 * scale).rounded() / scale }
    }
}

/// The playhead and its crown, drawn once and moved along the strip.
private struct PlayMark: View, Equatable {
    /// Left of the line, for the crown's outline; and the whole of it.
    static let lead: CGFloat = 1
    static let width: CGFloat = 8
    let scale: CGFloat

    var body: some View {
        Canvas { context, size in
            let (px, x) = (1 / scale, Self.lead)
            context.fill(Path(CGRect(x: x, y: 0, width: px, height: size.height)), with: .color(Pal.playhead))
            // The crown, flush under the strip's top line. [Liam, 2026-12-26]
            // White like the line, "with a very thin black outline like it
            // has now" (it was the desktop's orange). A small play mark, a tenth smaller than the square it was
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
            context.fill(crown, with: .color(Pal.playhead))
        }
    }
}

/// The file's columns in one pair of tones: the peaks, and inside them the
/// loudness. [Liam, 2026-12-26: "sluggish"] A view of its own that is
/// equal to itself until the columns change, so that the 2,340 bars of a
/// phone's strip are drawn when the file is read and not 30 times a second
/// as it plays: the playhead's move only uncovers more of the played tones.
struct WaveColumns: View, Equatable {
    let wave: [Float]
    let loud: [Float]
    let filled: Int
    let peak: Color
    let inner: Color
    let scale: CGFloat

    var body: some View {
        Canvas { context, size in
            let px = 1 / scale
            let (mid, half) = (size.height / 2, size.height / 2 - 4)
            /// From `lo` to `hi` (1 is the strip's full height), on whole pixels.
            func column(_ x: CGFloat, _ lo: CGFloat, _ hi: CGFloat) -> CGRect {
                let y0 = ((mid - hi * half) * scale).rounded() / scale
                let y1 = max(((mid - lo * half) * scale).rounded() / scale, y0 + px)
                return CGRect(x: x, y: y0, width: px, height: y1 - y0)
            }
            var (peaks, inners) = (Path(), Path())
            // A column a pixel; the loudness of each beside its peaks.
            for x in 0..<min(filled, wave.count / 2, loud.count) {
                let (lo, hi) = (CGFloat(wave[x * 2]), CGFloat(wave[x * 2 + 1]))
                peaks.addRect(column(CGFloat(x) * px, lo, hi))
                // The loudness never stands out of the peaks.
                let level = min(CGFloat(loud[x]) * WaveLook.loudGain, hi, -lo)
                if level > 0 {
                    inners.addRect(column(CGFloat(x) * px, -level, level))
                }
            }
            context.fill(peaks, with: .color(peak))
            context.fill(inners, with: .color(inner))
        }
    }
}
