import SwiftUI

/// "Sync with PC…": the PC found on the network, the code its window shows
/// the first time, and from then on what it would send.
struct SyncPanel: View {
    @ObservedObject var sync: Sync
    /// A sync has been started: the panel goes, the name's line shows it.
    var started: () -> Void = {}
    @State private var code = ""
    /// "Type an address…" once it has become an entry box.
    @State private var address: String?
    @FocusState private var focus: Field?
    @Environment(\.displayScale) private var scale

    private enum Field { case code, address }

    /// (Where Apple's TN3179 says the switches are.)
    private static let denied = "Totems isn't allowed on the local network. Settings › Privacy & Security › Local Network."

    private static let nameHeight: CGFloat = 27

    var body: some View {
        PopOut {
            // As wide as the six boxes of the code, whatever it shows.
            Color.clear.frame(width: 226, height: 0)
            heading("PC Id")
            if let pc = sync.paired, let next = sync.next {
                changing(from: pc, to: next)
            } else if let pc = sync.paired, sync.progress != nil {
                name(pc.name)
                note("A sync is running")
            } else if let pc = sync.paired {
                if let there = sync.chosen {
                    // The PC has no such phone any more: paired again, as
                    // the first time.
                    codeEntry(there)
                    trouble
                } else {
                    name(pc.name)
                    offer(pc)
                }
                // Another Totems on this network: a touch asks for its
                // code, to pair with it instead.
                if !sync.others.isEmpty {
                    line
                    ForEach(sync.others) { other in
                        dimRow(other.name) { sync.change(to: other) }
                    }
                }
            } else {
                pairing
            }
            if sync.next == nil, sync.paired == nil || sync.chosen == nil {
                trouble
            }
        }
        // Digits half typed for one PC are not another's.
        .onChange(of: sync.chosen) { code = "" }
    }

    private var line: some View {
        Pal.line.frame(height: 1 / scale).padding(.vertical, 2)
    }

    /// Why the last thing asked for didn't happen.
    @ViewBuilder
    private var trouble: some View {
        if sync.denied, sync.paired != nil {
            note(Self.denied, colour: Pal.crown)
        } else if !sync.problem.isEmpty {
            note(sync.problem, colour: Pal.crown).accessibilityIdentifier("sync-problem")
        }
    }

    /// What stands under it, in the heading's face and white, and the names
    /// under it small and grey. [Liam, 2026-12-27: "flip the colours and the
    /// size of these two headings with the playlist names beneath", "the same
    /// font as the Totems heading"] (16 points, not the names' 15: the face's
    /// squares are whole pixels at multiples of 4 on his phone.)
    private func heading(_ text: String) -> some View {
        Text(text)
            .font(Face.heading(16))
            .foregroundColor(Pal.text)
            .lineLimit(1)
            .padding(.horizontal, 10)
            .padding(.top, 6)
            .padding(.bottom, 2)
    }

    private func name(_ text: String) -> some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundColor(Pal.dim)
            .lineLimit(1)
            .padding(.horizontal, 10)
            .frame(height: Self.nameHeight)
            .accessibilityIdentifier("sync-pc")
    }

    private func note(_ text: String, colour: Color = Pal.dim) -> some View {
        Text(text)
            .font(.system(size: 12))
            .foregroundColor(colour)
            .lineLimit(3)
            .fixedSize(horizontal: false, vertical: true)
            .frame(width: 206, alignment: .leading)
            .padding(.horizontal, 10)
            .padding(.top, 2)
            .padding(.bottom, 6)
    }

    // -------------------------------------------------------------- pairing

    @ViewBuilder
    private var pairing: some View {
        if let pc = sync.chosen {
            codeEntry(pc)
        } else if sync.denied {
            note(Self.denied)
        } else if !sync.found.isEmpty, !sync.busy {
            // Several, or the one that didn't answer: a touch asks it (again).
            ForEach(sync.found) { pc in
                PopRow(title: pc.name) { sync.choose(pc) }
            }
        } else {
            note(sync.busy ? "Asking…" : "Looking for Totems on this network…")
        }
        line
        if address == nil {
            dimRow("Type an address…") {
                address = ""
                sync.unchoose()
            }
            .accessibilityIdentifier("sync-address-row")
        } else {
            addressBox
        }
    }

    /// Another PC than the paired one: its code first. The paired one is
    /// the dim row now, and a touch on it goes back, with nothing undone.
    /// (What went wrong is over the line: under the paired one's name it
    /// read as that one's word, "The PC didn't take that code".)
    @ViewBuilder
    private func changing(from pc: Sync.PC, to next: Sync.Found) -> some View {
        if let chosen = sync.chosen {
            codeEntry(chosen)
        } else {
            name(next.name)
            note("Asking…")
        }
        trouble
        line
        dimRow(pc.name) { sync.unchoose() }
    }

    /// The PC that was asked, and its code.
    @ViewBuilder
    private func codeEntry(_ pc: Sync.PC) -> some View {
        name(pc.name)
        PopLabel(text: "Code shown on the PC")
        codeBoxes
        button("Pair", faint: code.count != 6 || sync.busy) {
            sync.pair(code: code)
            code = ""
        }
        .accessibilityIdentifier("pair")
    }

    /// Six boxes in two threes, as the PC shows the code; the digits go
    /// into a field that isn't seen.
    private var codeBoxes: some View {
        let digits = Array(code)
        return HStack(spacing: 6) {
            ForEach(0..<6, id: \.self) { i in
                Text(i < digits.count ? String(digits[i]) : "")
                    .font(.system(size: 17).monospacedDigit())
                    .foregroundColor(Pal.text)
                    .frame(width: 26, height: 32)
                    .background(Pal.entry)
                    .border(i == digits.count && focus == .code ? Pal.selBorder : Pal.line, width: 1)
                    .padding(.trailing, i == 2 ? 6 : 0)
            }
        }
        .padding(.horizontal, 10)
        .padding(.top, 4)
        .padding(.bottom, 8)
        .contentShape(Rectangle())
        .onTapGesture { focus = .code }
        .background {
            TextField("", text: $code)
                .focused($focus, equals: .code)
                #if os(iOS)
                .keyboardType(.numberPad)
                #endif
                // Not seen, the caret neither: the boxes show what it holds.
                .foregroundColor(.clear)
                .tint(.clear)
                .accessibilityIdentifier("sync-code")
                .onChange(of: code) { _, typed in
                    let kept = String(typed.filter(\.isNumber).prefix(6))
                    if kept != typed {
                        code = kept
                    }
                }
        }
        .onAppear {
            DispatchQueue.main.async { focus = .code }
        }
    }

    private var addressBox: some View {
        TextField("192.168.1.20, then Return", text: Binding(get: { address ?? "" }, set: { address = $0 }))
            .focused($focus, equals: .address)
            .font(.system(size: 15, weight: .light))
            .foregroundColor(Pal.text)
            .tint(Pal.text)
            .autocorrectionDisabled()
            #if os(iOS)
            .textInputAutocapitalization(.never)
            .keyboardType(.numbersAndPunctuation)
            #endif
            .submitLabel(.done)
            .onSubmit {
                sync.choose(address: address ?? "")
                address = nil
            }
            .padding(.horizontal, 6)
            .frame(width: 206, height: 30)
            .background(Pal.entry)
            .border(Pal.selBorder, width: 1)
            .padding(.horizontal, 10)
            .padding(.vertical, 2)
            .accessibilityIdentifier("sync-address")
            .onAppear {
                DispatchQueue.main.async { focus = .address }
            }
    }

    // --------------------------------------------------------------- paired

    @ViewBuilder
    private func offer(_ pc: Sync.PC) -> some View {
        if let offer = sync.offer {
            if offer.lists.isEmpty {
                PopLabel(text: "Nothing is ticked on the PC")
            } else {
                heading("PC Playlists")
            }
            let rows = ForEach(offer.lists) { list in
                HStack(spacing: 8) {
                    Text(list.name).foregroundColor(Pal.dim)
                    Spacer(minLength: 16)
                    Text("\(list.files)").foregroundColor(Pal.dim).monospacedDigit()
                }
                .font(.system(size: 12))
                .lineLimit(1)
                .padding(.horizontal, 10)
                .frame(height: Self.nameHeight)
                .accessibilityElement(children: .combine)
            }
            if offer.lists.count > 6 {
                ScrollView { VStack(spacing: 0) { rows } }.frame(height: Self.nameHeight * 6)
            } else {
                rows
            }
            if let todo = sync.todo {
                line
                Text(counts(todo))
                    .font(.system(size: 15, weight: .light))
                    .foregroundColor(Pal.text)
                    .lineLimit(1)
                    .padding(.horizontal, 10)
                    .frame(height: 28)
                    .accessibilityIdentifier("sync-counts")
                ForEach(notes(todo), id: \.self) { note($0) }
                if todo.short > 0 {
                    note("Needs \(Sync.amount(todo.short)) more room: \(Sync.amount(todo.free)) free", colour: Pal.crown)
                }
                // Faint with nothing to do; the panel asks the PC again each
                // time it is opened.
                button("Sync", faint: todo.short > 0 || todo.nothing || sync.busy) {
                    sync.start()
                    started()
                }
                .accessibilityIdentifier("sync-go")
            }
        } else if sync.problem.isEmpty {
            note("Asking \(pc.name)…")
        }
    }

    /// "9 new · 212 MB · 3 to remove".
    private func counts(_ todo: Sync.Todo) -> String {
        var parts = [todo.fetch == 0 ? "No new files" : "\(todo.fetch) new"]
        if todo.fetch > 0 {
            parts.append(Sync.amount(todo.fetchBytes))
        }
        if todo.remove > 0 {
            parts.append("\(todo.remove) to remove")
        }
        return parts.joined(separator: "  ·  ")
    }

    /// What a sync will do that isn't in the counts.
    private func notes(_ todo: Sync.Todo) -> [String] {
        var notes: [String] = []
        if todo.replaced.count == 1 {
            notes.append("\(todo.replaced[0])  ·  PC's files")
        } else if todo.replaced.count > 1 {
            notes.append("\(todo.replaced.count) playlists  ·  PC's files")
        }
        if todo.droppedChanged.count == 1 {
            notes.append("\(todo.droppedChanged[0]) was changed on this phone and is no longer ticked on the PC: it goes")
        } else if todo.droppedChanged.count > 1 {
            notes.append("\(todo.droppedChanged.count) playlists changed on this phone are no longer ticked on the PC: they go")
        }
        if todo.removeNamed > 0 {
            notes.append("Playlists made on this phone name \(todo.removeNamed) of the files to remove")
        }
        if todo.missing > 0 {
            notes.append("The PC can't read \(todo.missing) now: the phone keeps what it has")
        }
        if todo.unplaceable > 0 {
            notes.append("\(todo.unplaceable) have a name this phone can't take")
        }
        return notes
    }

    // ---------------------------------------------------------------- parts

    private func button(_ title: String, faint: Bool, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 15, weight: .light))
                .foregroundColor(faint ? Pal.dim : Pal.text)
                .frame(width: 206, height: 32)
                .background(Pal.entry)
                .border(Pal.line, width: 1)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
        .disabled(faint)
        .padding(.horizontal, 10)
        .padding(.top, 4)
        .padding(.bottom, 8)
    }

    /// A row that reads as an aside and still takes a touch.
    private func dimRow(_ title: String, _ action: @escaping () -> Void) -> some View {
        Button(action: action) {
            Text(title)
                .font(.system(size: 15, weight: .light))
                .foregroundColor(Pal.dim)
                .lineLimit(1)
                .padding(.horizontal, 10)
                .frame(maxWidth: .infinity, minHeight: 34, alignment: .leading)
                .contentShape(Rectangle())
        }
        .buttonStyle(.plain)
    }
}
