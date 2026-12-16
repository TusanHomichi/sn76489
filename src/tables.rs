//! Precomputed lookup tables for the SN76489 PSG.
//!
//! From the TI SN76489AN datasheet: each of the four channels has a 4-bit
//! attenuation register (`0` = full volume, `15` = off) with 2 dB per step.

/// Full-scale amplitude of one channel at attenuation 0.
///
/// Four full-scale channels sum to `4 × 2047 = 8188`, so multiplying by 4
/// fits signed 16-bit PCM (`±32752`) without clamping while matching the
/// `±8192 -> ±1.0` floating-point scale (`i16 = f32 × 32768`).
#[cfg(test)]
const CHANNEL_FULL_SCALE: i32 = 2047;

/// 4-bit logarithmic attenuation table: `round(2047 * 10^(-step / 10))` for
/// `step` in `0..=14` (2 dB per step), and `0` for `step = 15` (silent).
pub(crate) const VOLUME_TABLE: [i32; 16] = [
    2047, 1626, 1292, 1026, 815, 647, 514, 408, 324, 258, 205, 163, 129, 103, 81, 0,
];

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn volume_table_matches_two_db_per_step() {
        assert_eq!(VOLUME_TABLE[0], CHANNEL_FULL_SCALE);
        assert_eq!(VOLUME_TABLE[15], 0);
        for (step, &level) in VOLUME_TABLE.iter().enumerate().take(15) {
            let expected =
                (f64::from(CHANNEL_FULL_SCALE) * 10_f64.powf(-(step as f64) / 10.0)).round() as i32;
            assert_eq!(level, expected, "attenuation step {step}");
        }
        assert!(
            VOLUME_TABLE.windows(2).all(|pair| pair[0] > pair[1]),
            "strictly decreasing attenuation"
        );
    }
}
