//! `cargo run -p xtask -- smufl <Bravura.otf> [OFL.txt]`: the glyph table
//! the catalogue's `score()` engraves with, written to standard output as
//! Soli — a function, `smufl_glyph_table()`, because the spec tooling copies
//! definitions and never a module's constants. The licence, when given, is
//! carried in the file as comments, so the outlines never travel without it.
//!
//! A canvas fill (03 §1.1, kind `5`) is the only way a server can put a
//! notehead on the screen at the size and the place the engraving wants:
//! `text` comes in eight sizes and on a coarse grid. So the outlines travel
//! as fills, and this is where they come from — read once from a SMuFL font,
//! in **staff spaces** (SMuFL's em is four of them), y pointing down the
//! screen, rounded to a thousandth. The face itself never ships.
//!
//! The stem anchors are copied from the font's own metadata
//! (`Bravura.json`, `glyphsWithAnchors`) rather than parsed from it: there
//! are nine, they are what the engraver joins a stem to, and a parser for a
//! file this task reads once would be more code than the numbers.
//!
//! A face that is not SMuFL but names its glyphs — Emmentaler, LilyPond's
//! own, which is what the catalogue ships since it simply looked better
//! beside LilyPond — is read by those names ([`NAMED`]) and written under the
//! SMuFL ones, so the engraver cannot tell. Its time-signature digits stand
//! on their baseline where SMuFL's are centred, so they are moved down a
//! space; and having no anchors, its noteheads get the engraver's: the stem
//! meets the head at its edge, 0.168 of a space off centre.

use std::fmt::Write as _;

/// A named point on a glyph, in staff spaces, y up as SMuFL writes it.
type Anchor = (&'static str, f32, f32);

/// SMuFL name, codepoint, and the stem anchors the engraver needs.
const GLYPHS: &[(&str, char, &[Anchor])] = &[
    ("noteheadWhole", '\u{E0A2}', &[]),
    ("noteheadDoubleWhole", '\u{E0A0}', &[]),
    ("noteheadHalf", '\u{E0A3}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadBlack", '\u{E0A4}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("gClef", '\u{E050}', &[]),
    ("cClef", '\u{E05C}', &[]),
    ("fClef", '\u{E062}', &[]),
    ("timeSig0", '\u{E080}', &[]),
    ("timeSig1", '\u{E081}', &[]),
    ("timeSig2", '\u{E082}', &[]),
    ("timeSig3", '\u{E083}', &[]),
    ("timeSig4", '\u{E084}', &[]),
    ("timeSig5", '\u{E085}', &[]),
    ("timeSig6", '\u{E086}', &[]),
    ("timeSig7", '\u{E087}', &[]),
    ("timeSig8", '\u{E088}', &[]),
    ("timeSig9", '\u{E089}', &[]),
    ("timeSigCommon", '\u{E08A}', &[]),
    ("timeSigCutCommon", '\u{E08B}', &[]),
    ("timeSigPlus", '\u{E08C}', &[]),
    ("augmentationDot", '\u{E1E7}', &[]),
    ("flag8thUp", '\u{E240}', &[("stemUpNW", 0.0, -0.04)]),
    ("flag8thDown", '\u{E241}', &[("stemDownSW", 0.0, 0.132)]),
    ("flag16thUp", '\u{E242}', &[("stemUpNW", 0.0, -0.088)]),
    ("flag16thDown", '\u{E243}', &[("stemDownSW", 0.0, 0.128)]),
    ("flag32ndUp", '\u{E244}', &[("stemUpNW", 0.0, 0.376)]),
    ("flag32ndDown", '\u{E245}', &[("stemDownSW", 0.0, -0.448)]),
    ("flag64thUp", '\u{E246}', &[("stemUpNW", 0.0, 0.376)]),
    ("flag64thDown", '\u{E247}', &[("stemDownSW", 0.0, -0.448)]),
    ("flag128thUp", '\u{E248}', &[("stemUpNW", 0.0, 0.376)]),
    ("flag128thDown", '\u{E249}', &[("stemDownSW", 0.0, -0.448)]),
    ("accidentalFlat", '\u{E260}', &[]),
    ("accidentalNatural", '\u{E261}', &[]),
    ("accidentalSharp", '\u{E262}', &[]),
    ("accidentalDoubleSharp", '\u{E263}', &[]),
    ("accidentalDoubleFlat", '\u{E264}', &[]),
    ("restDoubleWhole", '\u{E4E2}', &[]),
    ("restWhole", '\u{E4E3}', &[]),
    ("restHalf", '\u{E4E4}', &[]),
    ("restQuarter", '\u{E4E5}', &[]),
    ("rest8th", '\u{E4E6}', &[]),
    ("rest16th", '\u{E4E7}', &[]),
    ("rest32nd", '\u{E4E8}', &[]),
    ("rest64th", '\u{E4E9}', &[]),
    ("rest128th", '\u{E4EA}', &[]),
    // Dynamics and articulations.
    ("dynamicPiano", '\u{E520}', &[]),
    ("dynamicMezzo", '\u{E521}', &[]),
    ("dynamicForte", '\u{E522}', &[]),
    ("dynamicRinforzando", '\u{E523}', &[]),
    ("dynamicSforzando", '\u{E524}', &[]),
    ("dynamicZ", '\u{E525}', &[]),
    ("dynamicNiente", '\u{E526}', &[]),
    ("articStaccatoAbove", '\u{E4A2}', &[]),
    ("articAccentAbove", '\u{E4A0}', &[]),
    ("articTenutoAbove", '\u{E4A4}', &[]),
    ("articMarcatoAbove", '\u{E4AC}', &[]),
    ("articMarcatoBelow", '\u{E4AD}', &[]),
    ("articStaccatissimoAbove", '\u{E4A6}', &[]),
    ("articStaccatissimoBelow", '\u{E4A7}', &[]),
    ("articTenutoStaccatoAbove", '\u{E4B2}', &[]),
    ("articTenutoStaccatoBelow", '\u{E4B3}', &[]),
    ("fermataAbove", '\u{E4C0}', &[]),
    ("fermataBelow", '\u{E4C1}', &[]),
    // The ends of a staff group's bracket.
    ("bracketTop", '\u{E003}', &[]),
    ("bracketBottom", '\u{E004}', &[]),
    // Protocol 11's: a percussion staff's clef and a tablature's, the
    // ornaments, an arpeggio's wiggle, segno and coda, the slash of an
    // acciaccatura, a drum's heads and the hi-hat's open and closed signs.
    ("unpitchedPercussionClef1", '\u{E069}', &[]),
    ("6stringTabClef", '\u{E06D}', &[]),
    ("ornamentTrill", '\u{E566}', &[]),
    ("ornamentShortTrill", '\u{E56C}', &[]),
    ("ornamentMordent", '\u{E56D}', &[]),
    ("ornamentTurn", '\u{E567}', &[]),
    ("wiggleArpeggiatoUp", '\u{EAA9}', &[]),
    ("segno", '\u{E047}', &[]),
    ("coda", '\u{E048}', &[]),
    ("graceNoteSlashStemUp", '\u{E564}', &[]),
    ("graceNoteSlashStemDown", '\u{E565}', &[]),
    ("noteheadXWhole", '\u{E0A7}', &[]),
    ("noteheadXHalf", '\u{E0A8}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadXBlack", '\u{E0A9}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadCircleX", '\u{E0B3}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("brassMuteOpen", '\u{E5E7}', &[]),
    ("keyboardPedalPed", '\u{E650}', &[]),
    ("keyboardPedalUp", '\u{E655}', &[]),
    // A clef changed in the middle of a bar, smaller; a breath, a caesura,
    // the bowings, a harmonic's circle, the espressivo (SMuFL's messa di
    // voce is its shape) and a reminder accidental's parentheses.
    ("gClefChange", '\u{E07A}', &[]),
    ("cClefChange", '\u{E07B}', &[]),
    ("fClefChange", '\u{E07C}', &[]),
    ("breathMarkComma", '\u{E4CE}', &[]),
    ("caesura", '\u{E4D1}', &[]),
    ("stringsUpBow", '\u{E612}', &[]),
    ("stringsDownBow", '\u{E610}', &[]),
    ("stringsHarmonic", '\u{E614}', &[]),
    ("dynamicMessaDiVoce", '\u{E540}', &[]),
    ("accidentalParensLeft", '\u{E26A}', &[]),
    ("accidentalParensRight", '\u{E26B}', &[]),
    ("brassMuteClosed", '\u{E5E5}', &[]),
    // `\override NoteHead.style`: LilyPond's diamond, triangle, slash and
    // harmonic heads.
    ("noteheadDiamondWhole", '\u{E0D8}', &[]),
    ("noteheadDiamondHalf", '\u{E0D9}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadDiamondBlack", '\u{E0DB}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadTriangleUpWhole", '\u{E0BB}', &[]),
    ("noteheadTriangleUpHalf", '\u{E0BC}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadTriangleUpBlack", '\u{E0BE}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadSlashWhiteWhole", '\u{E102}', &[]),
    ("noteheadSlashWhiteHalf", '\u{E103}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadSlashVerticalEnds", '\u{E100}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    ("noteheadDiamondWhite", '\u{E0DD}', &[]),
    ("noteheadDiamondBlackWide", '\u{E0DC}', &[("stemUpSE", 1.18, 0.168), ("stemDownNW", 0.0, -0.168)]),
    // Score #1026: the other ornaments and fermatas, the snap pizzicato,
    // an arpeggio's arrow heads and the lyric elision's tie.
    ("ornamentTurnInverted", '\u{E568}', &[]),
    ("ornamentTremblement", '\u{E56E}', &[]),
    ("ornamentPrecompTrillWithMordent", '\u{E5BD}', &[]),
    ("ornamentPrecompSlideTrillDAnglebert", '\u{E5B5}', &[]),
    ("ornamentPrecompAppoggTrill", '\u{E5B2}', &[]),
    ("fermataVeryShortAbove", '\u{E4C2}', &[]),
    ("fermataVeryShortBelow", '\u{E4C3}', &[]),
    ("fermataShortAbove", '\u{E4C4}', &[]),
    ("fermataShortBelow", '\u{E4C5}', &[]),
    ("fermataLongAbove", '\u{E4C6}', &[]),
    ("fermataLongBelow", '\u{E4C7}', &[]),
    ("fermataVeryLongAbove", '\u{E4C8}', &[]),
    ("fermataVeryLongBelow", '\u{E4C9}', &[]),
    ("fermataLongHenzeAbove", '\u{E4CA}', &[]),
    ("fermataLongHenzeBelow", '\u{E4CB}', &[]),
    ("fermataShortHenzeAbove", '\u{E4CC}', &[]),
    ("fermataShortHenzeBelow", '\u{E4CD}', &[]),
    ("pluckedSnapPizzicatoAbove", '\u{E631}', &[]),
    ("wiggleArpeggiatoUpArrow", '\u{EAAD}', &[]),
    ("wiggleArpeggiatoDownArrow", '\u{EAAE}', &[]),
    ("lyricsElision", '\u{E551}', &[]),
    ("lyricsElisionNarrow", '\u{E550}', &[]),
];

/// The same glyphs in a face that names them (Emmentaler): the SMuFL name,
/// the face's own, and how far the outline moves down, in staff spaces.
const NAMED: &[(&str, &str, f32)] = &[
    ("noteheadWhole", "noteheads.s0", 0.0),
    ("noteheadDoubleWhole", "noteheads.sM1", 0.0),
    ("noteheadHalf", "noteheads.s1", 0.0),
    ("noteheadBlack", "noteheads.s2", 0.0),
    ("gClef", "clefs.G", 0.0),
    ("cClef", "clefs.C", 0.0),
    ("fClef", "clefs.F", 0.0),
    ("timeSig0", "zero", 1.0),
    ("timeSig1", "one", 1.0),
    ("timeSig2", "two", 1.0),
    ("timeSig3", "three", 1.0),
    ("timeSig4", "four", 1.0),
    ("timeSig5", "five", 1.0),
    ("timeSig6", "six", 1.0),
    ("timeSig7", "seven", 1.0),
    ("timeSig8", "eight", 1.0),
    ("timeSig9", "nine", 1.0),
    ("timeSigCommon", "timesig.C44", 0.0),
    ("timeSigCutCommon", "timesig.C22", 0.0),
    ("timeSigPlus", "plus", 1.0),
    ("augmentationDot", "dots.dot", 0.0),
    ("flag8thUp", "flags.u3", 0.0),
    ("flag8thDown", "flags.d3", 0.0),
    ("flag16thUp", "flags.u4", 0.0),
    ("flag16thDown", "flags.d4", 0.0),
    ("flag32ndUp", "flags.u5", 0.0),
    ("flag32ndDown", "flags.d5", 0.0),
    ("flag64thUp", "flags.u6", 0.0),
    ("flag64thDown", "flags.d6", 0.0),
    ("flag128thUp", "flags.u7", 0.0),
    ("flag128thDown", "flags.d7", 0.0),
    ("accidentalFlat", "accidentals.flat", 0.0),
    ("accidentalNatural", "accidentals.natural", 0.0),
    ("accidentalSharp", "accidentals.sharp", 0.0),
    ("accidentalDoubleSharp", "accidentals.doublesharp", 0.0),
    ("accidentalDoubleFlat", "accidentals.flatflat", 0.0),
    ("restDoubleWhole", "rests.M1", 0.0),
    ("restWhole", "rests.0", 0.0),
    ("restHalf", "rests.1", 0.0),
    ("restQuarter", "rests.2", 0.0),
    ("rest8th", "rests.3", 0.0),
    ("rest16th", "rests.4", 0.0),
    ("rest32nd", "rests.5", 0.0),
    ("rest64th", "rests.6", 0.0),
    ("rest128th", "rests.7", 0.0),
    // Dynamics, the face's own letters, and articulations.
    ("dynamicPiano", "p", 0.0),
    ("dynamicMezzo", "m", 0.0),
    ("dynamicForte", "f", 0.0),
    ("dynamicRinforzando", "r", 0.0),
    ("dynamicSforzando", "s", 0.0),
    ("dynamicZ", "z", 0.0),
    ("dynamicNiente", "n", 0.0),
    ("articStaccatoAbove", "scripts.staccato", 0.0),
    ("articAccentAbove", "scripts.sforzato", 0.0),
    ("articTenutoAbove", "scripts.tenuto", 0.0),
    ("articMarcatoAbove", "scripts.umarcato", 0.0),
    ("articMarcatoBelow", "scripts.dmarcato", 0.0),
    ("articStaccatissimoAbove", "scripts.ustaccatissimo", 0.0),
    ("articStaccatissimoBelow", "scripts.dstaccatissimo", 0.0),
    ("articTenutoStaccatoAbove", "scripts.dportato", 0.0),
    ("articTenutoStaccatoBelow", "scripts.uportato", 0.0),
    ("fermataAbove", "scripts.ufermata", 0.0),
    ("fermataBelow", "scripts.dfermata", 0.0),
    ("bracketTop", "brackettips.up", 0.0),
    ("bracketBottom", "brackettips.down", 0.0),
    ("unpitchedPercussionClef1", "clefs.percussion", 0.0),
    ("6stringTabClef", "clefs.tab", 0.0),
    ("ornamentTrill", "scripts.trill", 0.0),
    ("ornamentShortTrill", "scripts.prall", 0.0),
    ("ornamentMordent", "scripts.mordent", 0.0),
    ("ornamentTurn", "scripts.turn", 0.0),
    ("wiggleArpeggiatoUp", "scripts.arpeggio", 0.0),
    ("segno", "scripts.segno", 0.0),
    ("coda", "scripts.coda", 0.0),
    ("graceNoteSlashStemUp", "flags.ugrace", 0.0),
    ("graceNoteSlashStemDown", "flags.dgrace", 0.0),
    ("noteheadXWhole", "noteheads.s0cross", 0.0),
    ("noteheadXHalf", "noteheads.s1cross", 0.0),
    ("noteheadXBlack", "noteheads.s2cross", 0.0),
    ("noteheadCircleX", "noteheads.s2xcircle", 0.0),
    ("brassMuteOpen", "scripts.open", 0.0),
    ("brassMuteClosed", "scripts.stopped", 0.0),
    ("keyboardPedalPed", "pedal.Ped", 0.0),
    ("keyboardPedalUp", "pedal.*", 0.0),
    ("gClefChange", "clefs.G_change", 0.0),
    ("cClefChange", "clefs.C_change", 0.0),
    ("fClefChange", "clefs.F_change", 0.0),
    ("breathMarkComma", "scripts.rcomma", 0.0),
    ("caesura", "scripts.caesura.straight", 0.0),
    ("stringsUpBow", "scripts.upbow", 0.0),
    ("stringsDownBow", "scripts.downbow", 0.0),
    ("stringsHarmonic", "scripts.flageolet", 0.0),
    ("dynamicMessaDiVoce", "scripts.espr", 0.0),
    ("accidentalParensLeft", "accidentals.leftparen", 0.0),
    ("accidentalParensRight", "accidentals.rightparen", 0.0),
    ("noteheadDiamondWhole", "noteheads.s0diamond", 0.0),
    ("noteheadDiamondHalf", "noteheads.s1diamond", 0.0),
    ("noteheadDiamondBlack", "noteheads.s2diamond", 0.0),
    ("noteheadTriangleUpWhole", "noteheads.s0triangle", 0.0),
    ("noteheadTriangleUpHalf", "noteheads.s1triangle", 0.0),
    ("noteheadTriangleUpBlack", "noteheads.s2triangle", 0.0),
    ("noteheadSlashWhiteWhole", "noteheads.s0slash", 0.0),
    ("noteheadSlashWhiteHalf", "noteheads.s1slash", 0.0),
    ("noteheadSlashVerticalEnds", "noteheads.s2slash", 0.0),
    // A harmonic's small diamond: LilyPond's `harmonic` head, open, and
    // `harmonic-black`'s.
    ("noteheadDiamondWhite", "noteheads.s0harmonic", 0.0),
    ("noteheadDiamondBlackWide", "noteheads.s2harmonic", 0.0),
    ("ornamentTurnInverted", "scripts.reverseturn", 0.0),
    ("ornamentTremblement", "scripts.prallprall", 0.0),
    ("ornamentPrecompTrillWithMordent", "scripts.prallmordent", 0.0),
    ("ornamentPrecompSlideTrillDAnglebert", "scripts.upprall", 0.0),
    ("ornamentPrecompAppoggTrill", "scripts.lineprall", 0.0),
    ("fermataVeryShortAbove", "scripts.uveryshortfermata", 0.0),
    ("fermataVeryShortBelow", "scripts.dveryshortfermata", 0.0),
    ("fermataShortAbove", "scripts.ushortfermata", 0.0),
    ("fermataShortBelow", "scripts.dshortfermata", 0.0),
    ("fermataLongAbove", "scripts.ulongfermata", 0.0),
    ("fermataLongBelow", "scripts.dlongfermata", 0.0),
    ("fermataVeryLongAbove", "scripts.uverylongfermata", 0.0),
    ("fermataVeryLongBelow", "scripts.dverylongfermata", 0.0),
    ("fermataLongHenzeAbove", "scripts.uhenzelongfermata", 0.0),
    ("fermataLongHenzeBelow", "scripts.dhenzelongfermata", 0.0),
    ("fermataShortHenzeAbove", "scripts.uhenzeshortfermata", 0.0),
    ("fermataShortHenzeBelow", "scripts.dhenzeshortfermata", 0.0),
    ("pluckedSnapPizzicatoAbove", "scripts.snappizzicato", 0.0),
    ("wiggleArpeggiatoUpArrow", "scripts.arpeggio.arrow.1", 0.0),
    ("wiggleArpeggiatoDownArrow", "scripts.arpeggio.arrow.M1", 0.0),
    ("lyricsElision", "ties.lyric.default", 0.0),
    ("lyricsElisionNarrow", "ties.lyric.short", 0.0),
];

/// Shape-note heads (score #1026): `\aikenHeads`, `\sacredHarpHeads`,
/// `\southernHarmonyHeads`, `\funkHeads`, `\walkerHeads` and their thin
/// and minor kin. SMuFL names none of these shapes as LilyPond draws them,
/// so a face that names its glyphs writes them under its own names — the
/// `s`ymmetric head, or the one for a stem `u`p or `d`own, of each value
/// `0` (whole), `1` (half) and `2` (black) — with the engraver's stem
/// anchors; a SMuFL face has none of them.
const SHAPE_NOTES: [&str; 109] = [
    "noteheads.s0do",
    "noteheads.s1do",
    "noteheads.s2do",
    "noteheads.s0doThin",
    "noteheads.s1doThin",
    "noteheads.s2doThin",
    "noteheads.s0re",
    "noteheads.s1re",
    "noteheads.s2re",
    "noteheads.s0reThin",
    "noteheads.s1reThin",
    "noteheads.s2reThin",
    "noteheads.s0mi",
    "noteheads.s1mi",
    "noteheads.s2mi",
    "noteheads.s0miMirror",
    "noteheads.s1miMirror",
    "noteheads.s2miMirror",
    "noteheads.s0miThin",
    "noteheads.s1miThin",
    "noteheads.s2miThin",
    "noteheads.u0fa",
    "noteheads.d0fa",
    "noteheads.u1fa",
    "noteheads.d1fa",
    "noteheads.u2fa",
    "noteheads.d2fa",
    "noteheads.u0faThin",
    "noteheads.d0faThin",
    "noteheads.u1faThin",
    "noteheads.d1faThin",
    "noteheads.u2faThin",
    "noteheads.d2faThin",
    "noteheads.s0sol",
    "noteheads.s1sol",
    "noteheads.s2sol",
    "noteheads.s0la",
    "noteheads.s1la",
    "noteheads.s2la",
    "noteheads.s0laThin",
    "noteheads.s1laThin",
    "noteheads.s2laThin",
    "noteheads.s0ti",
    "noteheads.s1ti",
    "noteheads.s2ti",
    "noteheads.s0tiThin",
    "noteheads.s1tiThin",
    "noteheads.s2tiThin",
    "noteheads.u0doFunk",
    "noteheads.d0doFunk",
    "noteheads.u1doFunk",
    "noteheads.d1doFunk",
    "noteheads.u2doFunk",
    "noteheads.d2doFunk",
    "noteheads.u0reFunk",
    "noteheads.d0reFunk",
    "noteheads.u1reFunk",
    "noteheads.d1reFunk",
    "noteheads.u2reFunk",
    "noteheads.d2reFunk",
    "noteheads.u0miFunk",
    "noteheads.d0miFunk",
    "noteheads.u1miFunk",
    "noteheads.d1miFunk",
    "noteheads.s2miFunk",
    "noteheads.u0faFunk",
    "noteheads.d0faFunk",
    "noteheads.u1faFunk",
    "noteheads.d1faFunk",
    "noteheads.u2faFunk",
    "noteheads.d2faFunk",
    "noteheads.s0solFunk",
    "noteheads.s1solFunk",
    "noteheads.s2solFunk",
    "noteheads.s0laFunk",
    "noteheads.s1laFunk",
    "noteheads.s2laFunk",
    "noteheads.u0tiFunk",
    "noteheads.d0tiFunk",
    "noteheads.u1tiFunk",
    "noteheads.d1tiFunk",
    "noteheads.u2tiFunk",
    "noteheads.d2tiFunk",
    "noteheads.s0doWalker",
    "noteheads.u1doWalker",
    "noteheads.d1doWalker",
    "noteheads.u2doWalker",
    "noteheads.d2doWalker",
    "noteheads.s0reWalker",
    "noteheads.u1reWalker",
    "noteheads.d1reWalker",
    "noteheads.u2reWalker",
    "noteheads.d2reWalker",
    "noteheads.s0miWalker",
    "noteheads.s1miWalker",
    "noteheads.s2miWalker",
    "noteheads.s0faWalker",
    "noteheads.u1faWalker",
    "noteheads.d1faWalker",
    "noteheads.u2faWalker",
    "noteheads.d2faWalker",
    "noteheads.s0laWalker",
    "noteheads.s1laWalker",
    "noteheads.s2laWalker",
    "noteheads.s0tiWalker",
    "noteheads.u1tiWalker",
    "noteheads.d1tiWalker",
    "noteheads.u2tiWalker",
    "noteheads.d2tiWalker",
];

/// Where a named face's flag meets its stem: its origin is a little in from
/// the stem's outer edge.
const NAMED_FLAG_X: f32 = -0.064;

/// How far off centre a stem meets a notehead, for a face with no anchors.
const NAMED_STEM_Y: f32 = 0.168;

/// The outline as canvas fill commands (03 §1.1): `0` move, `1` line, `2`
/// quad, `3` cubic, `4` close — in staff spaces, y down, moved down by
/// `shift`.
struct Fill {
    per_space: f32,
    shift: f32,
    out: Vec<f32>,
}

impl Fill {
    fn pt(&mut self, x: f32, y: f32) {
        self.out.push(x / self.per_space);
        self.out.push(-y / self.per_space + self.shift);
    }
}

impl ttf_parser::OutlineBuilder for Fill {
    fn move_to(&mut self, x: f32, y: f32) {
        self.out.push(0.0);
        self.pt(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.out.push(1.0);
        self.pt(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.out.push(2.0);
        self.pt(x1, y1);
        self.pt(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.out.push(3.0);
        self.pt(x1, y1);
        self.pt(x2, y2);
        self.pt(x, y);
    }
    fn close(&mut self) {
        self.out.push(4.0);
    }
}

/// A number as Soli reads it, to a thousandth of a staff space: an integer
/// prints bare, which is what keeps a command code an `Int` on the wire.
fn num(v: f32) -> String {
    let r = (f64::from(v) * 1000.0).round() / 1000.0;
    if r == r.trunc() {
        format!("{}", r as i64)
    } else {
        format!("{r}")
    }
}

fn list(vs: &[f32]) -> String {
    vs.iter().map(|v| num(*v)).collect::<Vec<_>>().join(", ")
}

/// The raw metrics of a few glyphs, by name: how a face that is not SMuFL
/// is measured before its table is written.
pub(crate) fn probe(path: &str, names: &[String]) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| format!("{path}: {e}"))?;
    let mut s = format!("units per em {}\n", face.units_per_em());
    for name in names {
        let Some(id) = face.glyph_index_by_name(name) else {
            let _ = writeln!(s, "{name}: no such glyph");
            continue;
        };
        let bbox = face.glyph_bounding_box(id);
        let advance = face.glyph_hor_advance(id);
        let _ = writeln!(s, "{name}: bbox {bbox:?} advance {advance:?}");
    }
    Ok(s)
}

/// The scripts SMuFL has no sure sign for (score #1039): the ornaments with
/// a hook before or after them, Haydn's turn and the turn struck through,
/// the half-open signs, an organist's heels and toes, the thumb, and the
/// signs of mensural and Gregorian music. As the shape notes, a face that
/// names its glyphs writes them under its own names; a SMuFL face has none.
const SCRIPT_SIGNS: [&str; 22] = [
    "scripts.upmordent",
    "scripts.downmordent",
    "scripts.downprall",
    "scripts.prallup",
    "scripts.pralldown",
    "scripts.haydnturn",
    "scripts.slashturn",
    "scripts.halfopen",
    "scripts.halfopenvertical",
    "scripts.upedalheel",
    "scripts.dpedalheel",
    "scripts.upedaltoe",
    "scripts.dpedaltoe",
    "scripts.thumb",
    "scripts.usignumcongruentiae",
    "scripts.dsignumcongruentiae",
    "scripts.uaccentus",
    "scripts.circulus",
    "scripts.ictus",
    "scripts.usemicirculus",
    "scripts.dsemicirculus",
    "scripts.varcoda",
];

/// Write the table for the face at `path`, or say why not.
/// The braces kept from a brace face: every tenth of LilyPond's 576, from
/// one about seven spaces tall to one about forty-eight — a piano staff's
/// range; the engraver takes the nearest and stretches it the rest.
const BRACES: std::ops::RangeInclusive<u32> = 10..=45;

pub(crate) fn run(path: &str, licence: Option<&str>, braces: Option<&str>) -> Result<String, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| format!("{path}: {e}"))?;
    let per_space = f32::from(face.units_per_em()) / 4.0;
    let name = face.names().into_iter().find(|n| n.name_id == ttf_parser::name_id::FULL_NAME && n.is_unicode()).and_then(|n| n.to_string()).unwrap_or_else(|| "the face".to_owned());
    let mut s = String::new();
    let _ = writeln!(s, "# SMuFL glyph outlines for `score()`, in staff spaces, y down.");
    let _ = writeln!(s, "#");
    let _ = writeln!(s, "# GENERATED by `cargo run -p xtask -- smufl <font.otf> <OFL.txt> [<brace.otf>]` from");
    let _ = writeln!(s, "# {name}. Do not edit by hand.");
    let _ = writeln!(s, "#");
    let _ = writeln!(s, "# Each glyph: `fill` (canvas fill commands, 03 §1.1 kind 5, without the");
    let _ = writeln!(s, "# kind and the colour), `advance`, `bbox` [x0, y0, x1, y1], and the stem");
    let _ = writeln!(s, "# anchors the font's metadata gives it.");
    let named = face.glyph_index_by_name("noteheads.s2").is_some();
    if named {
        let _ = writeln!(s, "#");
        let _ = writeln!(s, "# The face is not SMuFL: its glyphs are found by their own names and keyed");
        let _ = writeln!(s, "# here by the SMuFL ones, its time-signature digits are moved to sit");
        let _ = writeln!(s, "# centred on their origin as SMuFL's do, and the stem anchors are the");
        let _ = writeln!(s, "# engraver's, at each notehead's edge.");
    }
    if let Some(licence) = licence {
        let text = std::fs::read_to_string(licence).map_err(|e| format!("{licence}: {e}"))?;
        let _ = writeln!(s, "#");
        let _ = writeln!(s, "# The outlines are the font's, and come under its licence:");
        let _ = writeln!(s, "#");
        for line in text.lines() {
            let line = line.trim_end();
            let _ = writeln!(s, "{}", if line.is_empty() { "#".to_owned() } else { format!("#   {line}") });
        }
    }
    let _ = writeln!(s, "def smufl_glyph_table()");
    let _ = writeln!(s, "  {{");
    let mut rows = Vec::new();
    for (glyph, cp, anchors) in GLYPHS {
        let (id, shift) = if named {
            let &(_, own, shift) = NAMED.iter().find(|entry| entry.0 == *glyph).ok_or_else(|| format!("no name for {glyph}"))?;
            (face.glyph_index_by_name(own).ok_or_else(|| format!("{path}: no glyph named {own}"))?, shift)
        } else {
            (face.glyph_index(*cp).ok_or_else(|| format!("{path}: no glyph for {glyph} (U+{:04X})", u32::from(*cp)))?, 0.0)
        };
        let mut fill = Fill { per_space, shift, out: Vec::new() };
        let bbox = face.outline_glyph(id, &mut fill).ok_or_else(|| format!("{path}: {glyph} has no outline"))?;
        let advance = face.glyph_hor_advance(id).map_or(0.0, |a| f32::from(a) / per_space);
        let bbox = [f32::from(bbox.x_min) / per_space, -f32::from(bbox.y_max) / per_space + shift, f32::from(bbox.x_max) / per_space, -f32::from(bbox.y_min) / per_space + shift];
        let own_anchors: Vec<Anchor> = if !named {
            anchors.to_vec()
        } else if glyph.starts_with("notehead") && !anchors.is_empty() {
            vec![("stemUpSE", advance, NAMED_STEM_Y), ("stemDownNW", 0.0, -NAMED_STEM_Y)]
        } else if glyph.starts_with("flag") {
            anchors.iter().map(|(k, _, _)| (*k, NAMED_FLAG_X, 0.0)).collect()
        } else {
            Vec::new()
        };
        let anchors = own_anchors.iter().map(|(k, x, y)| format!("\"{k}\": [{}, {}]", num(*x), num(-*y))).collect::<Vec<_>>().join(", ");
        rows.push(format!("    \"{glyph}\": {{\"advance\": {}, \"bbox\": [{}], \"anchors\": {{{anchors}}}, \"fill\": [{}]}}", num(advance), list(&bbox), list(&fill.out)));
    }
    if named {
        for own in SHAPE_NOTES {
            let id = face.glyph_index_by_name(own).ok_or_else(|| format!("{path}: no glyph named {own}"))?;
            let mut fill = Fill { per_space, shift: 0.0, out: Vec::new() };
            let bbox = face.outline_glyph(id, &mut fill).ok_or_else(|| format!("{path}: {own} has no outline"))?;
            let advance = face.glyph_hor_advance(id).map_or(0.0, |a| f32::from(a) / per_space);
            let bbox = [f32::from(bbox.x_min) / per_space, -f32::from(bbox.y_max) / per_space, f32::from(bbox.x_max) / per_space, -f32::from(bbox.y_min) / per_space];
            let anchors = format!("\"stemUpSE\": [{}, {}], \"stemDownNW\": [{}, {}]", num(advance), num(-NAMED_STEM_Y), num(0.0), num(NAMED_STEM_Y));
            rows.push(format!("    \"{own}\": {{\"advance\": {}, \"bbox\": [{}], \"anchors\": {{{anchors}}}, \"fill\": [{}]}}", num(advance), list(&bbox), list(&fill.out)));
        }
    }
    if named {
        for own in SCRIPT_SIGNS {
            let id = face.glyph_index_by_name(own).ok_or_else(|| format!("{path}: no glyph named {own}"))?;
            let mut fill = Fill { per_space, shift: 0.0, out: Vec::new() };
            let bbox = face.outline_glyph(id, &mut fill).ok_or_else(|| format!("{path}: {own} has no outline"))?;
            let advance = face.glyph_hor_advance(id).map_or(0.0, |a| f32::from(a) / per_space);
            let bbox = [f32::from(bbox.x_min) / per_space, -f32::from(bbox.y_max) / per_space, f32::from(bbox.x_max) / per_space, -f32::from(bbox.y_min) / per_space];
            rows.push(format!("    \"{own}\": {{\"advance\": {}, \"bbox\": [{}], \"anchors\": {{}}, \"fill\": [{}]}}", num(advance), list(&bbox), list(&fill.out)));
        }
    }
    // A piano staff's braces, from the face that holds nothing else, keyed
    // `brace<n>` by their place in it.
    if let Some(brace_path) = braces {
        let brace_bytes = std::fs::read(brace_path).map_err(|e| format!("{brace_path}: {e}"))?;
        let brace_face = ttf_parser::Face::parse(&brace_bytes, 0).map_err(|e| format!("{brace_path}: {e}"))?;
        let brace_space = f32::from(brace_face.units_per_em()) / 4.0;
        for tenth in BRACES {
            let own = format!("brace{}", tenth * 10);
            let id = brace_face.glyph_index_by_name(&own).ok_or_else(|| format!("{brace_path}: no glyph named {own}"))?;
            let mut fill = Fill { per_space: brace_space, shift: 0.0, out: Vec::new() };
            let bbox = brace_face.outline_glyph(id, &mut fill).ok_or_else(|| format!("{brace_path}: {own} has no outline"))?;
            let advance = brace_face.glyph_hor_advance(id).map_or(0.0, |a| f32::from(a) / brace_space);
            let bbox = [f32::from(bbox.x_min) / brace_space, -f32::from(bbox.y_max) / brace_space, f32::from(bbox.x_max) / brace_space, -f32::from(bbox.y_min) / brace_space];
            rows.push(format!("    \"{own}\": {{\"advance\": {}, \"bbox\": [{}], \"anchors\": {{}}, \"fill\": [{}]}}", num(advance), list(&bbox), list(&fill.out)));
        }
    }
    let _ = writeln!(s, "{}", rows.join(",\n"));
    let _ = writeln!(s, "  }}");
    let _ = writeln!(s, "end");
    Ok(s)
}

/// The characters a score's titles and tempo marks may use: printable
/// ASCII, the letters French needs, and the typographer's quotes and dashes.
const LETTERS_EXTRA: &str = "àâäçéèêëîïôöùûüÿœæÀÂÄÇÉÈÊËÎÏÔÖÙÛÜŒÆ«»’‘“”–—…°øØ△";

/// Every character the regular and the bold faces carry: printable ASCII
/// and the accented letters and punctuation of a French title.
fn text_chars() -> impl Iterator<Item = char> {
    (0x20u8..=0x7e).map(char::from).chain(LETTERS_EXTRA.chars())
}

/// A letter's outline in thousandths of an em, y down, as whole numbers:
/// the file carries no "0." twice a point.
struct LetterFill {
    per_em: f32,
    out: Vec<i64>,
}

/// Rounds half up, as JavaScript's `Math.round` does, so this and the
/// script the table was first made with write the same numbers.
fn round_half_up(v: f32) -> i64 {
    (f64::from(v) + 0.5).floor() as i64
}

impl LetterFill {
    fn pt(&mut self, x: f32, y: f32) {
        self.out.push(round_half_up(x * 1000.0 / self.per_em));
        self.out.push(round_half_up(-y * 1000.0 / self.per_em));
    }
}

impl ttf_parser::OutlineBuilder for LetterFill {
    fn move_to(&mut self, x: f32, y: f32) {
        self.out.push(0);
        self.pt(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.out.push(1);
        self.pt(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.out.push(2);
        self.pt(x1, y1);
        self.pt(x, y);
    }
    fn curve_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.out.push(3);
        self.pt(x1, y1);
        self.pt(x2, y2);
        self.pt(x, y);
    }
    fn close(&mut self) {
        self.out.push(4);
    }
}

fn letter_rows(path: &str, chars: &mut dyn Iterator<Item = char>) -> Result<Vec<String>, String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| format!("{path}: {e}"))?;
    let per_em = f32::from(face.units_per_em());
    let mut rows = Vec::new();
    for ch in chars {
        let Some(id) = face.glyph_index(ch).filter(|id| id.0 != 0) else { continue };
        let mut fill = LetterFill { per_em, out: Vec::new() };
        // A space has an advance and no outline: kept, with nothing to fill.
        let _ = face.outline_glyph(id, &mut fill);
        let advance = face.glyph_hor_advance(id).map_or(0, |a| round_half_up(f32::from(a) * 1000.0 / per_em));
        let key = match ch {
            '"' => "\\\"".to_owned(),
            '\\' => "\\\\".to_owned(),
            c => c.to_string(),
        };
        let numbers = fill.out.iter().map(i64::to_string).collect::<Vec<_>>().join(",");
        rows.push(format!("      \"{key}\": {{\"a\": {advance}, \"f\": [{numbers}]}}"));
    }
    Ok(rows)
}

/// `cargo run -p xtask -- letters <regular.otf> <bold.otf> <italic.otf> [licence]`:
/// the letters `score()` sets titles and tempo marks in, written as Soli —
/// `letter_glyph_table()`, a regular, a bold and an italic face keyed by
/// character: the italic numbers a tuplet, and since protocol 11 sets
/// `\markup \italic`, an ottava's "8va" and a clef's 8.
pub(crate) fn letters(regular: &str, bold: &str, italic: &str, licence: Option<&str>) -> Result<String, String> {
    let mut s = String::new();
    let _ = writeln!(s, "# Letter outlines for the text `score()` prints: titles, composers, tempo");
    let _ = writeln!(s, "# marks. In thousandths of an em, y down, the baseline at 0; `a` is the");
    let _ = writeln!(s, "# advance and `f` the canvas fill commands (03 §1.1, kind 5, without the");
    let _ = writeln!(s, "# kind and the colour). Whole numbers, so the file carries no \"0.\" twice a point.");
    let _ = writeln!(s, "#");
    let _ = writeln!(s, "# GENERATED by `cargo run -p xtask -- letters <regular.otf> <bold.otf> <italic.otf> <licence>`");
    let _ = writeln!(s, "# from TeX Gyre Schola, the face LilyPond 2.24 sets its text in. Do not");
    let _ = writeln!(s, "# edit by hand. This is a derived work of that font: a subset of its");
    let _ = writeln!(s, "# letters, re-encoded, under a name of its own as the GUST Font License");
    let _ = writeln!(s, "# asks of derived works.");
    if let Some(licence) = licence {
        let text = std::fs::read_to_string(licence).map_err(|e| format!("{licence}: {e}"))?;
        let _ = writeln!(s, "#");
        let _ = writeln!(s, "# The outlines are the font's, and come under its licence:");
        let _ = writeln!(s, "#");
        for line in text.lines() {
            let line = line.trim_end();
            let line = line.strip_prefix('%').map_or(line, |rest| rest.strip_prefix(' ').unwrap_or(rest));
            let _ = writeln!(s, "{}", if line.is_empty() { "#".to_owned() } else { format!("#   {line}") });
        }
    }
    let _ = writeln!(s, "def letter_glyph_table()");
    let _ = writeln!(s, "  {{");
    let _ = writeln!(s, "    \"regular\": {{");
    let _ = writeln!(s, "{}", letter_rows(regular, &mut text_chars())?.join(",\n"));
    let _ = writeln!(s, "    }},");
    let _ = writeln!(s, "    \"bold\": {{");
    let _ = writeln!(s, "{}", letter_rows(bold, &mut text_chars())?.join(",\n"));
    let _ = writeln!(s, "    }},");
    let _ = writeln!(s, "    \"italic\": {{");
    let _ = writeln!(s, "{}", letter_rows(italic, &mut text_chars())?.join(",\n"));
    let _ = writeln!(s, "    }}");
    let _ = writeln!(s, "  }}");
    let _ = writeln!(s, "end");
    Ok(s)
}

/// A number as the letters' tables carry it: zigzag, then seven bits a byte.
fn varint(n: i64, out: &mut Vec<u8>) {
    let mut z = ((n << 1) ^ (n >> 63)) as u64;
    loop {
        let byte = (z & 0x7f) as u8;
        z >>= 7;
        if z == 0 {
            out.push(byte);
            return;
        }
        out.push(byte | 0x80);
    }
}

/// One face's letters as `crates/eui-score/data/letters-*.bin` carries
/// them (`eui_score::glyphs`, "The letters' tables"): their count, then
/// each letter — its character, its divisor (1: whole thousandths of an
/// em), its advance, its commands, and each point as the step from the one
/// before.
fn letter_bin(path: &str, out: &mut Vec<u8>) -> Result<(), String> {
    let bytes = std::fs::read(path).map_err(|e| format!("{path}: {e}"))?;
    let face = ttf_parser::Face::parse(&bytes, 0).map_err(|e| format!("{path}: {e}"))?;
    let per_em = f32::from(face.units_per_em());
    let mut letters = Vec::new();
    for ch in text_chars() {
        let Some(id) = face.glyph_index(ch).filter(|id| id.0 != 0) else { continue };
        let mut fill = LetterFill { per_em, out: Vec::new() };
        // A space has an advance and no outline: kept, with nothing to fill.
        let _ = face.outline_glyph(id, &mut fill);
        let advance = face.glyph_hor_advance(id).map_or(0, |a| round_half_up(f32::from(a) * 1000.0 / per_em));
        letters.push((ch, advance, fill.out));
    }
    varint(letters.len() as i64, out);
    for (ch, advance, f) in letters {
        varint(i64::from(u32::from(ch)), out);
        out.push(1);
        varint(advance, out);
        let (mut cmds, mut steps) = (Vec::new(), Vec::new());
        let (mut px, mut py) = (0, 0);
        let mut i = 0;
        while i < f.len() {
            let c = f[i];
            cmds.push(c as u8);
            let args = match c {
                0 | 1 => 2,
                2 => 4,
                3 => 6,
                _ => 0,
            };
            for k in (0..args).step_by(2) {
                let (x, y) = (f.get(i + 1 + k).copied().unwrap_or(0), f.get(i + 2 + k).copied().unwrap_or(0));
                steps.push(x - px);
                steps.push(y - py);
                (px, py) = (x, y);
            }
            i += 1 + args;
        }
        varint(cmds.len() as i64, out);
        out.extend_from_slice(&cmds);
        for s in steps {
            varint(s, out);
        }
    }
    Ok(())
}

/// `cargo run -p xtask -- letters-bin <regular.otf> <bold.otf> <italic.otf> > crates/eui-score/data/letters-<family>.bin`:
/// a text family the engraver can set its words in (score #1028), its
/// regular, bold and italic faces — the characters [`text_chars`] lists, in
/// thousandths of an em, y down, the baseline at 0. The accidentals ♭ ♯ ♮
/// are Emmentaler's, not the family's: `data/accidentals.bin`, for every family.
pub(crate) fn letters_bin(regular: &str, bold: &str, italic: &str) -> Result<Vec<u8>, String> {
    let mut out = b"EUIL".to_vec();
    for path in [regular, bold, italic] {
        letter_bin(path, &mut out)?;
    }
    Ok(out)
}
