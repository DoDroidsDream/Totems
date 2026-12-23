//! Use the platform UI font (Segoe UI on Windows, like native apps) and add
//! fallbacks so file names in any script render.

use eframe::egui::{self, FontData, FontDefinitions, FontFamily};
use eframe::epaint::text::{FallbackRequest, FontInsert, FontPriority, FontProvider, InsertFontFamily};
use std::sync::{Arc, OnceLock};

fn read(paths: &[&str]) -> Option<Vec<u8>> {
    paths.iter().find_map(|p| std::fs::read(p).ok())
}

/// The spectrum analyser's family, for its note names (ハ#5): a bold Japanese
/// face, then the fallbacks every family has.
pub const KANA: &str = "kana";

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
    path: &'static str,
    /// Only for `KANA`, so it's read when the analyser is first switched on.
    kana: bool,
    data: OnceLock<Option<FontData>>,
}

impl FontProvider for LazyFont {
    fn font_for(&self, request: &FallbackRequest<'_>) -> Option<FontInsert> {
        if self.kana && !matches!(request.family, FontFamily::Name(name) if **name == *KANA) {
            return None;
        }
        let data = self.data.get_or_init(|| std::fs::read(self.path).ok().map(FontData::from_owned)).clone()?;
        // egui checks the glyph and asks the next provider if it's missing,
        // so the fallback order is kept. It also adds the font to the family
        // it asked for, so `KANA` needn't be among the general ones.
        let families = if self.kana {
            vec![FontFamily::Name(KANA.into())]
        } else {
            vec![FontFamily::Proportional, FontFamily::Name("bold".into()), FontFamily::Name("light".into())]
        };
        let families = families.into_iter().map(|family| InsertFontFamily { family, priority: FontPriority::Lowest }).collect();
        Some(FontInsert::new(&self.name, data, families))
    }
}

/// Installs fonts; returns true if a bold face is available.
pub fn install(ctx: &egui::Context) -> bool {
    let mut defs = FontDefinitions::default();

    // `fallbacks` load at startup; `lazy` ones (CJK) on first use, in order.
    #[cfg(windows)]
    let (regular, bold, fallbacks, lazy): (&[&str], &[&str], &[&str], &[&'static str]) = (
        &["C:\\Windows\\Fonts\\segoeui.ttf"],
        // Semibold, not Bold: Bold read too thick and bright for matches.
        &["C:\\Windows\\Fonts\\seguisb.ttf", "C:\\Windows\\Fonts\\segoeuib.ttf"],
        &["C:\\Windows\\Fonts\\seguisym.ttf"],
        &["C:\\Windows\\Fonts\\msyh.ttc", "C:\\Windows\\Fonts\\YuGothM.ttc", "C:\\Windows\\Fonts\\malgun.ttf"],
    );
    #[cfg(target_os = "macos")]
    let (regular, bold, fallbacks, lazy): (&[&str], &[&str], &[&str], &[&'static str]) = (
        &["/System/Library/Fonts/Supplemental/Arial.ttf"],
        &["/System/Library/Fonts/Supplemental/Arial Bold.ttf"],
        &[],
        &["/System/Library/Fonts/Hiragino Sans GB.ttc", "/System/Library/Fonts/AppleSDGothicNeo.ttc"],
    );
    #[cfg(all(unix, not(target_os = "macos")))]
    let (regular, bold, fallbacks, lazy): (&[&str], &[&str], &[&str], &[&'static str]) = (
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans.ttf",
        ],
        &[
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Bold.ttf",
            "/usr/share/fonts/dejavu/DejaVuSans-Bold.ttf",
        ],
        &[],
        &[
            "/usr/share/fonts/opentype/noto/NotoSansCJK-Regular.ttc",
            "/usr/share/fonts/noto-cjk/NotoSansCJK-Regular.ttc",
        ],
    );

    let mut prop: Vec<String> = Vec::new();
    if let Some(b) = read(regular) {
        defs.font_data.insert("ui".into(), Arc::new(FontData::from_owned(b)));
        prop.push("ui".into());
    }
    let defaults = defs.families.get(&FontFamily::Proportional).cloned().unwrap_or_default();
    for (i, p) in fallbacks.iter().enumerate() {
        if let Ok(b) = std::fs::read(p) {
            let key = format!("fallback{i}");
            defs.font_data.insert(key.clone(), Arc::new(FontData::from_owned(b)));
            prop.push(key);
        }
    }
    let mut family = prop.clone();
    family.extend(defaults.iter().cloned());
    // Keep the bundled font for symbols (▶ ⏸ ⏶) after the UI font.
    if !prop.is_empty() {
        family.retain(|f| f != "ui");
        family.insert(0, "ui".into());
    }
    defs.families.insert(FontFamily::Proportional, family.clone());

    let has_bold = if let Some(b) = read(bold) {
        defs.font_data.insert("ui-bold".into(), Arc::new(FontData::from_owned(b)));
        let mut bf = vec!["ui-bold".to_string()];
        bf.extend(family.iter().filter(|f| *f != "ui").cloned());
        defs.families.insert(FontFamily::Name("bold".into()), bf);
        true
    } else {
        false
    };
    // A lighter face for buttons and window titles: regular Segoe UI reads
    // too bold there, light on dark.
    #[cfg(windows)]
    let light: &[&str] = &["C:\\Windows\\Fonts\\segoeuisl.ttf"];
    #[cfg(not(windows))]
    let light: &[&str] = &[];
    let mut lf = family.clone();
    if let Some(b) = read(light) {
        defs.font_data.insert("ui-light".into(), Arc::new(FontData::from_owned(b)));
        lf.retain(|f| f != "ui");
        lf.insert(0, "ui-light".into());
    }
    defs.families.insert(FontFamily::Name("light".into()), lf);

    ctx.set_fonts(defs);
    // Asked in this order, so the bold Japanese face comes first for `KANA`.
    let kana = KANA_FONTS.iter().map(|path| (path, true));
    for (i, (path, kana)) in kana.chain(lazy.iter().map(|path| (path, false))).enumerate() {
        ctx.add_font_provider(Arc::new(LazyFont { name: format!("lazy{i}"), path, kana, data: OnceLock::new() }));
    }
    has_bold
}

#[cfg(test)]
mod tests {
    use super::*;

    /// With none of the bold Japanese faces on the PC, the first general
    /// fallback that has the character is used, and no other is read.
    #[test]
    fn a_general_fallback_serves_the_kana_family_too() {
        let bundled = FontDefinitions::default().font_data["Ubuntu-Light"].as_ref().clone();
        let font = |name: &str, kana, data: Option<Option<FontData>>| {
            let cell = OnceLock::new();
            data.into_iter().for_each(|d| _ = cell.set(d));
            Arc::new(LazyFont { name: name.into(), path: "no such file", kana, data: cell })
        };
        let fonts = [font("bold", true, None), font("first", false, Some(Some(bundled))), font("second", false, None)];
        let ctx = egui::Context::default();
        fonts.iter().for_each(|f| ctx.add_font_provider(f.clone()));
        let _ = ctx.run_ui(Default::default(), |_| {});
        let id = egui::FontId::new(12.0, FontFamily::Name(KANA.into()));
        assert!(ctx.fonts_mut(|f| f.has_glyph(&id, 'a')));
        assert!(fonts[0].data.get().is_some_and(|d| d.is_none()), "asked first; not on this PC");
        assert!(fonts[2].data.get().is_none(), "never read");
    }
}
