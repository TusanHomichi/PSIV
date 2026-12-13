//! Battle palettes as parsed out of the enemy art table.
use super::window_lines::WindowLines;
use psiv_data::EnemyPaletteFileLayout;
use std::collections::BTreeMap;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnemyPaletteLayout {
    pub first_table_index: usize,
    pub fixed_colors: BTreeMap<usize, u16>,
    pub ui_color_14: u16,
    pub index_15_by_line: BTreeMap<u8, u16>,
}

pub fn parse_word(text: &str) -> Result<u16, String> {
    let digits = text
        .strip_prefix("0x")
        .or_else(|| text.strip_prefix("0X"))
        .unwrap_or(text);
    u16::from_str_radix(digits, 16).map_err(|e| format!("invalid CRAM word {text:?}: {e}"))
}

impl TryFrom<EnemyPaletteFileLayout> for EnemyPaletteLayout {
    type Error = String;
    fn try_from(layout: EnemyPaletteFileLayout) -> Result<Self, Self::Error> {
        let EnemyPaletteFileLayout {
            first_table_index,
            fixed_colors: fixed_color_words,
            ui_color_14,
            index_15_by_cram_line: index_15_words,
        } = layout;
        let fixed_colors = fixed_color_words
            .iter()
            .map(|(index, word)| {
                let index = index
                    .parse::<usize>()
                    .map_err(|e| format!("invalid enemy palette index {index:?}: {e}"))?;
                Ok((index, parse_word(word)?))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;
        let index_15_by_line = index_15_words
            .iter()
            .map(|(line, word)| {
                let line = line
                    .parse::<u8>()
                    .map_err(|e| format!("invalid enemy CRAM line {line:?}: {e}"))?;
                Ok((line, parse_word(word)?))
            })
            .collect::<Result<BTreeMap<_, _>, String>>()?;

        Ok(Self {
            first_table_index,
            fixed_colors,
            ui_color_14: parse_word(&ui_color_14)?,
            index_15_by_line,
        })
    }
}

impl EnemyPaletteLayout {
    /// The on-foot battle's lines for the window and font art: index 14 is
    /// `UI_COLOR_14` on lines 0 to 2, and index 15 the ink the menu font and
    /// the HP/TP labels take on each line, the layout's per-line words
    /// (`ps4.asm:7654`, `loc_7634`).
    pub fn window_lines(&self) -> WindowLines {
        let word = |line: u8| self.index_15_by_line.get(&line).copied().unwrap_or(0x0EEE);
        WindowLines::on_foot(self.ui_color_14, [word(0), word(1), word(2)])
    }
}
