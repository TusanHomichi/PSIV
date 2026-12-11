//! The chip's lookup tables, each derived from a public source named beside it.
//!
//! Sources, cited by short name throughout the crate:
//!
//! - **the manual**: the Yamaha YM2608 (OPNA) Application Manual, in the
//!   English transcription Nemesis published in 2008. The YM2612 keeps the
//!   YM2608's FM unit unchanged, so its tables and figures apply.
//! - **Nemesis's notes**: Nemesis's hardware-test write-ups in the SpritesMind
//!   thread "New Documentation: An authoritative reference on the YM2612"
//!   (2008-2012). Only the prose findings are used.
//!
//! The operator unit converts phase to amplitude through two 256-entry ROMs:
//! a quarter-wave log-sine table (attenuation in 1/256 octave steps) and an
//! exponent table that turns the summed attenuation back into a linear level.
//! Nemesis's notes confirm both tables have 256 entries. They also confirm the
//! power table spans 0x400 to 0x7FA with its fixed bit 10 dropped.

use std::f64::consts::PI;
use std::sync::LazyLock;

/// The two operator ROMs.
pub(crate) struct Roms {
    /// `-log2(sin((i + 0.5) * pi / 512)) * 256`, rounded: the attenuation of
    /// one quarter of a sine wave, in 4.8 fixed-point octaves (12 bits).
    pub(crate) log_sin: [u16; 256],
    /// `(2^(i / 256) - 1) * 1024`, rounded: the fractional part of the power
    /// conversion (10 bits, 0..=0x3FA); bit 10 is implied.
    pub(crate) exp: [u16; 256],
}

/// The ROM contents, computed once from their formulas.
pub(crate) static ROMS: LazyLock<Roms> = LazyLock::new(|| Roms {
    log_sin: std::array::from_fn(|i| log_sin_exact(i).round() as u16),
    exp: std::array::from_fn(|i| exp_exact(i).round() as u16),
});

fn log_sin_exact(i: usize) -> f64 {
    -(((i as f64) + 0.5) * PI / 512.0).sin().log2() * 256.0
}

fn exp_exact(i: usize) -> f64 {
    ((i as f64) / 256.0).exp2().mul_add(1024.0, -1024.0)
}

/// The largest attenuation the envelope generator can hold (10 bits).
pub(crate) const MAX_ATTENUATION: u16 = 0x3FF;

/// The manual's Table 2-6 (detune), in millihertz at its 8 MHz reference
/// clock, indexed `[detune magnitude - 1][key code]`. Each value is a whole
/// number of phase-increment steps of `8 MHz / 144 / 2^20 = 52.98 mHz`.
/// Nemesis's notes identify the table as stated in that unit.
const MANUAL_DETUNE_MILLIHZ: [[u32; 32]; 3] = [
    [
        0, 0, 0, 0, 53, 53, 53, 53, 53, 53, 53, 53, 106, 106, 106, 106, 106, 159, 159, 159, 212,
        212, 212, 264, 264, 317, 317, 370, 423, 423, 423, 423,
    ],
    [
        53, 53, 53, 53, 106, 106, 106, 106, 106, 159, 159, 159, 212, 212, 212, 264, 264, 317, 317,
        370, 423, 423, 476, 529, 582, 635, 688, 741, 846, 846, 846, 846,
    ],
    [
        106, 106, 106, 106, 106, 159, 159, 159, 212, 212, 212, 264, 264, 317, 317, 370, 423, 423,
        476, 529, 582, 635, 688, 741, 846, 899, 1005, 1058, 1164, 1164, 1164, 1164,
    ],
];

/// One detune step in the manual's units: `8e6 / 144 / 2^20` Hz, kept as the
/// exact fraction `numerator / denominator` millihertz.
const DETUNE_STEP_NUMERATOR: u64 = 8_000_000_000;
const DETUNE_STEP_DENOMINATOR: u64 = 144 * (1 << 20);

const fn detune_steps(millihz: u32) -> u8 {
    let scaled = millihz as u64 * DETUNE_STEP_DENOMINATOR;
    ((scaled + DETUNE_STEP_NUMERATOR / 2) / DETUNE_STEP_NUMERATOR) as u8
}

const fn build_detune() -> [[u8; 32]; 4] {
    let mut table = [[0u8; 32]; 4];
    let mut magnitude = 1;
    while magnitude < 4 {
        let mut key_code = 0;
        while key_code < 32 {
            table[magnitude][key_code] =
                detune_steps(MANUAL_DETUNE_MILLIHZ[magnitude - 1][key_code]);
            key_code += 1;
        }
        magnitude += 1;
    }
    table
}

/// Detune in phase-increment steps, `[detune & 3][key code]`; row 0 is no
/// detune. The detune register's bit 2 is the sign.
pub(crate) const DETUNE: [[u8; 32]; 4] = build_detune();

/// The envelope generator's 8-step increment patterns for rates below 48, by
/// `rate & 3`. Each pattern adds `4 + (rate & 3)` steps per 8 updates, so four
/// rate steps double the speed. Nemesis's notes confirm the 8-step loop and
/// its global counter on hardware.
const EG_PATTERNS_SLOW: [[u8; 8]; 4] = [
    [0, 1, 0, 1, 0, 1, 0, 1],
    [0, 1, 0, 1, 1, 1, 0, 1],
    [0, 1, 1, 1, 0, 1, 1, 1],
    [0, 1, 1, 1, 1, 1, 1, 1],
];

/// The patterns for rates 48..=59 at their base step of 1; rates 52 and 56
/// double and quadruple them. Rates 60 and up add 8 on every update.
const EG_PATTERNS_FAST: [[u8; 8]; 4] = [
    [1, 1, 1, 1, 1, 1, 1, 1],
    [1, 1, 1, 2, 1, 1, 1, 2],
    [1, 2, 1, 2, 1, 2, 1, 2],
    [1, 2, 2, 2, 1, 2, 2, 2],
];

/// The width of the envelope generator's global update counter. With 12 bits,
/// rates whose shift is 10 or 11 see only the first 2 or 4 pattern entries.
/// This makes rates 2 and 3, 4 and 5, and 6 and 7 behave identically, as
/// Nemesis's notes report from hardware.
pub(crate) const EG_COUNTER_MASK: u16 = 0xFFF;

/// The attenuation step an envelope of the given 6-bit `rate` takes on the
/// envelope update numbered `counter`, or 0 when this update skips it.
pub(crate) fn eg_increment(rate: u8, counter: u16) -> u8 {
    if rate < 2 {
        return 0;
    }
    let shift = 11u8.saturating_sub(rate >> 2);
    if counter & ((1u16 << shift) - 1) != 0 {
        return 0;
    }
    let step = usize::from((counter >> shift) & 7);
    let pattern = usize::from(rate & 3);
    match rate {
        0..=47 => EG_PATTERNS_SLOW[pattern][step],
        48..=59 => EG_PATTERNS_FAST[pattern][step] << ((rate >> 2) - 12),
        _ => 8,
    }
}

/// LFO step periods, in native samples minus one, by `$22` frequency index.
/// The LFO's 7-bit counter advances once per `period + 1` samples. The manual's
/// LFO table (3.98, 5.56, 6.02, 6.37, 6.88, 9.63, 48.1 and 72.2 Hz at 8 MHz)
/// fixes these as `8e6 / 144 / (128 * (period + 1))`.
pub(crate) const LFO_PERIODS: [u8; 8] = [108, 77, 71, 67, 62, 44, 8, 5];

/// Right shift applied to the 0..=126 AM triangle by AMS 1..=3. The manual's
/// AMS depths (1.4, 5.9 and 11.8 dB) are 15, 63 and 126 attenuation steps of
/// 0.094 dB. AMS 0 applies no AM.
pub(crate) const AM_SHIFT: [Option<u8>; 4] = [None, Some(3), Some(1), Some(0)];

/// Vibrato depth by PMS, as F-number bit 9's share of the peak offset. The
/// manual's PMS depths (3.4, 6.7, 10, 14, 20, 40 and 80 cents) are
/// `depth / 512` of the F-number: 3.38 cents per unit.
pub(crate) const PM_DEPTH: [u8; 8] = [0, 1, 2, 3, 4, 6, 12, 24];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn log_sin_rom_spans_the_quarter_wave() {
        let rom = &ROMS.log_sin;
        assert_eq!(
            rom[0], 2137,
            "the smallest sine value is the deepest attenuation"
        );
        assert_eq!(rom[255], 0, "the peak of the wave is unattenuated");
        assert!(
            rom.windows(2).all(|pair| pair[0] >= pair[1]),
            "attenuation falls as sine rises"
        );
        assert!(
            rom.iter().all(|&value| value < 1 << 12),
            "the ROM is 12 bits wide"
        );
    }

    #[test]
    fn exp_rom_spans_one_octave() {
        let rom = &ROMS.exp;
        assert_eq!(rom[0], 0);
        assert_eq!(
            rom[255], 0x3FA,
            "Nemesis's notes: the power table tops out at 0x7FA"
        );
        assert!(rom.windows(2).all(|pair| pair[0] <= pair[1]));
        assert!(
            rom.iter().all(|&value| value < 1 << 10),
            "the ROM is 10 bits plus an implied 1"
        );
    }

    #[test]
    fn rom_formulas_round_far_from_a_half() {
        // Platform libm differences in the last bits of sin, log2 or exp2
        // cannot change a ROM entry unless it lies within that error of .5.
        for i in 0..256 {
            for exact in [log_sin_exact(i), exp_exact(i)] {
                let distance = (exact.fract() - 0.5).abs();
                assert!(
                    distance > 1e-6,
                    "entry {i} ({exact}) rounds too close to a half"
                );
            }
        }
    }

    #[test]
    fn log_sin_and_exp_round_trip_to_sine() {
        // Attenuation a maps back to 2^(-a / 256): looking up the log-sine of
        // each phase and converting it back gives the sine itself. The exp
        // lookup's inverted index reads one step low (-0.27%), and the two
        // ROMs' rounding adds up to about 0.19%, so the round trip is within
        // 0.5%.
        for (i, &attenuation) in ROMS.log_sin.iter().enumerate() {
            let fraction = usize::from(attenuation & 0xFF) ^ 0xFF;
            let mantissa = f64::from(ROMS.exp[fraction] | 0x400) / 2048.0;
            let level = mantissa / f64::from(1u32 << (attenuation >> 8));
            let sine = ((i as f64 + 0.5) * PI / 512.0).sin();
            assert!(
                (level - sine).abs() <= sine * 0.005,
                "entry {i}: {level} vs {sine}"
            );
        }
    }

    #[test]
    fn detune_matches_the_manual_in_whole_steps() {
        assert_eq!(DETUNE[0], [0; 32]);
        assert_eq!(
            DETUNE[3][31], 22,
            "Nemesis's notes: the largest detune is 22"
        );
        for (row, millihz) in DETUNE[1..].iter().zip(MANUAL_DETUNE_MILLIHZ) {
            for (&steps, millihz) in row.iter().zip(millihz) {
                let exact = f64::from(millihz) * DETUNE_STEP_DENOMINATOR as f64
                    / DETUNE_STEP_NUMERATOR as f64;
                assert!(
                    (exact - f64::from(steps)).abs() < 0.05,
                    "{millihz} mHz is {exact} steps"
                );
            }
            assert!(
                row.windows(2).all(|pair| pair[0] <= pair[1]),
                "detune grows with key code"
            );
        }
    }

    #[test]
    fn eg_patterns_double_every_four_rates() {
        let updates_per_cycle = |rate: u8| -> u32 {
            (0..4096u16)
                .map(|counter| u32::from(eg_increment(rate, counter)))
                .sum()
        };
        // From rate 8 up the counter cycles through whole patterns; rates 60
        // and up saturate at 8 per update, so only 56 -> 60 still doubles.
        for rate in (8..56u8).chain([56]) {
            let (slow, fast) = (updates_per_cycle(rate), updates_per_cycle(rate + 4));
            assert_eq!(fast, slow * 2, "rate {rate} -> {}", rate + 4);
        }
        assert_eq!(updates_per_cycle(0), 0);
        assert_eq!(updates_per_cycle(1), 0);
        assert_eq!(updates_per_cycle(60), 8 * 4096);
    }

    #[test]
    fn twelve_bit_counter_pairs_the_slowest_rates() {
        // Nemesis's notes: rates 2 and 3, 4 and 5, 6 and 7 give identical output.
        for (slow, fast) in [(2u8, 3u8), (4, 5), (6, 7)] {
            for counter in 0..=EG_COUNTER_MASK {
                assert_eq!(eg_increment(slow, counter), eg_increment(fast, counter));
            }
        }
        assert_ne!(
            (0..=EG_COUNTER_MASK)
                .map(|c| eg_increment(8, c))
                .collect::<Vec<_>>(),
            (0..=EG_COUNTER_MASK)
                .map(|c| eg_increment(9, c))
                .collect::<Vec<_>>(),
        );
    }

    #[test]
    fn lfo_periods_give_the_manuals_frequencies() {
        let manual_hz = [3.98, 5.56, 6.02, 6.37, 6.88, 9.63, 48.1, 72.2];
        let sample_rate = 8e6 / 144.0;
        for (period, hz) in LFO_PERIODS.iter().zip(manual_hz) {
            let measured = sample_rate / (128.0 * (f64::from(*period) + 1.0));
            assert!(
                (measured / hz - 1.0).abs() < 0.005,
                "{measured} Hz vs the manual's {hz}"
            );
        }
    }

    #[test]
    fn am_and_pm_depths_give_the_manuals_figures() {
        let step_db = 20.0 * 2f64.log10() * 4.0 / 256.0;
        for (shift, db) in AM_SHIFT[1..].iter().zip([1.4, 5.9, 11.8]) {
            let depth = f64::from(126u8 >> shift.expect("AMS 1..=3 apply AM")) * step_db;
            assert!((depth - db).abs() < 0.06, "{depth} dB vs {db} dB");
        }
        for (depth, cents) in PM_DEPTH[1..]
            .iter()
            .zip([3.4, 6.7, 10.0, 14.0, 20.0, 40.0, 80.0])
        {
            let nominal = 1200.0 * (1.0 + f64::from(*depth) / 512.0).log2();
            assert!(
                (nominal / cents - 1.0).abs() < 0.06,
                "{nominal} cents vs {cents}"
            );
        }
    }
}
