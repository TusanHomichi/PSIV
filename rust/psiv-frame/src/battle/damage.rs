//! Damage patterns loaded by the battle stage.
use std::collections::BTreeSet;

/// A damage-window plane word: `(pattern, flip_h, flip_v)`.
pub type DamageWord = (u16, bool, bool);

/// `loc_25EC`'s four frame words, `$5E4` in each flip: the block's left and
/// right columns, top then bottom.
const DAMAGE_FRAME: [DamageWord; 4] = [
    (0x5e4, false, false),
    (0x5e4, true, false),
    (0x5e4, false, true),
    (0x5e4, true, true),
];

/// `loc_25EC`'s blank pair, top and bottom: a leading digit not drawn.
const DAMAGE_BLANK: (DamageWord, DamageWord) = ((0x5e5, false, true), (0x5e5, false, false));

/// The five-by-two block `Fighter_OpenDamageWindow` writes for `amount`
/// (capped at 999), row by row: the frame either side of three digit
/// columns, the leading zeroes blank.
pub fn damage_cells(amount: u16) -> [DamageWord; 10] {
    let value = amount.min(999);
    let mut top = [DAMAGE_BLANK.0; 3];
    let mut bottom = [DAMAGE_BLANK.1; 3];
    if value >= 100 {
        (top[0], bottom[0]) = damage_digit(value / 100 % 10);
    }
    if value >= 10 {
        (top[1], bottom[1]) = damage_digit(value / 10 % 10);
    }
    (top[2], bottom[2]) = damage_digit(value % 10);
    [
        DAMAGE_FRAME[0],
        top[0],
        top[1],
        top[2],
        DAMAGE_FRAME[1],
        DAMAGE_FRAME[2],
        bottom[0],
        bottom[1],
        bottom[2],
        DAMAGE_FRAME[3],
    ]
}

/// A damage digit's top and bottom plane words: `loc_25EC`'s damage half
/// (`ps4.asm:3723-3725`), the words after its four frame words and the
/// blank pair, two per digit.
pub fn damage_digit(digit: u16) -> (DamageWord, DamageWord) {
    match digit {
        0 => ((0x5e6, false, false), (0x5e6, false, true)),
        1 => ((0x5e7, false, false), (0x5e8, false, false)),
        2 => ((0x5e9, false, false), (0x5ea, false, false)),
        3 => ((0x5eb, false, false), (0x5e9, false, true)),
        4 => ((0x5ec, false, false), (0x5ed, false, false)),
        5 => ((0x5ee, false, false), (0x5e9, false, true)),
        6 => ((0x5ef, false, false), (0x5e6, false, true)),
        7 => ((0x5f0, false, false), (0x5f1, false, false)),
        8 => ((0x5f2, false, false), (0x5e6, false, true)),
        9 => ((0x5e6, true, false), (0x5ef, true, true)),
        _ => DAMAGE_BLANK,
    }
}

/// Every word a damage window draws: the frame, the blank and each digit's
/// two ([`damage_digit`]), `$5E4`-`$5F2`. The healing half's `$5F3`-`$5FF`
/// (ink index 11) is not drawn here.
pub fn damage_words_drawn() -> BTreeSet<DamageWord> {
    let mut words: BTreeSet<DamageWord> = DAMAGE_FRAME.into_iter().collect();
    words.extend([DAMAGE_BLANK.0, DAMAGE_BLANK.1]);
    for digit in 0..10 {
        let (top, bottom) = damage_digit(digit);
        words.extend([top, bottom]);
    }
    words
}

/// The CRAM indices a damage number's patterns draw with: index 14 the
/// battle window fill, 15 the white ink and 2 the grey rule.
pub const DAMAGE_INDICES: [u8; 3] = [2, 14, 15];
