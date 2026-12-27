import SwiftUI

/// Totems' dark theme: the tokens of docs/STYLE_GUIDE.md §4.
enum Pal {
    static let bgHex: UInt32 = 0x1F1F1F
    static let bg = Color(hex: bgHex)             // content: the waveform
    static let listBg = Color(hex: 0x2B2B2B)      // the list and the search box
    static let frame = Color(hex: 0x1B1B1B)       // everything round the content
    static let text = Color(hex: 0xE6E6E6)
    static let dim = Color(hex: 0x9A9A9A)
    static let prompt = Color(hex: 0x4CA6F2)      // header_text
    static let sel = Color(hex: 0x1F4E79)
    static let line = Color.black                 // header_border: every line
    static let accent = Color(hex: 0x3A9BEF)      // waveform not yet played, the ▶ marker
    static let wavePlayed = Color(hex: 0x55606C)
    // [Liam, 2026-12-26] The phone's waveform in purple, from the mock-ups.
    // (Numbers: the strip is a picture, WaveStrip.swift.)
    static let wavePeakHex: UInt32 = 0x5A3FB0         // the peaks, not yet played
    static let waveLoudHex: UInt32 = 0xB497FF         // the loudness inside them
    static let wavePlayedPeakHex: UInt32 = 0x3F4750
    static let wavePlayedLoudHex: UInt32 = 0x7A8795
    static let waveOut = Color(hex: 0x3A3E43)     // under the analyser's curve
    static let playhead = Color.white             // and its crown
    static let crown = Color(hex: 0xFF8C1A)       // the desktop crown's orange: here a sync's warnings
    static let error = Color(hex: 0xC42B1C)
    static let hover = Color(hex: 0x2A333D)       // the pop-out row under the finger
    static let selBorder = Color(hex: 0x2F6EA8)   // an entry box with the caret
    static let entry = Color(hex: 0x2B2B2B)       // status_bg: an entry box's fill
}

extension Color {
    init(hex: UInt32) {
        self.init(.sRGB, red: Double(hex >> 16 & 0xFF) / 255, green: Double(hex >> 8 & 0xFF) / 255, blue: Double(hex & 0xFF) / 255)
    }
}

/// The waveform's pads, and the left edge everything lines up on.
let wavePad: CGFloat = 12

/// A row's place in its playlist: 1 to 9, A to F, 10. [Liam, 2026-12-27: "I
/// want hexadecimal"; the PC's gutter too. How many there are of anything
/// stays decimal.]
func hex(_ place: Int) -> String {
    String(place, radix: 16, uppercase: true)
}

/// "0:12", "1:02:05".
func clock(_ seconds: Double) -> String {
    let s = Int(max(seconds, 0))
    return s >= 3600 ? String(format: "%d:%02d:%02d", s / 3600, s / 60 % 60, s % 60) : String(format: "%d:%02d", s / 60, s % 60)
}

/// The transport's icons, drawn as shapes so that they match (a font's ‖ is
/// thin and short beside its ▶).
struct TransportIcon: Shape {
    enum Kind {
        case play, pause, stop, previous, next, loopPlaylist, add, menu

        /// What VoiceOver calls the key.
        var spoken: String {
            switch self {
            case .play: "Play"
            case .pause: "Pause"
            case .stop: "Stop"
            case .previous: "Previous"
            case .next: "Next"
            // (Not the menu's own words: the UI tests find that row by them.)
            case .loopPlaylist: "Loop this playlist"
            case .add: "Add to playlist"
            case .menu: "Playback options"
            }
        }
    }
    let kind: Kind

    func path(in r: CGRect) -> Path {
        let (h, cx, cy) = (CGFloat(14), r.midX, r.midY)
        let (top, bottom) = (cy - h / 2, cy + h / 2)
        var p = Path()
        func triangle(from x: CGFloat, to tip: CGFloat) {
            p.move(to: CGPoint(x: x, y: top))
            p.addLine(to: CGPoint(x: tip, y: cy))
            p.addLine(to: CGPoint(x: x, y: bottom))
            p.closeSubpath()
        }
        switch kind {
        case .play:
            triangle(from: cx - 5, to: cx + 7)
        case .pause:
            p.addRect(CGRect(x: cx - 6, y: top, width: 4, height: h))
            p.addRect(CGRect(x: cx + 2, y: top, width: 4, height: h))
        case .stop:
            p.addRect(CGRect(x: cx - 6, y: cy - 6, width: 12, height: 12))
        case .previous:
            p.addRect(CGRect(x: cx - 8, y: top, width: 3, height: h))
            triangle(from: cx + 7, to: cx - 4)
        case .next:
            triangle(from: cx - 7, to: cx + 4)
            p.addRect(CGRect(x: cx + 5, y: top, width: 3, height: h))
        case .loopPlaylist:
            // Round and round: a square-cornered ring, an arrowhead going
            // right on its top side and one going left on its bottom side.
            let ring = CGRect(x: cx - 9, y: top, width: 18, height: h)
            p.addRect(CGRect(x: ring.minX, y: ring.minY, width: ring.width, height: 2))
            p.addRect(CGRect(x: ring.minX, y: ring.maxY - 2, width: ring.width, height: 2))
            p.addRect(CGRect(x: ring.minX, y: ring.minY, width: 2, height: ring.height))
            p.addRect(CGRect(x: ring.maxX - 2, y: ring.minY, width: 2, height: ring.height))
            for (side, way) in [(ring.minY + 1, CGFloat(1)), (ring.maxY - 1, CGFloat(-1))] {
                // Both drawn the same way round as the ring's sides: the other
                // way round, the fill leaves a hole where the two overlap.
                // [Liam] One over the other: both centred on the ring's middle.
                p.move(to: CGPoint(x: cx - 3 * way, y: side - 3 * way))
                p.addLine(to: CGPoint(x: cx + 3 * way, y: side))
                p.addLine(to: CGPoint(x: cx - 3 * way, y: side + 3 * way))
                p.closeSubpath()
            }
        case .add:
            p.addRect(CGRect(x: cx - 7, y: cy - 1, width: 14, height: 2))
            p.addRect(CGRect(x: cx - 1, y: cy - 7, width: 2, height: 14))
        case .menu:
            for y in [cy - 6, cy - 1, cy + 4] {
                p.addRect(CGRect(x: cx - 7, y: y, width: 14, height: 2))
            }
        }
        return p
    }
}

/// A tick box, as the desktop's menus and Folders window have: a pencil-thin
/// square, ticked or empty.
struct TickSquare: View {
    let on: Bool

    var body: some View {
        ZStack {
            Rectangle().stroke(Pal.dim.opacity(0.6), lineWidth: 1)
            if on {
                Path { p in
                    p.move(to: CGPoint(x: 3, y: 7.5))
                    p.addLine(to: CGPoint(x: 6, y: 10.5))
                    p.addLine(to: CGPoint(x: 11, y: 4))
                }
                .stroke(Pal.text, lineWidth: 1.5)
            }
        }
        .frame(width: 14, height: 14)
    }
}

/// A pop-out, as the desktop's menus: a snug dark box with a black line
/// round it, as wide as its longest row.
struct PopOut<Content: View>: View {
    @Environment(\.displayScale) private var scale
    @ViewBuilder let content: Content

    private var rows: some View {
        VStack(alignment: .leading, spacing: 0) { content }
            .padding(.vertical, 2)
    }

    var body: some View {
        // As wide as its longest row. A row wider than the screen ("Remove
        // from" and every playlist's name, one very long name) had the box
        // run off both sides, and every row lost its beginning: then the
        // box is as wide as there is room, and that row is cut short.
        ViewThatFits(in: .horizontal) {
            rows.fixedSize(horizontal: true, vertical: false)
            rows
        }
            .background(Pal.bg)
            .border(Pal.line, width: 1 / scale)
            .shadow(color: .black.opacity(0.5), radius: 6, y: 2)
    }
}

/// One of a pop-out's rows: light text that fills the row's width, high
/// enough for a finger. `ticked`: a tick box in front. `faint`: it can't be
/// used now.
struct PopRow: View {
    let title: String
    var detail = ""
    var ticked: Bool?
    var faint = false
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 8) {
                if let ticked {
                    TickSquare(on: ticked)
                }
                Text(title).foregroundColor(faint ? Pal.dim : Pal.text)
                if !detail.isEmpty {
                    Spacer(minLength: 16)
                    Text(detail).foregroundColor(Pal.dim).monospacedDigit()
                }
            }
            .font(.system(size: 15, weight: .light))
            .lineLimit(1)
            .padding(.horizontal, 10)
            .frame(maxWidth: .infinity, minHeight: 34, alignment: .leading)
            .contentShape(Rectangle())
        }
        .buttonStyle(PopRowStyle())
        .disabled(faint)
    }
}

private struct PopRowStyle: ButtonStyle {
    func makeBody(configuration: Configuration) -> some View {
        configuration.label.background(configuration.isPressed ? Pal.hover : .clear)
    }
}

/// A pop-out's `dim` heading line.
struct PopLabel: View {
    let text: String

    var body: some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundColor(Pal.dim)
            .lineLimit(1)
            .padding(.horizontal, 10)
            .padding(.top, 6)
            .padding(.bottom, 2)
    }
}
