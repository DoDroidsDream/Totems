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

/// The analyser's latest frame, and the size it is drawn at. Whoever draws
/// it is told of each (`changed`), and nothing else: it goes past SwiftUI,
/// which would work something out again 60 times a second.
final class SpectrumFeed {
    /// Nil while there is nothing to show.
    var frame: SpectrumFrame? {
        didSet { changed?() }
    }
    var changed: (() -> Void)?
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

/// The desktop's spectrum analyser (src/spectrum.rs, docs/STYLE_GUIDE.md §7).
struct SpectrumView: UIViewRepresentable {
    let feed: SpectrumFeed

    func makeUIView(context: Context) -> SpectrumPlot {
        SpectrumPlot(feed)
    }

    func updateUIView(_ plot: SpectrumPlot, context: Context) {}
}

/// It is drawn from the desktop's numbers: every length is in pixels of
/// Liam's reference still, times 0.8 to 1.25 by the section's height.
///
/// By shape layers, not in a `Canvas`, which it was until a trace of his
/// phone (2026-12-27): the first `Canvas` of a run stopped the screen for
/// half a second, as iOS readied the graphics chip for it, and while the
/// analyser ran the main thread was busy for 35 % of its time, half of it
/// setting the same eight numbers along the foot in type for every frame.
/// Here a frame is five paths handed over, and the words stay as they are.
final class SpectrumPlot: UIView {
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
    private static func scale(_ height: CGFloat) -> CGFloat {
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

    private let feed: SpectrumFeed
    private let axis: [UILabel]
    /// The line along the foot while there is nothing to show.
    private let idle = CAShapeLayer()
    private let under = CAShapeLayer()
    /// The older one first, as they are drawn.
    private let traces = [CAShapeLayer(), CAShapeLayer()]
    private let held = CAShapeLayer()
    private let live = CAShapeLayer()
    private let callouts = [CalloutBox(), CalloutBox(), CalloutBox()]
    private var s: CGFloat = 1
    private var plot = CGRect.zero

    init(_ feed: SpectrumFeed) {
        self.feed = feed
        axis = Self.axis.map { _, words in
            let label = UILabel()
            label.text = words
            label.textColor = UIColor(Pal.dim)
            return label
        }
        super.init(frame: .zero)
        backgroundColor = UIColor(Pal.bg)
        clipsToBounds = true
        // A touch is the section's own business (ContentView).
        isUserInteractionEnabled = false
        axis.forEach(addSubview)
        idle.fillColor = UIColor(Pal.dim.opacity(0.5)).cgColor
        under.fillColor = UIColor(Pal.waveOut).cgColor
        for (line, colour) in zip(traces + [held, live], [Pal.playhead.opacity(0.15), Pal.playhead.opacity(0.26), Pal.accent, Pal.playhead]) {
            line.fillColor = nil
            line.strokeColor = UIColor(colour).cgColor
            line.lineJoin = .round
        }
        ([idle, under] + traces + [held, live]).forEach(layer.addSublayer)
        callouts.forEach(addSubview)
        isAccessibilityElement = true
        accessibilityIdentifier = "spectrum-curve"
        feed.changed = { [weak self] in self?.draw() }
    }

    required init?(coder: NSCoder) {
        nil
    }

    /// For the UI test: what is drawn. (Put together when it is asked for.)
    override var accessibilityValue: String? {
        get { feed.frame.map { "live " + $0.callouts.map(\.note).joined(separator: " ") } ?? "idle" }
        set {}
    }

    /// The nearest pixel: a word or a box between two is blurred.
    private func pixel(_ x: CGFloat, _ rule: FloatingPointRoundingRule = .toNearestOrAwayFromZero) -> CGFloat {
        let scale = max(traitCollection.displayScale, 1)
        return (x * scale).rounded(rule) / scale
    }

    override func layoutSubviews() {
        super.layoutSubviews()
        feed.size = bounds.size
        s = Self.scale(bounds.height)
        plot = CGRect(x: 0, y: Self.above * s, width: bounds.width, height: max(bounds.height - (Self.above + Self.below) * s, 1))
        let font = UIFont.monospacedSystemFont(ofSize: min((Self.axisFont * s).rounded(), Self.quietMost), weight: .regular)
        for (label, (hz, _)) in zip(axis, Self.axis) {
            label.font = font
            let size = label.intrinsicContentSize
            label.frame = CGRect(x: pixel(plot.minX + Self.across(hz) * plot.width - size.width / 2), y: pixel(plot.maxY + Self.axisFoot * s - 0.8 * size.height, .up), width: size.width, height: size.height)
        }
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        for shape in [idle, under] + traces + [held, live] {
            shape.contentsScale = max(traitCollection.displayScale, 1)
            shape.frame = bounds
        }
        traces.forEach { $0.lineWidth = Self.traceLine * s }
        held.lineWidth = Self.peakLine * s
        live.lineWidth = Self.liveLine * s
        idle.path = CGPath(rect: CGRect(x: plot.minX, y: plot.maxY - Self.idleLine * s, width: plot.width, height: Self.idleLine * s), transform: nil)
        for c in callouts {
            c.frame = bounds
            c.size(box: CGSize(width: Self.box.width * s, height: Self.box.height * s), border: Self.boxLine * s, leader: Self.leader * s,
                   note: .systemFont(ofSize: (Self.noteFont * s).rounded(), weight: .semibold), noteFoot: Self.noteFoot * s,
                   hz: .monospacedSystemFont(ofSize: max((Self.hzFont * s).rounded(), 8.5), weight: .regular), hzFoot: Self.hzFoot * s)
        }
        CATransaction.commit()
        draw()
    }

    private func draw() {
        // (Nothing glides on its own: every frame is where it is.)
        CATransaction.begin()
        CATransaction.setDisableActions(true)
        defer { CATransaction.commit() }
        guard let frame = feed.frame, frame.live.count > 1, !bounds.isEmpty else {
            idle.isHidden = false
            ([under] + traces + [held, live]).forEach { $0.path = nil }
            callouts.forEach { $0.isHidden = true }
            return
        }
        idle.isHidden = true
        let last = CGFloat(frame.live.count - 1)
        func point(_ band: Int, _ height: CGFloat) -> CGPoint {
            CGPoint(x: plot.minX + CGFloat(band) / last * plot.width, y: plot.maxY - height * plot.height)
        }
        func line(_ heights: [CGFloat]) -> CGMutablePath? {
            guard heights.count == frame.live.count else { return nil }
            let p = CGMutablePath()
            p.addLines(between: heights.indices.map { point($0, heights[$0]) })
            return p
        }
        let curve = line(frame.live)
        live.path = curve
        held.path = line(frame.held)
        for (trace, heights) in zip(traces, frame.traces.reversed()) {
            trace.path = line(heights)
        }
        let fill = curve?.mutableCopy()
        fill?.addLine(to: CGPoint(x: plot.maxX, y: plot.maxY))
        fill?.addLine(to: CGPoint(x: plot.minX, y: plot.maxY))
        fill?.closeSubpath()
        under.path = fill

        // Each box is over its peak, unless that's too near an edge or the
        // next box. None in a very low section: they'd hide their peaks.
        let (box, gap, inset, m) = (CGSize(width: Self.box.width * s, height: Self.box.height * s), Self.boxGap * s, Self.leaderInset * s, Self.marker * s)
        let shown = plot.height >= 2 * box.height ? frame.callouts.filter { frame.live.indices.contains($0.band) } : []
        var left = gap
        for (i, view) in callouts.enumerated() {
            view.isHidden = i >= shown.count
            guard i < shown.count else { continue }
            let c = shown[i]
            let peak = point(c.band, frame.live[c.band])
            let after = CGFloat(shown.count - i) * (box.width + gap)
            let x = max(min(plot.minX + c.x * plot.width - box.width / 2, bounds.width - after), left)
            left = x + box.width + gap
            let r = CGRect(origin: CGPoint(x: pixel(x), y: pixel(plot.minY + (Self.stagger * c.row - Self.boxRise) * s)), size: box)
            view.show(c, box: r, from: CGPoint(x: min(max(peak.x, r.minX + inset), r.maxX - inset), y: r.maxY), to: peak, marker: m)
        }
    }
}

/// A box over one of the curve's peaks: its note and pitch, a line down to
/// the peak and a square on it. The box covers what is behind it.
private final class CalloutBox: UIView {
    private let leader = CAShapeLayer()
    private let marker = CALayer()
    private let box = UIView()
    private let (note, hz) = (UILabel(), UILabel())
    private var feet: (note: CGFloat, hz: CGFloat) = (0, 0)

    init() {
        super.init(frame: .zero)
        isHidden = true
        leader.fillColor = nil
        leader.strokeColor = UIColor(Pal.accent).cgColor
        marker.backgroundColor = UIColor(Pal.accent).cgColor
        box.backgroundColor = UIColor(Pal.bg)
        box.layer.borderColor = UIColor(Pal.accent).cgColor
        note.textColor = UIColor(Pal.playhead)
        hz.textColor = UIColor(Pal.text.opacity(0.8))
        layer.addSublayer(leader)
        layer.addSublayer(marker)
        addSubview(box)
        box.addSubview(note)
        box.addSubview(hz)
    }

    required init?(coder: NSCoder) {
        nil
    }

    func size(box size: CGSize, border: CGFloat, leader width: CGFloat, note noteFont: UIFont, noteFoot: CGFloat, hz hzFont: UIFont, hzFoot: CGFloat) {
        leader.contentsScale = max(traitCollection.displayScale, 1)
        leader.frame = bounds
        leader.lineWidth = width
        box.bounds.size = size
        box.layer.borderWidth = border
        (note.font, hz.font) = (noteFont, hzFont)
        feet = (noteFoot, hzFoot)
        place()
    }

    func show(_ c: SpectrumFrame.Callout, box r: CGRect, from: CGPoint, to peak: CGPoint, marker m: CGFloat) {
        box.frame = r
        let p = CGMutablePath()
        p.move(to: from)
        p.addLine(to: peak)
        leader.path = p
        marker.frame = CGRect(x: peak.x - m / 2, y: peak.y - m / 2, width: m, height: m)
        // (Its words are set again only when they change.)
        if note.text != c.note || hz.text != c.hz {
            (note.text, hz.text) = (c.note, c.hz)
            place()
        }
    }

    private func place() {
        let scale = max(traitCollection.displayScale, 1)
        for (label, foot) in [(note, feet.note), (hz, feet.hz)] {
            let size = label.intrinsicContentSize
            label.frame = CGRect(x: ((box.bounds.width - size.width) / 2 * scale).rounded() / scale, y: ((foot - 0.8 * size.height) * scale).rounded(.up) / scale, width: size.width, height: size.height)
        }
    }
}
