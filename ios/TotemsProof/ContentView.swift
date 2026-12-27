import SwiftUI

struct ContentView: View {
    @StateObject private var engine: Engine
    @StateObject private var sync: Sync
    /// A row pressed and held, to be dragged to another place in its playlist.
    @StateObject private var reorder = Reorder()
    /// When a row was last put somewhere else.
    @State private var moved = Date.distantPast
    /// The file that was lifted, and the selection the list last followed.
    @State private var held: Hit?
    @State private var followed: UInt32 = 0
    /// The row last put somewhere else, and which move that was: it shows
    /// where it went.
    @State private var landed: (row: Int, move: Int)?
    @State private var query = ""
    @FocusState private var focus: Field?
    /// The pop-out that is open.
    /// A touch on Stop counts from here on (see `said`).
    @State private var stopFrom = Date.distantPast
    @State private var popOut: PopOutKind?
    /// Add's "New…" row once it has become a name box: what is typed there.
    @State private var newName: String?
    /// The selected file (`status.shown`) that Add was opened for.
    @State private var addFor: UInt32 = 0
    @Environment(\.displayScale) private var scale

    private enum Field { case search, name }

    /// The desktop's Playback menu, File › Playlists, and Ctrl+P's menu.
    private enum PopOutKind: Equatable {
        case playback, playlists, sync
        case add(all: Bool)
    }

    /// The waveform's height: its top edge is dragged, as on the desktop
    /// (32 to 400 there; here also never more than leaves the list room).
    @State private var waveHeight: CGFloat
    /// A drag of an edge: where it began and the height then. (A drag the
    /// system takes away never ends: the next is known by where it begins.)
    @State private var waveHeightWas: (from: CGPoint, height: CGFloat)?
    /// The height of the whole screen below the status bar.
    @State private var room: CGFloat = 800
    private let settings: UserDefaults
    private static let waveHeights: ClosedRange<CGFloat> = 32...400
    /// The section over the bottom of the list, if one is ticked, and its
    /// height: its top edge is dragged too (90 at least, as the desktop's
    /// analyser; the list keeps three rows).
    @State private var panelHeight: CGFloat
    @State private var panelHeightWas: (from: CGPoint, height: CGFloat)?
    private static let panelLeast: CGFloat = 90

    /// [Liam, 2026-12-26, to try] The heading's line, over the search box.
    private static let headingHeight: CGFloat = 40
    /// The heading and the search box under it.
    private let searchHeight: CGFloat = 50 + headingHeight
    /// [Liam, 2026-12-26] The row of keys "slightly bigger vertically": it
    /// was 44. [Liam, 2026-12-27] The last row there is: the line of counts
    /// under it is gone, and the keys end where the keyboard begins.
    private let transportHeight: CGFloat = 52

    init(root: URL, settings: UserDefaults, suite: String?) {
        _engine = StateObject(wrappedValue: Engine(root: root, settings: settings))
        _sync = StateObject(wrappedValue: Sync(root: root, settings: settings, suite: suite))
        self.settings = settings
        let kept = settings.double(forKey: "waveHeight")
        _waveHeight = State(initialValue: kept > 0 ? min(max(kept, Self.waveHeights.lowerBound), Self.waveHeights.upperBound) : 72)
        let high = settings.double(forKey: "panelHeight")
        _panelHeight = State(initialValue: high > 0 ? max(high, Self.panelLeast) : 200)
    }

    /// As high as the section may be here: the list keeps three rows above it.
    private var panelHeightMost: CGFloat {
        max(Self.panelLeast, room - searchHeight - transportHeight - min(waveHeight, waveHeightMost) - 3 * 65)
    }

    /// The section itself (the line under the list is between it and the
    /// waveform); its top edge is dragged. Over the picture a black line
    /// along the top. [Liam, 2026-12-26] None over the analyser: nothing
    /// there that is "distinct from the rest of the analyzer", which
    /// begins where the list ends.
    private func section(_ kind: PanelKind) -> some View {
        VStack(spacing: 0) {
            if kind == .artwork {
                line
            }
            Group {
                switch kind {
                case .spectrum: SpectrumView(feed: engine.feed)
                case .artwork: ArtworkView(picture: engine.artwork)
                }
            }
            .frame(maxWidth: .infinity)
            .frame(height: min(panelHeight, panelHeightMost))
            .clipped()
            .contentShape(Rectangle())
            .accessibilityElement(children: .contain)
            .accessibilityIdentifier("panel-" + kind.rawValue)
        }
        .overlay(alignment: .top) {
            Color.clear
                .frame(height: 24)
                .contentShape(Rectangle())
                .gesture(DragGesture(minimumDistance: 2, coordinateSpace: .global)
                    .onChanged { drag in
                        let was = panelHeightWas.flatMap { $0.from == drag.startLocation ? $0.height : nil } ?? min(panelHeight, panelHeightMost)
                        panelHeightWas = (drag.startLocation, was)
                        panelHeight = min(max(was - drag.translation.height, Self.panelLeast), panelHeightMost)
                    }
                    .onEnded { _ in
                        panelHeightWas = nil
                        settings.set(Double(panelHeight), forKey: "panelHeight")
                    })
                .accessibilityElement()
                .accessibilityIdentifier("panel-edge")
                .offset(y: -14)
        }
    }

    /// As tall as the waveform may be here: the list keeps three rows.
    private var waveHeightMost: CGFloat {
        max(Self.waveHeights.lowerBound, min(Self.waveHeights.upperBound, room - searchHeight - transportHeight - 3 * 65))
    }

    /// The waveform's top edge, wider than its line so that a finger finds
    /// it: nothing is drawn and nothing lights up (docs/STYLE_GUIDE.md).
    private var waveEdge: some View {
        Color.clear
            .frame(height: 24)
            .contentShape(Rectangle())
            .gesture(DragGesture(minimumDistance: 2, coordinateSpace: .global)
                .onChanged { drag in
                    // (From the height it has: less than the one kept, with the keyboard up.)
                    let was = waveHeightWas.flatMap { $0.from == drag.startLocation ? $0.height : nil } ?? min(waveHeight, waveHeightMost)
                    waveHeightWas = (drag.startLocation, was)
                    waveHeight = min(max(was - drag.translation.height, Self.waveHeights.lowerBound), waveHeightMost)
                }
                .onEnded { _ in
                    waveHeightWas = nil
                    settings.set(Double(waveHeight), forKey: "waveHeight")
                })
            .accessibilityElement()
            .accessibilityIdentifier("wave-edge")
            .offset(y: -14)
    }

    var body: some View {
        VStack(spacing: 0) {
            heading
            searchBox
            // [Liam, 2026-12-26] As on the desktop, the names and folders
            // stay between the search box's left and right sides (its
            // columns L and A), "always": the list's own grey stands
            // between them and the frame's grey outside. The two black
            // lines that were drawn down them he had taken out again; no
            // line crosses the grey outside.
            line.padding(.horizontal, wavePad)
            if engine.inPlaylist {
                orderHeader
                line.padding(.horizontal, wavePad)
            }
            list
            line
            WaveStrip(engine: engine)
                .frame(height: min(waveHeight, waveHeightMost))
                .overlay(alignment: .top) { waveEdge }
            line
            transport
        }
        .background(GeometryReader { all in
            Color.clear
                .onAppear { room = all.size.height }
                .onChange(of: all.size.height) { room = all.size.height }
        })
        .overlay { popOuts }
        .background(Pal.frame.ignoresSafeArea())
        .preferredColorScheme(.dark)
        .onAppear {
            engine.run()
            engine.search("")
        }
        .modifier(Phases(changed: phase))
        .onChange(of: sync.progress == nil) { _, over in
            if over {
                engine.playlistsWritten()
            }
        }
    }

    /// Back in front: files and playlists may have been copied in meanwhile.
    private func phase(_ now: ScenePhase) {
        engine.front(now == .active, seen: now != .background)
        // A sync needs the app in front (docs: Phone Sync): the next one carries on.
        if now == .background {
            sync.stop()
        }
        // Behind, music that plays goes on to the next file though + is
        // open; back in front + is for a file that is no longer the
        // selected one, and goes. Not with a name half typed (a
        // dictation keyboard changes apps to listen), nor for a sound
        // that had ended: then the next one still waits.
        if popOut == .add(all: false), !engine.ticking {
            if now == .background {
                if engine.status.state != 3, newName == nil {
                    engine.waitForAdd(false)
                }
            } else if now == .active {
                if engine.status.shown == addFor {
                    engine.waitForAdd(true)
                } else {
                    close()
                }
            }
        }
    }

    /// One physical pixel, black: every line there is.
    private var line: some View {
        Pal.line.frame(height: 1 / scale)
    }

    /// [Liam, 2026-12-26, to try] The app's name in Jacquard 12, on the
    /// search box's left side; at the right side what there is to say.
    private var heading: some View {
        HStack(alignment: .lastTextBaseline, spacing: 10) {
            Text("Totems")
                .font(Face.heading(36))
                .foregroundColor(Pal.text)
                .fixedSize()
                .accessibilityIdentifier("heading")
                // The counts are heard and tested here: nothing shows them.
                .accessibilityValue(Text(verbatim: "\(engine.found) of \(engine.status.files) files"))
            Spacer(minLength: 0)
            said
        }
        .frame(height: Self.headingHeight, alignment: .bottom)
        .padding(.horizontal, wavePad)
    }

    /// [Liam, 2026-12-27: "I don't think we need the file count or the
    /// search time at the bottom ... we remove that completely"] What was
    /// said in that line and is no count still has to be said when it
    /// happens: why a file won't play, what the last command did (with its
    /// Undo), the files ticked, a sync that runs. It stands here, in the
    /// empty half of the name's line: seen with the keyboard up too, over
    /// nothing, and nothing moves as it comes and goes.
    @ViewBuilder
    private var said: some View {
        if let (text, isError) = saying {
            HStack(alignment: .lastTextBaseline, spacing: 10) {
                Text(text)
                    .foregroundColor(isError ? Pal.error : syncing ? Pal.text : Pal.dim)
                    .lineLimit(2)
                    .multilineTextAlignment(.trailing)
                    .truncationMode(.middle)
                    .minimumScaleFactor(0.8)
                    .accessibilityIdentifier("status")
                switch offered {
                case "Stop": word("Stop", Pal.prompt, id: "sync-stop") {
                    if Date() >= stopFrom { sync.stop() }
                }
                case "Undo": word("Undo", Pal.prompt, id: "undo") { engine.undoRemove() }
                case "Clear": word("Clear", Pal.prompt, id: "clear") { engine.clearTicks() }
                default: EmptyView()
                }
            }
            .font(.system(size: 12).monospacedDigit())
            // Stop takes the place of the other two while a sync runs: a
            // touch meant for them, a moment too late, stopped the sync.
            .onChange(of: offered) { was, now in
                if was != nil, now == "Stop" { stopFrom = Date().addingTimeInterval(1) }
            }
        }
    }

    /// The word beside what is said, if there is something to do about it.
    private var offered: String? {
        if syncing { return "Stop" }
        if engine.notice?.undoes == true, engine.status.undo != 0 { return "Undo" }
        if engine.ticking, engine.message.isEmpty, engine.notice == nil { return "Clear" }
        return nil
    }

    /// A word that is touched, with more room for the finger than it has itself.
    private func word(_ title: String, _ colour: Color, id: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .foregroundColor(colour)
                .fixedSize()
                .padding(12)
                .contentShape(Rectangle())
                .padding(-12)
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(id)
    }

    private var searchBox: some View {
        HStack(spacing: 8) {
            Text(">").foregroundColor(Pal.prompt)
            TextField("", text: $query)
                .focused($focus, equals: .search)
                .foregroundColor(Pal.text)
                .tint(Pal.text)
                .autocorrectionDisabled()
                #if os(iOS)
                .textInputAutocapitalization(.never)
                #endif
                .submitLabel(.done)
                .accessibilityIdentifier("Search")
                .onChange(of: query) { _, text in engine.search(text) }
            // File › Playlists: named as a search for one starts.
            Button {
                open(.playlists)
            } label: {
                Text("pl:")
                    .font(.system(size: 15, weight: .light))
                    .foregroundColor(Pal.prompt)
                    .frame(width: 36, height: 38)
                    .contentShape(Rectangle())
            }
            .buttonStyle(.plain)
            .accessibilityIdentifier("playlists")
        }
        .font(.system(size: 17))
        .padding(.leading, 8)
        .frame(height: 38)
        .background(Pal.listBg)
        .border(Pal.line, width: 1 / scale)
        .padding(.horizontal, wavePad)
        .padding(.vertical, 6)
    }

    /// A row's height. [Liam, 2026-12-26] With File Path unticked a row is
    /// its name alone and stands close round it.
    private var rowHeight: CGFloat {
        engine.showPath ? 44 : 36
    }

    /// From the list's side (the search box's) to the text beside it.
    private let namePad: CGFloat = 6

    /// [Liam, 2026-12-26] In a playlist view: what the list is in order of.
    /// "#" is the playlist's own order, the one the user gives it, over the
    /// numbers in the gutter; the lit one is Totems' blue. With room for
    /// only so small a "#", Name is touched again to go back to it.
    private var orderHeader: some View {
        HStack(spacing: 0) {
            orderKey("#", on: !engine.byName, id: "order-place", width: wavePad, before: 0) { engine.order(byName: false) }
            orderKey("Name", on: engine.byName, id: "order-name", width: nil, before: namePad) { engine.order(byName: !engine.byName) }
            Spacer(minLength: 0)
        }
        .frame(height: 30)
        .background(Pal.frame)
    }

    private func orderKey(_ title: String, on: Bool, id: String, width: CGFloat?, before: CGFloat, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 12))
                .foregroundColor(on ? Pal.accent : Pal.dim)
                .frame(width: width)
                .padding(.leading, before)
                .padding(.trailing, width == nil ? 24 : 0)
                .frame(maxHeight: .infinity)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .accessibilityIdentifier(id)
        .accessibilityValue(on ? "on" : "off")
    }

    /// The list's rows on the screen, less what the section covers.
    private func span(_ frame: CGRect) -> ClosedRange<CGFloat> {
        let covered = engine.panel == nil ? 0 : min(panelHeight, panelHeightMost)
        return frame.minY...max(frame.minY, frame.maxY - covered)
    }

    /// A long press on the rows. It ticks the row, as a touch does while any
    /// is ticked. In a playlist view in the playlist's own order it lifts
    /// the row instead: dragged, the row goes to where it is let go; let go
    /// where it was, it is ticked as before.
    private var press: RowsPress {
        RowsPress(hold: engine.movable ? Reorder.liftHold : Reorder.tickHold, began: { y in
            reorder.press()
            guard let row = reorder.row(at: y, of: engine.hits.count) else { return }
            if engine.movable {
                held = engine.hits[row]
                reorder.lift(row: row, at: y, of: engine.hits.count)
                UIImpactFeedbackGenerator(style: .medium).impactOccurred()
            } else {
                engine.tick(row: row)
            }
        }, moved: { y in
            reorder.drag(to: y)
        }, ended: { letGo in
            guard let (row, to, soon) = reorder.end(), letGo else { return }
            // The rows may be others than when it was lifted (files came
            // in, a playlist was read again): then it is no longer the
            // lifted file that stands in that row.
            guard row < engine.hits.count, engine.hits[row] == held else { return }
            switch to {
            case .some(let to) where to != row:
                moved = Date()
                guard engine.move(row: row, to: to) else { return }
                let move = (landed?.move ?? 0) + 1
                landed = (to, move)
                DispatchQueue.main.asyncAfter(deadline: .now() + Landed.time + 0.2) {
                    if landed?.move == move { landed = nil }
                }
            case .some: break
            case .none where soon: engine.touch(row: row)
            case .none: engine.tick(row: row)
            }
        })
    }

    private var list: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 0) {
                    ForEach(0..<engine.hits.count, id: \.self) { i in
                        // A touch plays (or ticks, while any row is ticked).
                        // Not the touch that ends a long press.
                        // While a row is lifted its place is empty, and
                        // the rows between there and the finger move over
                        // by one: the gap is where it would go.
                        row(i)
                            .opacity(reorder.lift?.row == i ? 0 : 1)
                            .offset(y: reorder.shift(of: i))
                            .animation(reorder.lift == nil ? nil : .easeOut(duration: 0.1), value: reorder.target)
                            .gesture(TapGesture().onEnded {
                                if !reorder.pressed {
                                    engine.touch(row: i)
                                }
                            })
                            .accessibilityElement(children: .combine)
                            .accessibilityAddTraits(.isButton)
                            .accessibilityValue(engine.ticked.contains(i) ? "ticked" : (i < engine.hits.count ? engine.hits[i].place : nil).map { "#" + hex($0) } ?? "")
                        .onAppear {
                            if i == engine.hits.count - 1 {
                                engine.loadMore()
                            }
                        }
                    }
                }
                .contentShape(Rectangle())
                .gesture(press)
                // Where the rows are on the screen: they move as the list scrolls.
                .background(GeometryReader { rows in
                    Color.clear.onChange(of: rows.frame(in: .global).minY, initial: true) { _, top in reorder.rowsMoved(to: top) }
                })
            }
            // The lifted row, under the finger: over the list, not in it,
            // so that it stays while its own place scrolls out of sight.
            .overlay(alignment: .top) {
                if let lift = reorder.lift {
                    GeometryReader { all in
                        Floating(finger: reorder.finger, up: lift.grab + all.frame(in: .global).minY) {
                            // The rows under a lifted one show through it:
                            // through the whole of it alike (as one group,
                            // or the fade at a name's end would show as a patch).
                            row(lift.row, lifted: true)
                                .compositingGroup()
                                .opacity(0.85)
                        }
                    }
                    .clipped()
                    .allowsHitTesting(false)
                    .accessibilityHidden(true)
                }
            }
            .background(GeometryReader { all in
                Color.clear
                    .onAppear { reorder.span = span(all.frame(in: .global)) }
                    .onChange(of: span(all.frame(in: .global))) { _, now in reorder.span = now }
            })
            .onChange(of: rowHeight, initial: true) { _, height in reorder.rowHeight = height }
            .onChange(of: engine.hits.count) { _, rows in reorder.count(rows) }
            .onAppear {
                reorder.scroll = { row, edge in
                    withAnimation(.linear(duration: 0.12)) { proxy.scrollTo(row, anchor: edge) }
                }
            }
            // A lifted row moves, not the list under it.
            .scrollDisabled(reorder.lift != nil)
            .scrollDismissesKeyboard(.immediately)
            // Over the bottom of the list, which doesn't move: its last rows
            // scroll up from behind the section.
            .safeAreaInset(edge: .bottom, spacing: 0) {
                if let panel = engine.panel {
                    section(panel)
                }
            }
            // Under the last row: the list between the search box's sides, the grey outside.
            .background(Pal.listBg.padding(.horizontal, wavePad))
            .background(Pal.frame)
            // The list follows the file that plays next. Not after a row was
            // dragged: the selected file's row may be another then, and the
            // list stays where the finger left it. Nor when the same list
            // was only read again with the same file selected (files come
            // in, a playlist changes: its row is unknown for a moment each
            // time, and the list went back to it from wherever it was).
            // (The search's number beside the row: the file may be in the same
            // row of the next search, and the list goes to it there too.)
            .onChange(of: engine.currentRow.map { [Int(engine.status.seq), $0] }) {
                guard let row = engine.currentRow else { return }
                let another = engine.status.shown != followed || !engine.sameList
                followed = engine.status.shown
                // Nor from under a lifted row: it was put where the list had
                // jumped to when the file that played ended.
                if another, reorder.lift == nil, Date().timeIntervalSince(moved) > 1 {
                    proxy.scrollTo(row)
                }
            }
        }
    }

    @ViewBuilder
    private func row(_ i: Int, lifted: Bool = false) -> some View {
        if i < engine.hits.count {
            let (hit, current, ticked) = (engine.hits[i], engine.isCurrent(i), engine.ticked.contains(i))
            let ground = (engine.ticking ? ticked : current) || lifted ? Pal.sel : Pal.listBg
            HStack(spacing: 0) {
                // The gutter, the grey left of the search box's left side,
                // as on the desktop: the playing marker; while files are
                // ticked each row's tick box; else, in a playlist view, the
                // file's place in its playlist.
                ZStack {
                    if engine.ticking {
                        TickSquare(on: ticked)
                            .scaleEffect(0.72)
                    } else if current && engine.status.state == 1 && engine.status.loading == 0 {
                        // Shown as playing only once the audio has started, as on the desktop.
                        TransportIcon(kind: .play)
                            .fill(Pal.accent)
                            .scaleEffect(0.65)
                            .frame(width: wavePad)
                    } else if engine.inPlaylist, let place = hit.place {
                        Text(hex(place))
                            .font(.system(size: 9))
                            .monospacedDigit()
                            .foregroundColor(Pal.dim)
                            .lineLimit(1)
                            .minimumScaleFactor(0.6)
                            .frame(width: wavePad - 1)
                            .accessibilityHidden(true)
                    }
                }
                .frame(width: wavePad, height: rowHeight)
                .background(Pal.frame)
                // The name, and under it the folder if File Path is ticked:
                // without it the name stands in line with the number.
                // Between the search box's two sides, and lit between them: the ticked
                // rows, or else the file last played; a lifted row too.
                VStack(alignment: .leading, spacing: 1) {
                    fading(hit.name, font: Face.name(18), color: Pal.text, over: ground)
                    if engine.showPath {
                        fading(place(hit.folder), font: .system(size: 12), color: Pal.dim, over: ground)
                    }
                }
                .padding(.horizontal, namePad)
                .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .leading)
                .background(ground)
                .overlay {
                    if let landed, landed.row == i, !lifted {
                        Landed().id(landed.move)
                    }
                }
                Pal.frame.frame(width: wavePad)
            }
            .frame(height: rowHeight)
            .contentShape(Rectangle())
        }
    }

    /// One line of a row. [Liam, 2026-12-26] No three dots, and nothing
    /// that runs off the screen: a text too long for the row is drawn whole
    /// as far as the search box's right edge, fading out over its last 24
    /// points. Only ever at the right: a folder too long loses its end.
    ///
    /// [Liam, 2026-12-26: "a bit jagged or sticky, kind of stuttery when
    /// entering or exiting"] The fade is the row's own colour (`ground`)
    /// laid over the text's end, clear to solid: the same picture as a
    /// mask that lets the text go, which it was. A mask is worked out
    /// again by the phone for every frame in which the app is moved or
    /// scaled as a whole, and there were two a row (26 on a screen of 13
    /// rows with their folders): as the app came on or went.
    private func fading(_ text: String, font: Font, color: Color, over ground: Color) -> some View {
        Text(text)
            .font(font)
            .foregroundColor(color)
            .lineLimit(1)
            .fixedSize(horizontal: true, vertical: false)
            .frame(minWidth: 0, maxWidth: .infinity, alignment: .leading)
            .clipped()
            .overlay(alignment: .trailing) {
                LinearGradient(colors: [ground.opacity(0), ground], startPoint: .leading, endPoint: .trailing)
                    .frame(width: 24)
                    .allowsHitTesting(false)
            }
    }

    private var transport: some View {
        HStack(spacing: 0) {
            key(.previous, "previous") { engine.step(forward: false) }
            key(engine.status.state == 1 ? .pause : .play, "playpause") { engine.togglePause() }
            key(.stop, "stop") { engine.stop() }
            key(.next, "next") { engine.step(forward: true) }
            // [Liam, 2026-12-26] Loop Playlist, right of Next: Totems' blue while
            // it's on, white like the other keys while it's off.
            key(.loopPlaylist, "loop-key", width: 40, colour: engine.options.contains(.loopPlaylist) ? Pal.accent : Pal.text) { engine.toggle(.loopPlaylist) }
                .accessibilityValue(engine.options.contains(.loopPlaylist) ? "on" : "off")
            Spacer(minLength: 4)
            TimeLabel(playhead: engine.playhead, state: Int(engine.status.state), length: engine.length, file: engine.current?.name)
            // Ctrl+P and the other playlist keys; the Playback menu.
            key(.add, "add", width: 40, flashes: false) { open(.add(all: false)) }
            key(.menu, "playback", width: 40, flashes: false) { open(.playback) }
        }
        .frame(height: transportHeight)
        .padding(.leading, wavePad)
        .padding(.trailing, wavePad - 8)
    }

    /// `flashes`: a playback key, which lights up as it is pressed.
    private func key(_ kind: TransportIcon.Kind, _ name: String, width: CGFloat = 46, colour: Color = Pal.text, flashes: Bool = true, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            TransportIcon(kind: kind).fill(colour).frame(width: width, height: transportHeight).contentShape(Rectangle())
        }
        .buttonStyle(KeyFlash(on: flashes))
        .accessibilityLabel(kind.spoken)
        .accessibilityIdentifier(name)
    }

    // ------------------------------------------------------------ pop-outs

    private func open(_ kind: PopOutKind) {
        focus = nil
        if kind == .sync {
            sync.open()
        }
        // Add, Remove and Move are for the selected file: the next one waits,
        // as under a finger on the waveform, or a short sound that ended
        // while a name was typed had the one after it added instead. (Not
        // for the ticked files or all the results: they stay the same.)
        addFor = engine.status.shown
        engine.waitForAdd(kind == .add(all: false) && !engine.ticking)
        (popOut, newName) = (kind, nil)
    }

    private func close() {
        if popOut == .sync {
            sync.close()
        }
        engine.waitForAdd(false)
        (popOut, newName) = (nil, nil)
    }

    /// The open pop-out, hung where its button is, over a sheet that closes
    /// it at a touch anywhere else.
    @ViewBuilder
    private var popOuts: some View {
        if let popOut {
            ZStack {
                Color.black.opacity(0.001)
                    .onTapGesture { close() }
                    .accessibilityElement()
                    .accessibilityIdentifier("close")
                Group {
                    switch popOut {
                    case .playlists:
                        playlistsPopOut
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                            .padding(.top, searchHeight - 6)
                    case .sync:
                        SyncPanel(sync: sync) { close() }
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .topTrailing)
                            .padding(.top, searchHeight - 6)
                    case .playback:
                        playbackPopOut
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                            .padding(.bottom, transportHeight)
                    case .add(let all):
                        addPopOut(all: all)
                            .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomTrailing)
                            .padding(.bottom, transportHeight)
                    }
                }
                .padding(.horizontal, wavePad)
            }
        }
    }

    /// The desktop's Playback menu, ticks and all.
    private var playbackPopOut: some View {
        PopOut {
            ForEach([PlayOption.autoplayNext, .shufflePlaylist, .loopPlaylist], id: \.self, content: tick)
            line.padding(.vertical, 2)
            ForEach([PlayOption.loop, .crossfadeLoop], id: \.self, content: tick)
            // The desktop's View › Spectrum, and the file's picture: one or the other.
            line.padding(.vertical, 2)
            ForEach(PanelKind.allCases, id: \.self) { kind in
                PopRow(title: kind.title, ticked: engine.panel == kind) { engine.show(kind) }
                    .accessibilityIdentifier(kind.rawValue)
                    .accessibilityValue(engine.panel == kind ? "on" : "off")
            }
            // [Liam, 2026-12-26] The folder under each name, or the name alone.
            line.padding(.vertical, 2)
            PopRow(title: "File Path", ticked: engine.showPath) { engine.togglePath() }
                .accessibilityIdentifier("path")
                .accessibilityValue(engine.showPath ? "on" : "off")
        }
    }

    private func tick(_ option: PlayOption) -> some View {
        PopRow(title: option.title, ticked: engine.options.contains(option)) { engine.toggle(option) }
            .accessibilityIdentifier(option.key)
            .accessibilityValue(engine.options.contains(option) ? "on" : "off")
    }

    /// File › Playlists: a touch searches one.
    private var playlistsPopOut: some View {
        PopOut {
            playlistRows { list in
                query = list.query
                close()
            }
            // The PC is the hub: its ticked playlists and their sounds come from there.
            if !engine.playlists.isEmpty {
                line.padding(.vertical, 2)
            }
            PopRow(title: "Sync with PC", detail: synced) { open(.sync) }
                .accessibilityIdentifier("sync")
            line.padding(.vertical, 2)
            // [Liam, 2026-12-27] As large as the rows above it (it was 12).
            VStack(alignment: .leading, spacing: 2) {
                Text("Folder").foregroundColor(Pal.dim)
                Text(place(engine.playlistFolder)).foregroundColor(Pal.text)
            }
            .font(.system(size: 15, weight: .light))
            .lineLimit(1)
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
        }
    }

    /// Ctrl+P's menu ("Add to", the playlists, "New…"), and under a line the
    /// other playlist keys: Delete, Alt+↑ ↓ and Ctrl+Z.
    private func addPopOut(all: Bool) -> some View {
        let (row, inPlaylist, ticks) = (engine.currentRow, !engine.lists.isEmpty, Int(engine.status.selected))
        return PopOut {
            PopLabel(text: all ? "Add \(engine.found) to" : ticks > 0 ? "Add \(ticks) to" : "Add to  ·  hold a row to pick several")
            playlistRows { list in
                engine.add(to: list.name, all: all)
                close()
            }
            if newName == nil {
                PopRow(title: "New…") { newName = "" }
            } else {
                nameBox(all: all)
            }
            if !all {
                if engine.found > 0 {
                    PopRow(title: engine.found == 1 ? "The 1 Result…" : "All \(engine.found) Results…") { open(.add(all: true)) }
                }
                if inPlaylist || engine.status.undo != 0 {
                    line.padding(.vertical, 2)
                }
                if inPlaylist {
                    let from = engine.lists.joined(separator: ", ")
                    PopRow(title: ticks > 0 ? "Remove \(ticks) from \(from)" : "Remove from \(from)", faint: ticks == 0 && row == nil) {
                        engine.removeFromPlaylist()
                        close()
                    }
                    // One file at a time, and in the playlist's own order.
                    PopRow(title: "Move Up", faint: ticks > 0 || engine.byName || row == nil || row == 0) { engine.moveInPlaylist(up: true) }
                    PopRow(title: "Move Down", faint: ticks > 0 || engine.byName || row == nil || row == engine.found - 1) { engine.moveInPlaylist(up: false) }
                }
                if engine.status.undo != 0 {
                    PopRow(title: "Undo Remove") {
                        engine.undoRemove()
                        close()
                    }
                }
            }
        }
    }

    /// A row a playlist: its name, and how many files. Past six they scroll.
    @ViewBuilder
    private func playlistRows(_ pick: @escaping (Playlist) -> Void) -> some View {
        let rows = ForEach(engine.playlists) { list in
            PopRow(title: list.name, detail: "\(list.files)") { pick(list) }
        }
        if engine.playlists.count > 6 {
            ScrollView { VStack(spacing: 0) { rows } }.frame(height: 34 * 6)
        } else {
            rows
        }
    }

    /// "New…" turned into an entry box: a name, then Return.
    private func nameBox(all: Bool) -> some View {
        TextField("Name, then Return", text: Binding(get: { newName ?? "" }, set: { newName = $0 }))
            .focused($focus, equals: .name)
            .font(.system(size: 15, weight: .light))
            .foregroundColor(Pal.text)
            .tint(Pal.text)
            .autocorrectionDisabled()
            .submitLabel(.done)
            .onSubmit {
                if engine.add(to: newName ?? "", all: all) {
                    close()
                }
            }
            .padding(.horizontal, 6)
            .frame(width: 190, height: 30)
            .background(Pal.entry)
            .border(Pal.selBorder, width: 1)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .accessibilityIdentifier("playlist-name")
            .onAppear {
                DispatchQueue.main.async { focus = .name }
            }
    }

    // ---------------------------------------------------------------- text

    /// A folder from the indexed one down: "Documents/Drums".
    private func place(_ folder: String) -> String {
        let root = engine.rootPath
        guard folder.hasPrefix(root) else { return folder }
        return engine.rootName + folder.dropFirst(root.count)
    }

    /// What there is to say, and whether it is an error: what the last
    /// command said (it is gone in seconds, and an error stays as long as
    /// its file is selected), else why the file won't play, else what goes
    /// on. Mostly nothing.
    private var saying: (String, Bool)? {
        if let n = engine.notice {
            // ("Couldn't save /var/mobile/Containers/…": from the app's folder on.)
            return (n.text.replacingOccurrences(of: engine.rootPath, with: engine.rootName), n.isError)
        }
        if !engine.message.isEmpty {
            return (engine.message, true)
        }
        if engine.ticking {
            return ("\(engine.status.selected) selected", false)
        }
        if let p = sync.progress {
            // (No break inside the amount: a long line breaks at the dot.)
            let amount = Sync.amount(p.bytes, of: p.ofBytes).replacingOccurrences(of: " ", with: "\u{a0}")
            return ("Getting \(p.file) of \(p.files)  ·  \(amount)", false)
        }
        if !sync.result.isEmpty {
            return (sync.result, sync.resultIsError)
        }
        // (A playlist names files that aren't here: the list is short of them.)
        if engine.missing > 0 {
            return ("\(engine.missing) missing", false)
        }
        // Only while there is nothing to see yet: the folders are looked
        // through again whenever something was copied in.
        if engine.status.scanning != 0, engine.status.files == 0 {
            return ("indexing…", false)
        }
        return nil
    }

    /// A sync runs and what is said is its: "Getting 4 of 9 …", and Stop.
    private var syncing: Bool {
        sync.progress != nil && engine.message.isEmpty && engine.notice == nil && !engine.ticking
    }

    /// When the last sync ended: the time today, else the day.
    private var synced: String {
        guard let at = sync.lastSynced else { return "" }
        return at.formatted(Calendar.current.isDateInToday(at) ? .dateTime.hour().minute() : .dateTime.day().month())
    }

}

/// The app comes to the front, is active, is left. The word is taken here
/// and not by the screen itself: what reads it in its environment is worked
/// out again at each, and that is just when iOS moves the whole app.
private struct Phases: ViewModifier {
    @Environment(\.scenePhase) private var phase
    let changed: (ScenePhase) -> Void

    func body(content: Content) -> some View {
        content.onChange(of: phase) { _, now in changed(now) }
    }
}

/// Where the file is at and how long it is, in the transport. A view of
/// its own with the playhead to watch, so that the rest of the screen is
/// not worked out again as the file plays.
private struct TimeLabel: View {
    @ObservedObject var playhead: Playhead
    let state: Int
    let length: Double
    /// The selected file's name; nil with none.
    let file: String?

    var body: some View {
        let at = state == 0 ? 0 : playhead.position
        Text(file == nil ? "" : clock(at) + " / " + clock(length))
            .font(.system(size: 13).monospacedDigit())
            .foregroundColor(Pal.text)
            .lineLimit(1)
            // (0.65 had no room for "1:02:05 / 1:23:45" on a 390-point screen.)
            .minimumScaleFactor(0.5)
            .accessibilityIdentifier("time")
            // For the UI test: the state, the position, the length and the file.
            .accessibilityValue(String(format: "%d %.2f %.2f %@", state, at, length, file ?? ""))
    }
}

/// [Liam, 2026-12-27] "The subtle, very subtle blue flash" of `Landed`, on
/// a playback key as it is pressed: there at the touch, as long as the
/// finger is, and gone soon after it ("a lot quicker" than a row's).
private struct KeyFlash: ButtonStyle {
    static let time = 0.2
    /// (Not on + and ≡, which open a menu: they are dimmed.)
    let on: Bool

    func makeBody(configuration: Configuration) -> some View {
        let lit = on && configuration.isPressed
        configuration.label
            .opacity(!on && configuration.isPressed ? 0.75 : 1)
            .overlay {
                Pal.accent
                    .opacity(lit ? Landed.most : 0)
                    .animation(lit ? nil : .linear(duration: Self.time), value: lit)
                    .allowsHitTesting(false)
            }
    }
}

/// [Liam, 2026-12-26] Over a row that was just put somewhere else in its
/// playlist, so that the eye finds where it went: a faint blue, there at
/// once and gone within the second ("very, very, very subtly").
private struct Landed: View {
    static let most = 0.16
    static let time = 0.8
    @State private var on = true

    var body: some View {
        Pal.accent
            .opacity(on ? Self.most : 0)
            .allowsHitTesting(false)
            .onAppear {
                withAnimation(.linear(duration: Self.time)) { on = false }
            }
    }
}
