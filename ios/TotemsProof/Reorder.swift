import SwiftUI
import UIKit

/// A long press on the list's rows, and where the finger goes while it
/// stays down. UIKit's own recogniser: a SwiftUI drag on the rows, even one
/// beside the other gestures, took the list's scrolling (iOS 26.5: a swipe
/// over the rows did nothing).
struct RowsPress: UIGestureRecognizerRepresentable {
    /// Heights are the window's, which are SwiftUI's `.global` on a phone.
    var began: (CGFloat) -> Void
    var moved: (CGFloat) -> Void
    /// The finger is up (true), or the system took the touch away.
    var ended: (Bool) -> Void

    func makeUIGestureRecognizer(context: Context) -> UILongPressGestureRecognizer {
        let press = UILongPressGestureRecognizer()
        press.minimumPressDuration = 0.25
        return press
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

/// A row pressed and held in a playlist view, to be dragged to another
/// place in its playlist ([Liam, 2026-12-26] "pressing a file and then
/// dragging it up or down"). All heights are on the screen (global), so
/// that the row stays under the finger while the list scrolls beneath it.
final class Reorder: ObservableObject {
    /// A row's height: the list's, which is lower while File Path is unticked.
    var rowHeight: CGFloat = 44
    /// Less than this far, a press is a press: it ticks the row, as before.
    static let slack: CGFloat = 8

    struct Lift: Equatable {
        let row: Int
        /// Where the finger is, and how far below the row's top edge it
        /// took hold.
        var finger: CGFloat
        let grab: CGFloat
        let start: CGFloat
        var moved = false
    }

    @Published private(set) var lift: Lift?
    /// The rows' top, kept up to date only while a row is lifted.
    @Published private(set) var top: CGFloat = 0
    private var topNow: CGFloat = 0
    private var rows = 0
    private var timer: Timer?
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
        }
    }

    /// The row at height `y`, of `count`.
    func row(at y: CGFloat, of count: Int) -> Int? {
        let row = Int(((y - topNow) / rowHeight).rounded(.down))
        return row >= 0 && row < count ? row : nil
    }

    /// A long press has begun; `end` when the finger is up.
    func press() {
        pressed = true
    }

    /// Lift `row` of `count`, the finger at `y`.
    func lift(row: Int, at y: CGFloat, of count: Int) {
        guard lift == nil else { return }
        (top, rows) = (topNow, count)
        lift = Lift(row: row, finger: y, grab: y - (topNow + CGFloat(row) * rowHeight), start: y)
        let timer = Timer(timeInterval: 0.12, repeats: true) { [weak self] _ in self?.creep() }
        RunLoop.main.add(timer, forMode: .common)
        self.timer = timer
    }

    func drag(to y: CGFloat) {
        guard var l = lift else { return }
        l.finger = y
        if abs(y - l.start) > Self.slack {
            l.moved = true
        }
        lift = l
    }

    /// The row the lifted one would go to: the one under the finger.
    var target: Int? {
        guard let l = lift, l.moved, rows > 0 else { return nil }
        return min(max(Int(((l.finger - top) / rowHeight).rounded(.down)), 0), rows - 1)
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

    /// The lifted row's top edge on the screen.
    var floating: CGFloat? {
        lift.map { $0.finger - $0.grab }
    }

    /// The press is over. The lifted row, if one was, and the row to move
    /// it to (nil if it never moved).
    func end() -> (row: Int, to: Int?)? {
        let was = lift.map { (row: $0.row, to: target) }
        timer?.invalidate()
        (timer, lift) = (nil, nil)
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in
            if self?.lift == nil {
                self?.pressed = false
            }
        }
        return was
    }

    /// With the finger near the top or the bottom of the list, the next row
    /// beyond comes in: a long playlist is crossed in one drag.
    private func creep() {
        guard let l = lift, l.moved else { return }
        let edge = rowHeight
        if l.finger < span.lowerBound + edge {
            let first = Int(((span.lowerBound - topNow) / rowHeight).rounded(.down))
            if first > 0 {
                scroll?(first - 1, .top)
            }
        } else if l.finger > span.upperBound - edge {
            let last = Int(((span.upperBound - topNow) / rowHeight).rounded(.down))
            if last < rows - 1 {
                scroll?(last + 1, .bottom)
            }
        }
    }
}
