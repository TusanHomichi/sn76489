//! Read-only snapshots of tone and noise channel state.

/// Read-only snapshot of one square-wave tone channel (channels 0..=2).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ToneState {
    /// 10-bit frequency period register (`0..=1023`).
    pub period: u16,
    /// Current countdown value.
    pub counter: u16,
    /// 4-bit attenuation register (`0` = loudest, `15` = silent).
    pub attenuation: u8,
    /// Current square-wave logic state (`true` = high, `false` = low).
    pub output_high: bool,
}

/// Noise generator mode (`control` bit 2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum NoiseMode {
    /// Repeating 1-bit pulse circulating through the LFSR (16-step on Sega / NCR, 15-step on TI).
    Periodic,
    /// Pseudo-random white noise driven by XOR (Sega / TI) or XNOR (NCR 8496) feedback taps.
    White,
}

/// Read-only snapshot of the noise channel (channel 3).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct NoiseState {
    /// Periodic or white noise (`control` bit 2).
    pub mode: NoiseMode,
    /// Shift rate selector (`control` bits 1-0: `0`=/16, `1`=/32, `2`=/64, `3`=tone 2).
    pub rate: u8,
    /// Current countdown value (for fixed rates `0..=2`).
    pub counter: u16,
    /// 4-bit attenuation register (`0` = loudest, `15` = silent).
    pub attenuation: u8,
    /// Current LFSR register bits (16-bit on Sega / NCR, 15-bit on TI).
    pub lfsr: u16,
    /// Current logic output bit (`lfsr & 1 != 0`).
    pub output_high: bool,
}
