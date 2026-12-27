//! The two typefaces that Totems brings along. The files are the phone app's:
//! one copy, so both apps draw the same letters. Both are under the SIL Open
//! Font License, whose texts (`licenses\`) go wherever `Totems.exe` goes.

/// The file names: a blackletter, in any weight from 100 to 900.
pub const GRENZE_GOTISCH: &[u8] = include_bytes!("../ios/TotemsProof/Fonts/GrenzeGotisch.ttf");

/// The heading, "Totems".
pub const JACQUARD_12: &[u8] = include_bytes!("../ios/TotemsProof/Fonts/Jacquard12-Regular.ttf");

#[cfg(test)]
mod tests {
    /// What is handed on with the app is what the fonts came with.
    #[test]
    fn the_licences_handed_on_are_the_fonts_own() {
        let pairs = [
            (include_str!("../licenses/GrenzeGotisch-OFL.txt"), include_str!("../ios/TotemsProof/Fonts/GrenzeGotisch-OFL.txt")),
            (include_str!("../licenses/Jacquard12-OFL.txt"), include_str!("../ios/TotemsProof/Fonts/Jacquard12-OFL.txt")),
        ];
        for (ours, fonts) in pairs {
            assert!(ours.contains("SIL OPEN FONT LICENSE Version 1.1"));
            // (Git may give either copy the line ends of the PC it's on.)
            assert_eq!(ours.replace('\r', ""), fonts.replace('\r', ""));
        }
    }
}
