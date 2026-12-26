import SwiftUI
import UIKit

/// A long press on the list's rows, and where the finger goes while it
/// stays down. UIKit's own recogniser: a SwiftUI drag on the rows, even one
/// beside the other gestures, took the list's scrolling (iOS 26.5: a swipe
/// over the rows did nothing).
struct RowsPress: UIGestureRecognizerRepresentable {
    /// How long a finger rests before it is a long press.
    var hold: Double
    /// Heights are the window's, which are SwiftUI's `.global` on a phone.
    var began: (CGFloat) -> Void
    var moved: (CGFloat) -> Void
    /// The finger is up (true), or the system took the touch away.
    var ended: (Bool) -> Void

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let press = UILongPressGestureRecognizer()
        press.minimumPressDuration = hold
        return press
    }

    func updateUIGestureRecognizer(_ press: UILongPressGestureRecognizer, context: Context) {
        if press.minimumPressDuration != hold {
            press.minimumPressDuration = hold
        }
    }

    func handleUIGestureRecognizerAction(_ press: UILongPressGestureRecognizer, context: Context) {
        let y = press.location(in: nil).y
        switch press.state {
        case .began: began(y)
        case .changed: moved(y)
        case .ended: ended(true)
        case .cancelled, .failed: ended(false)
        default: break
        }
    }
}

/// The lifted row, under the finger: it alone follows the finger's moves.
struct Floating<Row: View>: View {
    @ObservedObject var finger: Reorder.Finger
    /// The finger's height less this is the row's top edge in its place.
    let up: CGFloat
    @ViewBuilder let row: Row

    var body: some View {
        row.offset(y: finger.y - up)
    }
}

/// A row pressed and held in a playlist view, to be dragged to another
/// place in its playlist ([Liam, 2026-12-26] "pressing a file and then
/// dragging it up or down"). All heights are on the screen (global), so
/// that the row stays under the finger while the list scrolls beneath it.
final class Reorder: ObservableObject {
    /// A row's height: the list's, which is lower while File Path is unticked.
    var rowHeight: CGFloat = 44
    /// Less than this far, a press is a press: it ticks the row, as before.
    static let slack: CGFloat = 8
    /// [Liam, 2026-12-26] A row is lifted once a finger has rested on it
    /// this long ("we should drop that to 0.15"). A row is ticked only
    /// after `tickHold`, as it was before rows could be lifted: at 0.15 s
    /// a slow touch ticked the row it meant to play, in every list. So a
    /// lifted row let go where it was before `tickHold` is a touch.
    static let liftHold = 0.15
    static let tickHold = 0.4

    struct Lift: Equatable {
        let row: Int
        /// How far below the row's top edge the finger took hold, and
        /// where it was then.
        let grab: CGFloat
        let start: CGFloat
        var moved = false
    }

    /// Where the finger is. [Liam, 2026-12-26: moving a row "feels too
    /// laggy and not responsive ... quite sluggish"] On its own, so that a
    /// finger's every move draws the lifted row again and nothing else:
    /// as a part of `lift` it had the whole screen worked out again, 60
    /// times a second.
    final class Finger: ObservableObject {
        @Published fileprivate(set) var y: CGFloat = 0
    }

    let finger = Finger()
    /// Told when a row is lifted, when it first moves and when it is let go.
    @Published private(set) var lift: Lift?
    /// The row the lifted one would go to, the one under the finger: told
    /// when the finger crosses into another row.
    @Published private(set) var target: Int?
    /// The rows' top, kept up to date only while a row is lifted.
    private var top: CGFloat = 0
    private var topNow: CGFloat = 0
    private var rows = 0
    private var timer: Timer?
    private var liftedAt = 0.0
    private var presses = 0
    /// A long press is on, or has just ended: the touch that ends it is not
    /// a touch on the row.
    private(set) var pressed = false
    /// The part of the screen the list's rows show in, and how to bring
    /// another row into it (while the finger is at its top or bottom).
    var span: ClosedRange<CGFloat> = 0...0
    var scroll: ((Int, UnitPoint) -> Void)?

    func rowsMoved(to y: CGFloat) {
        topNow = y
        if lift != nil, top != y {
            top = y
            retarget()
        }
    }

    /// The row at height `y`, of `count`.
    func row(at y: CGFloat, of count: Int) -> Int? {
        let row = Int(((y - topNow) / rowHeight).rounded(.down))
        return row >= 0 && row < count ? row : nil
    }

    /// A long press has begun; `end` when the finger is up.
    func press() {
        presses += 1
        pressed = true
    }

    /// The list has this many rows now (more were read while a row is lifted).
    func count(_ rows: Int) {
        if lift != nil {
            self.rows = rows
        }
    }

    /// Lift `row` of `count`, the finger at `y`.
    func lift(row: Int, at y: CGFloat, of count: Int) {
        guard lift == nil else { return }
        (top, rows, finger.y, target) = (topNow, count, y, nil)
        lift = Lift(row: row, grab: y - (topNow + CGFloat(row) * rowHeight), start: y)
        liftedAt = CACurrentMediaTime()
        let timer = Timer(timeInterval: 0.12, repeats: true) { [weak self] _ in self?.creep() }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    func drag(to y: CGFloat) {
        guard var l = lift else { return }
        finger.y = y
        if !l.moved, abs(y - l.start) > Self.slack {
            l.moved = true
            lift = l
        }
        retarget()
    }

    private func retarget() {
        var to: Int?
        if let l = lift, l.moved, rows > 0 {
            to = min(max(Int(((finger.y - top) / rowHeight).rounded(.down)), 0), rows - 1)
        }
        if to != target {
            target = to
        }
    }

    /// How far row `row` stands aside for the lifted one: the rows between
    /// its place and where it would go, by one row towards its place.
    func shift(of row: Int) -> CGFloat {
        guard let from = lift?.row, let to = target else { return 0 }
        if from < to, row > from, row <= to {
            return -rowHeight
        }
        return to < from && row >= to && row < from ? rowHeight : 0
    }

    /// The press is over. The lifted row, if one was, the row to move it
    /// to (nil if it never moved), and whether it was let go before a
    /// press ticks (`tickHold`).
    func end() -> (row: Int, to: Int?, soon: Bool)? {
        let soon = CACurrentMediaTime() - liftedAt < Self.tickHold - Self.liftHold
        let was = lift.map { (row: $0.row, to: target, soon: soon) }
        timer?.invalidate()
        (timer, lift, target) = (nil, nil, nil)
        // The touch that ends the press comes with it: no later one is
        // taken for it (0.3 s, and a quick touch after a press was lost),
        // and an older press's end doesn't end this one's.
        let mine = presses
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.1) { [weak self] in
            if let self, self.presses == mine {
                self.pressed = false
            }
        }
        return was
    }

    /// With the finger near the top or the bottom of the list, the next row
    /// beyond comes in: a long playlist is crossed in one drag.
    private func creep() {
        guard let l = lift, l.moved else { return }
        let edge = rowHeight
        if finger.y < span.lowerBound + edge {
            let first = Int(((span.lowerBound - topNow) / rowHeight).rounded(.down))
            if first > 0 {
                scroll?(first - 1, .top)
            }
        } else if finger.y > span.upperBound - edge {
            let last = Int(((span.upperBound - topNow) / rowHeight).rounded(.down))
            if last < rows - 1 {
                scroll?(last + 1, .bottom)
            }
        }
    }
}
