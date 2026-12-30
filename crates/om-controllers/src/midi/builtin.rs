//! The controller maps that ship inside the binary.

/// A shipped map: the file name its copy gets, the words that offer it, and its text.
#[derive(Clone, Copy, Debug)]
pub struct BuiltinMap {
    pub file: &'static str,
    pub label: &'static str,
    pub json: &'static str,
}

pub const BUILTIN_MAPS: [BuiltinMap; 2] = [
    BuiltinMap {
        file: "generic_2deck_4ch_mixer.json",
        label: "Generic 2-deck, 4-channel mixer",
        json: include_str!("../../../../resources/controllers/generic_2deck_4ch_mixer.json"),
    },
    BuiltinMap {
        file: "generic_8knob_8pad.json",
        label: "Generic 8 knobs, 8 pads",
        json: include_str!("../../../../resources/controllers/generic_8knob_8pad.json"),
    },
];
