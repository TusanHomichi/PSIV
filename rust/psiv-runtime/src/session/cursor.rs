//! The menus' shared cursor rules: the cyclic row step, the two sounds a
//! window's cursor and pick write, and `FieldObj_RedCursor`'s blink,
//! `RedCursor_Main` (`ps4.asm:91868-91876`), shared by the destination menu,
//! the job board and the camp's ORDER page.
//!
//! The object's timers (`ps4.asm:141817-141843`): a restart leaves `$19`, a
//! flip reloads `$F` and an invisible stretch adds `$A`, so the cursor shows
//! for 16 updates and hides for 26 (26 shown after a restart).

/// Steps a cyclic cursor over `count` rows: forward from the last row to the
/// first, back from the first to the last. Zero rows leave it at 0.
pub(crate) fn wrap_index(current: usize, count: usize, forward: bool) -> usize {
    if count == 0 {
        return 0;
    }
    if forward {
        (current + 1) % count
    } else if current == 0 {
        count - 1
    } else {
        current - 1
    }
}

/// `SFXID_MovingCursor` (`ps4.constants.asm:1038`): `Win_UpdateCursorUpDown`
/// writes it on every Up or Down edge, a wrap included (`ps4.asm:141713`,
/// `:141724`), `Win_UpdateCursorLeftRight` on Left or Right (`:141747`,
/// `:141758`), and the battle's cursor routines likewise
/// (`Battle_UpdateRedCursor2`, `:1584`, `:1592`; `Battle_UpdateCursor`,
/// `:70646`).
pub(crate) const SFX_MOVING_CURSOR: u8 = 0xF2;
/// `SFXID_Selection` (`ps4.constants.asm:1039`): the caller of a window's
/// cursor routine writes it when Speak or Camp picks a row. Cancel, and a
/// text window waiting for its next page, write nothing.
pub(crate) const SFX_SELECTION: u8 = 0xF3;

const START_TIMER: i16 = 0x19;
const FLIP_TIMER: i16 = 0x0F;
const INVISIBLE_EXTRA: i16 = 0x0A;

/// The blink's timer; each owner keeps the visible bit it draws.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RedCursorBlink {
    timer: i16,
}

impl RedCursorBlink {
    /// The timer a freshly created cursor object starts on.
    pub(crate) const fn started() -> RedCursorBlink {
        RedCursorBlink { timer: START_TIMER }
    }

    /// The Up/Down handlers' `move.w #$19, $1C(a4); bclr #1, $2(a4)`: the
    /// cursor shows and its timer starts again.
    pub(crate) fn restart(&mut self, visible: &mut bool) {
        self.timer = START_TIMER;
        *visible = true;
    }

    /// One `RedCursor_Main` update: the timer runs down and, past zero, flips
    /// `visible`.
    pub(crate) fn tick(&mut self, visible: &mut bool) {
        self.timer -= 1;
        if self.timer < 0 {
            self.timer = FLIP_TIMER;
            *visible = !*visible;
            if !*visible {
                self.timer += INVISIBLE_EXTRA;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::RedCursorBlink;

    /// Shown for 26 updates after a restart, then hidden 26, shown 16.
    #[test]
    fn the_cursor_shows_sixteen_and_hides_twenty_six() {
        let mut blink = RedCursorBlink::started();
        let mut visible = false;
        blink.restart(&mut visible);
        let mut runs = Vec::new();
        let mut run = 0;
        let mut last = visible;
        for _ in 0..200 {
            blink.tick(&mut visible);
            if visible == last {
                run += 1;
            } else {
                runs.push((last, run + 1));
                run = 0;
                last = visible;
            }
        }
        assert_eq!(
            runs[..4],
            [(true, 26), (false, 26), (true, 16), (false, 26)]
        );
    }
}
