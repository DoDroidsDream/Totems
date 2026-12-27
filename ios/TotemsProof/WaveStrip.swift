import CoreGraphics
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
            let high = Int((geo.size.height * scale).rounded())
            let (columns, s) = (feed.columns, engine.status)
            ZStack(alignment: .topLeading) {
                // What is still to come, whole; over it what has played, as
                // far as the playhead. Neither is drawn again as it moves.
                WaveColumns(columns: columns, high: high, tones: .toCome, scale: scale)
                    .equatable()
                // Not stopped; the mark not while loading, nor once the sound has ended.
                Played(playhead: engine.playhead, columns: columns, live: engine.current != nil && s.state != 0,
                       marked: s.state != 3 && s.loading == 0, length: engine.length, finger: finger, width: width, high: high, scale: scale)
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
    let high: Int
    let scale: CGFloat

    var body: some View {
        let x = place
        ZStack(alignment: .topLeading) {
            if let x {
                WaveColumns(columns: columns, high: high, tones: .played, scale: scale)
                    .equatable()
                    .frame(width: x, alignment: .leading)
                    .clipped()
            }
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
        ZStack(alignment: .topLeading) {
            Pal.playhead
                .frame(width: 1 / scale)
                .offset(x: Self.lead)
            if let crown = Self.crown(scale) {
                Image(decorative: crown, scale: scale)
            }
        }
        .frame(maxHeight: .infinity, alignment: .topLeading)
    }

    /// The crown, flush under the strip's top line. [Liam, 2026-12-26]
    /// White like the line, "with a very thin black outline like it has
    /// now" (it was the desktop's orange). A small play mark, a tenth
    /// smaller than the square it was (6 points), with its back on the
    /// playhead: it never leaves the line. The square was kept whole inside
    /// the strip, so at the file's start and end it stood beside the line
    /// ("gets pushed"); the mark runs out over the strip's right edge
    /// instead, in the last 5 points.
    private static func crown(_ scale: CGFloat) -> CGImage? {
        let (side, px, x): (CGFloat, CGFloat, CGFloat) = (5.4, 1 / scale, lead)
        let (wide, high) = (Int((width * scale).rounded(.up)), Int(((side + 1) * scale).rounded(.up)))
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let c = CGContext(data: nil, width: wide, height: high, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                                bitmapInfo: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue) else { return nil }
        // From the top down, in points.
        c.translateBy(x: 0, y: CGFloat(high))
        c.scaleBy(x: scale, y: -scale)
        let shape = CGMutablePath()
        shape.addLines(between: [CGPoint(x: x, y: 0), CGPoint(x: x + side, y: side / 2), CGPoint(x: x, y: side)])
        shape.closeSubpath()
        c.addPath(shape)
        c.setStrokeColor(gray: 0, alpha: 1)
        c.setLineWidth(2 * px)
        c.setLineJoin(.miter)
        c.strokePath()
        c.addPath(shape)
        c.setFillColor(gray: 1, alpha: 1)
        c.fillPath()
        return c.makeImage()
    }
}

/// The file's columns in one pair of tones: the peaks, and inside them the
/// loudness. A view of its own that is equal to itself until the columns
/// change, so that the 2,340 bars of a phone's strip are drawn when the
/// file is read and not as it plays: the playhead's move only uncovers more
/// of the played tones.
///
/// [Liam, 2026-12-27: "There is still an awkward lag when entering or
/// exiting the app ... I feel like it hasn't improved at all", and "no
/// progress on the waveform drawing speed as well"] A picture, worked out
/// by the processor. It was a `Canvas`, and a trace of his phone showed
/// what that did: a Canvas is drawn again whenever anything in its
/// environment changes, and the app's coming to the front, being active
/// and being left are such changes; and the paths of 2,340 bars took the
/// phone's graphics chip 70 ms, twice (what is to come and what has
/// played). The whole screen, iOS's own animation with it, waited for
/// that: 0.1 s at each of the three. A picture is made once and shown.
struct WaveColumns: View, Equatable {
    let columns: WaveFeed.Columns
    /// The strip's height in pixels.
    let high: Int
    let tones: WavePicture.Tones
    let scale: CGFloat

    var body: some View {
        if let picture = WavePicture.make(columns, high: high, tones: tones, scale: scale) {
            Image(decorative: picture, scale: scale)
        }
    }
}

/// The strip's pixels.
enum WavePicture {
    /// 0xRRGGBB each: the strip's ground, the peaks, the loudness in them.
    struct Tones: Equatable {
        let ground: UInt32
        let peak: UInt32
        let loud: UInt32

        static let toCome = Tones(ground: Pal.bgHex, peak: Pal.wavePeakHex, loud: Pal.waveLoudHex)
        static let played = Tones(ground: Pal.bgHex, peak: Pal.wavePlayedPeakHex, loud: Pal.wavePlayedLoudHex)
    }

    /// The columns read so far, a pixel wide each, as high as the strip;
    /// nil with none. Row by row, each pixel one of the three tones.
    static func make(_ columns: WaveFeed.Columns, high: Int, tones: Tones, scale: CGFloat) -> CGImage? {
        let wide = min(columns.wave.count / 2, columns.loud.count)
        let filled = min(columns.filled, wide)
        guard filled > 0, high > 0, high < 8192 else { return nil }
        let mid = Float(high) / 2
        let half = mid - Float(4 * scale)
        // Each column's peaks and loudness: the first row, and how many. The
        // ones not read yet have none.
        var (peakFrom, peakRows) = ([Int32](repeating: 0, count: wide), [UInt32](repeating: 0, count: wide))
        var (loudFrom, loudRows) = (peakFrom, peakRows)
        for x in 0..<filled {
            // (Within the strip whatever a file holds: a float file can go
            // past full level, and a number too big for a row stops the app.)
            func within(_ v: Float) -> Float { v > -1 ? (v < 1 ? v : 1) : -1 }
            let (lo, hi) = (within(columns.wave[x * 2]), within(columns.wave[x * 2 + 1]))
            // (Never thinner than a pixel: silence is a line.)
            func rows(_ lo: Float, _ hi: Float) -> (Int32, UInt32) {
                let from = Int32((mid - hi * half).rounded())
                return (from, UInt32(max(Int32((mid - lo * half).rounded()) - from, 1)))
            }
            (peakFrom[x], peakRows[x]) = rows(lo, hi)
            // The loudness never stands out of the peaks.
            let level = min(columns.loud[x] * Float(WaveLook.loudGain), hi, -lo)
            if level > 0 {
                (loudFrom[x], loudRows[x]) = rows(-level, level)
            }
        }
        // (Rows of a multiple of 64 bytes: Core Animation shows those as they
        // are, and makes a copy of any other. The rest of a row isn't shown.)
        let across = (wide + 15) & ~15
        let bytes = across * high * 4
        guard let memory = malloc(bytes) else { return nil }
        let pixels = memory.assumingMemoryBound(to: UInt32.self)
        let (ground, peak, loud) = (tones.ground | 0xFF00_0000, tones.peak | 0xFF00_0000, tones.loud | 0xFF00_0000)
        peakFrom.withUnsafeBufferPointer { pf in peakRows.withUnsafeBufferPointer { pn in
            loudFrom.withUnsafeBufferPointer { lf in loudRows.withUnsafeBufferPointer { ln in
                for y in 0..<Int32(high) {
                    let row = pixels + Int(y) * across
                    for x in 0..<wide {
                        // (One comparison for "from ... and within": below it, the difference is a huge number.)
                        let inPeak = UInt32(bitPattern: y &- pf[x]) < pn[x]
                        let inLoud = UInt32(bitPattern: y &- lf[x]) < ln[x]
                        let under = inPeak ? peak : ground
                        row[x] = inLoud ? loud : under
                    }
                }
            } }
        } }
        guard let space = CGColorSpace(name: CGColorSpace.sRGB),
              let provider = CGDataProvider(dataInfo: nil, data: memory, size: bytes, releaseData: { _, data, _ in free(UnsafeMutableRawPointer(mutating: data)) }) else {
            free(memory)
            return nil
        }
        return CGImage(width: wide, height: high, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: across * 4, space: space,
                       bitmapInfo: CGBitmapInfo(rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue),
                       provider: provider, decode: nil, shouldInterpolate: true, intent: .defaultIntent)
    }
}
