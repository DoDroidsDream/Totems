//! The fonts: Windows' own (Segoe UI), as its own apps have, and fallbacks so
//! that file names in any script render. [Liam 2026-12-27] Two things have a
//! face of their own (`faces`): the file names, and the heading.

use crate::faces;
use eframe::egui::{self, FontData, FontDefinitions, FontFamily, FontId};
use eframe::epaint::text::{FallbackRequest, FontInsert, FontProvider, FontTweak, VariationCoords};
use std::sync::{Arc, OnceLock};

/// The families besides egui's own. File names: Grenze Gotisch.
pub const NAMES: &str = "names";
/// What a search found in one: heavier.
pub const FOUND: &str = "found";
/// "Totems", over the search box: Jacquard 12.
pub const HEADING: &str = "heading";
/// Menus, buttons, window titles and the status bar: regular Segoe UI reads
/// too bold there, light on dark.
pub const LIGHT: &str = "light";
/// The spectrum analyser's note names (ハ#5): a bold Japanese face, then the
/// fallbacks every family has.
pub const KANA: &str = "kana";

/// [Liam 2026-12-27] Grenze Gotisch's weights, of 100 to 900: a match was
/// Segoe UI Semibold before the names had a face of their own.
const NAMES_WEIGHT: f32 = 200.0;
const FOUND_WEIGHT: f32 = 500.0;

/// One of these families at `size` points.
pub fn font(family: &str, size: f32) -> FontId {
    FontId::new(size, FontFamily::Name(family.into()))
}

/// Segoe UI's size inside a file name, as a part of the name's: its letters
/// are then as high as Grenze Gotisch's.
pub const SEGOE_IN_NAMES: f32 = 0.87;

/// A font file of the system's, and how it's set inside a file name.
#[derive(Clone, Copy)]
struct Face {
    path: &'static str,
    /// Its size there, as a part of the name's: letters as high as Grenze
    /// Gotisch's. egui centres each face's line on the first one's, so at the
    /// right size most stand on the same baseline too, at any Windows scale...
    scale: f32,
    /// ...and the others so many points further down.
    down: f32,
}

impl Face {
    const fn new(path: &'static str, scale: f32, down: f32) -> Face {
        Face { path, scale, down }
    }

    /// `data`, this file's, as it's set inside a file name. It shares the
    /// bytes; egui wants a name of its own for it (`in_names`).
    fn in_names(&self, data: &FontData) -> FontData {
        data.clone().tweak(FontTweak { scale: self.scale, y_offset: self.down, ..Default::default() })
    }
}

fn in_names(font: &str) -> String {
    format!("{font} in names")
}

/// The system's fonts: of each list the first one there is, but `lazy` all.
struct System {
    ui: &'static [Face],
    light: &'static [Face],
    symbols: &'static [Face],
    /// Read on first use, in this order (`LazyFont`).
    lazy: &'static [Face],
}

#[cfg(windows)]
const SYSTEM: System = System {
    ui: &[Face::new("C:\\Windows\\Fonts\\segoeui.ttf", SEGOE_IN_NAMES, 0.0)],
    light: &[Face::new("C:\\Windows\\Fonts\\segoeuisl.ttf", SEGOE_IN_NAMES, 0.0)],
    symbols: &[Face::new("C:\\Windows\\Fonts\\seguisym.ttf", SEGOE_IN_NAMES, 0.0)],
    lazy: &[
        Face::new("C:\\Windows\\Fonts\\msyh.ttc", 0.905, 0.0),
        Face::new("C:\\Windows\\Fonts\\YuGothM.ttc", 0.948, 4.0),
        Face::new("C:\\Windows\\Fonts\\malgun.ttf", 0.86, 0.0),
    ],
};
// (Here and below, how they're set in a name is worked out, not seen.)
#[cfg(target_os = "macos")]
const SYSTEM: System = System {
    ui: &[Face::new("/System/Library/Fonts/Supplemental/Arial.ttf", 0.86, 1.125)],
    light: &[],
    symbols: &[],
    lazy: &[
        Face::new("/System/Library/Fonts/Hiragino Sans GB.ttc", 0.9, 0.0),
        Face::new("/System/Library/Fonts/AppleSDGothicNeo.ttc", 0.9, 0.0),
    ],
};
#[cfg(all(unix, not(target_os = "macos")))]
const SYSTEM: System = System {
    ui: &[
        Face::new("/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf", 0.82, 1.125),
        Face::new("/usr/share/fonts/TTF/DejaVuSans.ttf", 0.82, 1.125),
        Face::new("/usr/share/fonts/dejavu/DejaVuSans.ttf", 0.82, 1.125),
    ],
    light: &[],
    symbols: &[],
    lazy: &[
        Face::new("/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc", 0.83, 0.0),
        Face::new("/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc", 0.83, 0.0),
    ],
};

/// `KANA`'s, wherever we run. Never in a file name.
const KANA_FONTS: [&str; 5] = [
    "C:\\Windows\\Fonts\\YuGothB.ttc",
    "C:\\Windows\\Fonts\\meiryob.ttc",
    "/System/Library/Fonts/ヒラギノ角ゴシック W6.ttc",
    "/usr/share/fonts/opentype/noto/NotoSansCJK-Bold.ttc",
    "/usr/share/fonts/noto-cjk/NotoSansCJK-Bold.ttc",
];

/// A large fallback font (the CJK ones are 13–20 MB each), read from disk
/// the first time a character none of the installed fonts has is drawn.
/// Most libraries never show a CJK name, so this keeps ~47 MB off the heap.
struct LazyFont {
    name: String,
    face: Face,
    /// Only for `KANA`, so it's read when the analyser is first switched on.
    kana: bool,
    data: OnceLock<Option<FontData>>,
}

impl FontProvider for LazyFont {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        let family = if let FontFamily::Name(name) = request.family { &**name } else { "" };
        if self.kana && family != KANA {
            return None;
        }
        let data = self.data.get_or_init(|| std::fs::read(self.face.path).ok().map(FontData::from_owned)).as_ref()?;
        // egui checks the glyph and asks the next provider if it's missing,
        // so the fallback order is kept. It adds the font to the family it
        // asked for.
        Some(if [NAMES, FOUND].contains(&family) {
            FontInsert::new(&in_names(&self.name), self.face.in_names(data), Vec::new())
        } else {
            FontInsert::new(&self.name, data.clone(), Vec::new())
        })
    }
}

pub fn install(ctx: &egui::Context) {
    let mut defs = FontDefinitions::default();
    let bundled = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();

    let mut read = |name: &str, faces: &[Face]| -> Option<String> {
        let (face, data) = faces.iter().find_map(|f| Some((f, FontData::from_owned(std::fs::read(f.path).ok()?))))?;
        defs.font_data.insert(in_names(name), Arc::new(face.in_names(&data)));
        defs.font_data.insert(name.into(), Arc::new(data));
        Some(name.into())
    };
    let ui = read("ui", SYSTEM.ui);
    let light = read("ui-light", SYSTEM.light).or_else(|| ui.clone());
    let symbols = read("symbols", SYSTEM.symbols);

    let grenze = FontData::from_static(faces::GRENZE_GOTISCH);
    for (name, weight) in [(NAMES, NAMES_WEIGHT), (FOUND, FOUND_WEIGHT)] {
        let coords = VariationCoords::new([(b"wght", weight)]);
        defs.font_data.insert(name.into(), Arc::new(grenze.clone().tweak(FontTweak { coords, ..Default::default() })));
    }
    defs.font_data.insert(HEADING.into(), Arc::new(FontData::from_static(faces::JACQUARD_12)));

    // A family's own face, then the system's symbols, then the fonts egui
    // brings along (▶ ⏸ ⏶). In a file name each of the system's as it's set
    // there, light beside the light weight.
    let plain = |first: &Option<String>| first.iter().chain(&symbols).chain(&bundled).cloned().collect::<Vec<_>>();
    let beside = |own: &str, first: &Option<String>| {
        let system = first.iter().chain(&symbols).map(|f| in_names(f));
        [own.to_string()].into_iter().chain(system).chain(bundled.iter().cloned()).collect::<Vec<_>>()
    };
    let families = [
        (FontFamily::Proportional, plain(&ui)),
        (FontFamily::Name(LIGHT.into()), plain(&light)),
        (FontFamily::Name(NAMES.into()), beside(NAMES, &light)),
        (FontFamily::Name(FOUND.into()), beside(FOUND, &ui)),
        (FontFamily::Name(HEADING.into()), beside(HEADING, &ui)),
    ];
    defs.families.extend(families);
    ctx.set_fonts(defs);

    // Asked in this order, so the bold Japanese face comes first for `KANA`.
    let kana = KANA_FONTS.iter().map(|path| (Face::new(path, 1.0, 0.0), true));
    for (i, (face, kana)) in kana.chain(SYSTEM.lazy.iter().map(|face| (*face, false))).enumerate() {
        ctx.add_font_provider(Arc::new(LazyFont { name: format!("lazy{i}"), face, kana, data: OnceLock::new() }));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn bundled() -> FontData {
        FontDefinitions::default().font_data["Ubuntu-Light"].as_ref().clone()
    }

    /// One that has been read already, if there's `data`.
    fn lazy(name: &str, kana: bool, data: Option<Option<FontData>>) -> Arc<LazyFont> {
        let cell = OnceLock::new();
        data.into_iter().for_each(|d| _ = cell.set(d));
        Arc::new(LazyFont { name: name.into(), face: Face::new("no such file", 0.9, 2.0), kana, data: cell })
    }

    /// With none of the bold Japanese faces on the PC, the first general
    /// fallback that has the character is used, and no other is read.
    #[test]
    fn a_general_fallback_serves_the_kana_family_too() {
        let fonts = [lazy("bold", true, None), lazy("first", false, Some(Some(bundled()))), lazy("second", false, None)];
        let ctx = egui::Context::default();
        fonts.iter().for_each(|f| ctx.add_font_provider(f.clone()));
        let _ = ctx.run_ui(Default::default(), |_| {});
        assert!(ctx.fonts_mut(|f| f.has_glyph(&font(KANA, 12.0), 'a')));
        assert!(fonts[0].data.get().is_some_and(|d| d.is_none()), "asked first; not on this PC");
        assert!(fonts[2].data.get().is_none(), "never read");
    }

    /// Beside Grenze Gotisch a fallback is set to fit, from the same bytes,
    /// and everywhere else as it is.
    #[test]
    fn a_fallback_has_its_own_size_in_a_file_name() {
        let lazy = lazy("cjk", false, Some(Some(bundled())));
        let ask = |family: FontFamily| lazy.font_for(&FallbackRequest { cluster: "太", family: &family }).unwrap();
        let (plain, name) = (ask(FontFamily::Proportional), ask(FontFamily::Name(NAMES.into())));
        assert_eq!((plain.data.tweak.scale, plain.data.tweak.y_offset), (1.0, 0.0));
        assert_eq!((name.data.tweak.scale, name.data.tweak.y_offset), (0.9, 2.0));
        assert_ne!(plain.name, name.name, "egui would take the one for the other");
        assert_eq!(ask(FontFamily::Name(FOUND.into())).name, name.name);
        assert!(Arc::ptr_eq(&plain.data.font, &name.data.font), "read once, held once");
    }

    /// The names' two weights are two weights, and nothing but the names and
    /// the heading has a face of its own.
    #[test]
    fn a_match_is_heavier_than_its_name() {
        let ctx = egui::Context::default();
        install(&ctx);
        let _ = ctx.run_ui(Default::default(), |_| {});
        let width = |font: FontId| ctx.fonts_mut(|f| f.layout_no_wrap("Footstep gravel".into(), font, egui::Color32::WHITE).size().x);
        let (name, found) = (width(font(NAMES, 14.0)), width(font(FOUND, 14.0)));
        assert!(found > name + 1.0, "{name} and {found} points wide");
        let first = |family: FontFamily| ctx.fonts(|f| f.definitions().families[&family][0].clone());
        assert_eq!([NAMES, FOUND, HEADING].map(|f| first(FontFamily::Name(f.into()))), [NAMES, FOUND, HEADING]);
        for family in [FontFamily::Proportional, FontFamily::Name(LIGHT.into())] {
            assert!(![NAMES, FOUND, HEADING].contains(&first(family.clone()).as_str()), "{family:?}");
        }
    }
}
