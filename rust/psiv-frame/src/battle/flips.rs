/// The only flipped window words the battle planes draw, on line 3.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum FlippedWord {
    /// `$6E6` mirrored: a command list's arrow to the rows after it.
    ListArrowAhead,
    /// `$6F4` upside down: the foot of a status separator column.
    SeparatorFoot,
}

impl FlippedWord {
    pub const ALL: [FlippedWord; 2] = [FlippedWord::ListArrowAhead, FlippedWord::SeparatorFoot];

    /// The plane word: `(pattern, flip_h, flip_v)`.
    pub const fn word(self) -> (u16, bool, bool) {
        match self {
            FlippedWord::ListArrowAhead => (0x6e6, true, false),
            FlippedWord::SeparatorFoot => (0x6f4, false, true),
        }
    }
}
