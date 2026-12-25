import SwiftUI
import ImageIO

/// What stands over the bottom of the list, above the waveform: the
/// desktop's View › Spectrum, or the selected file's picture. [Liam,
/// 2026-12-26] One or the other, never both; each a tick in the menu.
enum PanelKind: String, CaseIterable {
    case spectrum, artwork

    var title: String {
        self == .spectrum ? "Spectrum" : "Album Artwork"
    }
}

/// The selected file's picture: whole, centred, as high as its section,
/// never cropped and never stretched. No picture: nothing, on the list's
/// background ([Liam] a section of its own, like the file list's).
struct ArtworkView: View {
    let picture: CGImage?

    var body: some View {
        ZStack {
            Pal.listBg
            if let picture {
                Image(decorative: picture, scale: 1)
                    .resizable()
                    .interpolation(.high)
                    .aspectRatio(contentMode: .fit)
                    // For the UI test: the picture's own size in pixels and
                    // the size it is drawn at in points.
                    .overlay(GeometryReader { geo in
                        Color.clear
                            .accessibilityElement()
                            .accessibilityIdentifier("picture")
                            .accessibilityValue("\(picture.width) x \(picture.height) drawn \(Int(geo.size.width.rounded())) x \(Int(geo.size.height.rounded()))")
                    })
            }
        }
    }

    /// The widest iPhone screen in pixels: no picture is kept bigger.
    static let side: CGFloat = 1320

    /// The picture in `data` no bigger than `side` pixels, decoded at that
    /// size: a 3,500 pixel cover never becomes 49 MB of bitmap.
    static func decode(_ data: Data, side: CGFloat) -> CGImage? {
        guard let source = CGImageSourceCreateWithData(data as CFData, [kCGImageSourceShouldCache: false] as CFDictionary) else { return nil }
        return CGImageSourceCreateThumbnailAtIndex(source, 0, [
            kCGImageSourceCreateThumbnailFromImageAlways: true,
            kCGImageSourceCreateThumbnailWithTransform: true,
            kCGImageSourceShouldCacheImmediately: true,
            kCGImageSourceThumbnailMaxPixelSize: max(Int(side), 1),
        ] as CFDictionary)
    }
}

/// The screen's refresh, for as long as something moves.
final class FrameLink: NSObject {
    var each: (() -> Void)?
    private var link: CADisplayLink?

    func run(_ on: Bool) {
        if on, link == nil {
            let link = CADisplayLink(target: self, selector: #selector(tick))
            link.add(to: .main, forMode: .common)
            self.link = link
        } else if !on {
            link?.invalidate()
            link = nil
        }
    }

    @objc private func tick() {
        each?()
    }
}

/// The analyser's latest frame, and the size it is drawn at.
final class SpectrumFeed: ObservableObject {
    /// Nil while there is nothing to show.
    @Published var frame: SpectrumFrame?
    var size = CGSize(width: 390, height: 200)
}

/// One frame of the analyser, as totems-core works it out: heights 0 to 1
/// of the plot for each of its bands, evenly spaced in pitch from 30 Hz to
/// 16 kHz.
struct SpectrumFrame {
    static let bands = 150

    struct Callout {
        /// The band its peak is in, how far across the plot the box is (0
        /// to 1), and how many steps lower than the first it hangs.
        let band: Int
        let x: CGFloat
        let row: CGFloat
        let hz: String
        let note: String
    }

    var live: [CGFloat] = []
    var held: [CGFloat] = []
    /// Where the curve was up to 70 and 140 ms ago.
    var traces: [[CGFloat]] = []
    var callouts: [Callout] = []
}

/// The desktop's spectrum analyser (src/spectrum.rs, docs/STYLE_GUIDE.md §7),
/// drawn from the same numbers: every length is in pixels of Liam's
/// reference still, times 0.8 to 1.25 by the section's height.
struct SpectrumView: View {
    @ObservedObject var feed: SpectrumFeed
    /// Nil while there is nothing to show: the line along the foot.
    private var frame: SpectrumFrame? { feed.frame }

    private static let stillHeight: CGFloat = 285
    private static let (above, below, axisFoot): (CGFloat, CGFloat, CGFloat) = (18, 34, 21)
    private static let (liveLine, peakLine, traceLine, idleLine): (CGFloat, CGFloat, CGFloat, CGFloat) = (3.6, 2.6, 1.6, 2)
    private static let box = CGSize(width: 88.8, height: 43.8)
    private static let (boxLine, boxGap, boxRise, stagger): (CGFloat, CGFloat, CGFloat, CGFloat) = (2.6, 6, 9, 4.25)
    private static let (noteFoot, hzFoot): (CGFloat, CGFloat) = (25.3, 37.2)
    private static let (leader, leaderInset, marker): (CGFloat, CGFloat, CGFloat) = (2, 7.65, 7.5)
    private static let (noteFont, hzFont, axisFont, quietMost): (CGFloat, CGFloat, CGFloat, CGFloat) = (18.3, 8.8, 14.4, 14)
    private static let (lowHz, highHz) = (30.0, 16_000.0)
    private static let axis: [(Double, String)] = [(50, "50"), (100, "100"), (200, "200"), (500, "500"), (1e3, "1.0k"), (2e3, "2.0k"), (5e3, "5.0k"), (1e4, "10k")]

    /// Points to a pixel of the still, by the section's height, in steps.
    static func scale(_ height: CGFloat) -> CGFloat {
        (min(max(height / stillHeight, 0.8), 1.25) * 20).rounded() / 20
    }

    /// How many bands apart two callouts must be for their boxes not to
    /// touch, in a section this wide and high: the core picks by it.
    static func apart(width: CGFloat, height: CGFloat, bands: Int = 150) -> Int {
        let s = scale(height)
        return Int(((box.width + boxGap) * s / max(width, 1) * CGFloat(bands)).rounded(.up))
    }

    private static func across(_ hz: Double) -> CGFloat {
        CGFloat(log(hz / lowHz) / log(highHz / lowHz))
    }

    var body: some View {
        GeometryReader { geo in
            Canvas { context, size in
                draw(&context, size)
            }
            .onAppear { feed.size = geo.size }
            .onChange(of: geo.size) { feed.size = geo.size }
        }
        .background(Pal.bg)
        .accessibilityElement()
        .accessibilityIdentifier("spectrum-curve")
        // For the UI test: what is drawn.
        .accessibilityValue(frame.map { "live " + $0.callouts.map(\.note).joined(separator: " ") } ?? "idle")
    }

    private func draw(_ context: inout GraphicsContext, _ size: CGSize) {
        let s = Self.scale(size.height)
        let plot = CGRect(x: 0, y: Self.above * s, width: size.width, height: max(size.height - (Self.above + Self.below) * s, 1))
        let quiet = min((Self.axisFont * s).rounded(), Self.quietMost)
        for (hz, label) in Self.axis {
            let text = Text(label).font(.system(size: quiet, design: .monospaced)).foregroundColor(Pal.dim)
            context.draw(text, at: CGPoint(x: plot.minX + Self.across(hz) * plot.width, y: plot.maxY + Self.axisFoot * s), anchor: .init(x: 0.5, y: 0.8))
        }
        guard let frame, frame.live.count > 1 else {
            let width = Self.idleLine * s
            context.fill(Path(CGRect(x: plot.minX, y: plot.maxY - width, width: plot.width, height: width)), with: .color(Pal.dim.opacity(0.5)))
            return
        }
        let last = CGFloat(frame.live.count - 1)
        func point(_ band: Int, _ height: CGFloat) -> CGPoint {
            CGPoint(x: plot.minX + CGFloat(band) / last * plot.width, y: plot.maxY - height * plot.height)
        }
        func line(_ heights: [CGFloat]) -> Path {
            var p = Path()
            p.addLines(heights.indices.map { point($0, heights[$0]) })
            return p
        }
        var fill = line(frame.live)
        fill.addLine(to: CGPoint(x: plot.maxX, y: plot.maxY))
        fill.addLine(to: CGPoint(x: plot.minX, y: plot.maxY))
        fill.closeSubpath()
        context.fill(fill, with: .color(Pal.waveOut))
        let round = StrokeStyle(lineWidth: Self.traceLine * s, lineJoin: .round)
        for (trace, opacity) in zip(frame.traces.reversed(), [0.15, 0.26]) where trace.count == frame.live.count {
            context.stroke(line(trace), with: .color(Pal.playhead.opacity(opacity)), style: round)
        }
        if frame.held.count == frame.live.count {
            context.stroke(line(frame.held), with: .color(Pal.accent), style: StrokeStyle(lineWidth: Self.peakLine * s, lineJoin: .round))
        }
        context.stroke(line(frame.live), with: .color(Pal.playhead), style: StrokeStyle(lineWidth: Self.liveLine * s, lineJoin: .round))

        // Each box is over its peak, unless that's too near an edge or the
        // next box. None in a very low section: they'd hide their peaks.
        let (box, gap, inset) = (CGSize(width: Self.box.width * s, height: Self.box.height * s), Self.boxGap * s, Self.leaderInset * s)
        guard plot.height >= 2 * box.height else { return }
        var left = gap
        for (i, c) in frame.callouts.enumerated() where frame.live.indices.contains(c.band) {
            let peak = point(c.band, frame.live[c.band])
            let after = CGFloat(frame.callouts.count - i) * (box.width + gap)
            let x = max(min(plot.minX + c.x * plot.width - box.width / 2, size.width - after), left)
            left = x + box.width + gap
            let r = CGRect(x: x, y: plot.minY + (Self.stagger * c.row - Self.boxRise) * s, width: box.width, height: box.height)
            var lead = Path()
            lead.move(to: CGPoint(x: min(max(peak.x, r.minX + inset), r.maxX - inset), y: r.maxY))
            lead.addLine(to: peak)
            context.stroke(lead, with: .color(Pal.accent), lineWidth: Self.leader * s)
            let m = Self.marker * s
            context.fill(Path(CGRect(x: peak.x - m / 2, y: peak.y - m / 2, width: m, height: m)), with: .color(Pal.accent))
            context.fill(Path(r), with: .color(Pal.bg))
            context.stroke(Path(r.insetBy(dx: Self.boxLine * s / 2, dy: Self.boxLine * s / 2)), with: .color(Pal.accent), lineWidth: Self.boxLine * s)
            let note = Text(c.note).font(.system(size: (Self.noteFont * s).rounded(), weight: .semibold)).foregroundColor(Pal.playhead)
            context.draw(note, at: CGPoint(x: r.midX, y: r.minY + Self.noteFoot * s), anchor: .init(x: 0.5, y: 0.8))
            let hz = Text(c.hz).font(.system(size: max((Self.hzFont * s).rounded(), 8.5), design: .monospaced)).foregroundColor(Pal.text.opacity(0.8))
            context.draw(hz, at: CGPoint(x: r.midX, y: r.minY + Self.hzFoot * s), anchor: .init(x: 0.5, y: 0.8))
        }
    }
}
