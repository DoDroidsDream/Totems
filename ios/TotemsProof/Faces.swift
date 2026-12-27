import SwiftUI

/// [Liam, 2026-12-26, to try: "I want the Jacquard only for the Totems
/// heading and then Grenze Gotisch for the file names"] The two faces of
/// his notes, from Google Fonts under the Open Font Licence (the licences
/// lie beside the files in Fonts/; Info.plist names the files).
enum Face {
    /// Grenze Gotisch ExtraLight, weight 200 of the one variable file: a
    /// file's name, and the sync panel's two headings. Its letters are lower than the system's at a size
    /// (x-height 0.45 of it against 0.52), so 18 points stand where 16 did.
    static func name(_ size: CGFloat) -> Font {
        .custom("GrenzeGotisch-ExtraLight", fixedSize: size)
    }

    /// Jacquard 12: the heading alone. Drawn on a grid of 12 to the size,
    /// so a multiple of 12 points keeps its squares whole.
    static func heading(_ size: CGFloat) -> Font {
        .custom("Jacquard12-Regular", fixedSize: size)
    }
}
