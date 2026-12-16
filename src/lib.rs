//! A clean-room, `#![no_std]` model of the Texas Instruments SN76489 and
//! Sega VDP / Game Gear Programmable Sound Generator (PSG).
//!
//! The chip provides three 10-bit square-wave tone channels and one LFSR
//! noise channel (periodic or white noise), each with a 4-bit logarithmic
//! attenuation control (2 dB per step, `0` loudest to `15` silent). The input
//! master clock is divided by 16 to produce one native tick (~223.72 kHz on
//! an NTSC Mega Drive / Master System / Game Gear).
//!
//! # Quick start
//!
//! ```
//! use sn76489::{ChipVariant, Sn76489};
//!
//! let mut psg = Sn76489::new(ChipVariant::SegaVdp);
//! // Tone 0 at period 254 (~440 Hz on NTSC):
//! psg.write(0x80 | (254 & 0x0F) as u8);
//! psg.write((254 >> 4) as u8);
//! psg.write(0x90); // full volume
//!
//! let mut frames = [[0.0_f32; 2]; 256];
//! psg.render_stereo_f32(48_000, &mut frames);
//! assert!(frames.iter().any(|[l, r]| *l > 0.1 && l == r));
//! ```
//!
//! # Sources
//!
//! - Texas Instruments *SN76489AN Digital Complex Sound Generator* datasheet:
//!   register latch/data format, `/16` divider, 10-bit tone period, noise
//!   rate options and 2 dB/step attenuation.
//! - Maxim's *SN76489 Notes* (SMS Power!): Sega 16-bit LFSR (`0x0009` taps,
//!   `0x8000` reset) vs. TI 15-bit LFSR (`0x0003` taps, `0x4000` reset),
//!   period-0 behavior on Sega VDP vs. TI silicon, and Game Gear stereo port
//!   `$06` (VGM command `$4F`).

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
mod readme {}

mod inspect;
mod resample;
mod state;
mod tables;

pub use inspect::{NoiseMode, NoiseState, ToneState};
pub use resample::ResampleMode;
pub use state::{STATE_SIZE, StateError};

use resample::Resampler;
use tables::VOLUME_TABLE;

/// NTSC master clock (Mega Drive, Master System, Game Gear, ColecoVision,
/// SG-1000): 3.579545 MHz.
pub const NTSC_MASTER_CLOCK_HZ: u32 = 3_579_545;

/// PAL master clock (Mega Drive, Master System): 3.546893 MHz.
pub const PAL_MASTER_CLOCK_HZ: u32 = 3_546_893;

/// Master clocks per native PSG tick (internal `/16` divider).
pub const MASTER_CLOCKS_PER_TICK: u32 = 16;

/// Total number of sound channels (3 tone channels + 1 noise channel).
pub const CHANNEL_COUNT: usize = 4;

const ALL_CHANNELS_MASK: u8 = (1 << CHANNEL_COUNT) - 1;
/// Native-to-i16 scale (`±8188 × 4 = ±32752`, exact match with `f32 × 32768`).
const I16_SCALE: i32 = 4;

/// Which SN76489 hardware lineage to emulate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChipVariant {
    /// Sega VDP integrated PSG (Master System, Mega Drive / Genesis):
    /// 16-bit LFSR (`0x0009` taps, `0x8000` seed), period `0` holds constant
    /// `+1` (for volume-register PCM tricks), mono output.
    SegaVdp,
    /// Sega Game Gear VDP PSG: identical synthesis to [`ChipVariant::SegaVdp`]
    /// plus the 8-bit stereo panning register ([`Sn76489::write_stereo`]).
    SegaGameGear,
    /// Original Texas Instruments SN76489 / SN76489AN (ColecoVision, BBC Micro,
    /// SG-1000, SC-3000): 15-bit LFSR (`0x0003` taps, `0x4000` seed), period
    /// `0` counts as `1024`, mono output.
    TiSn76489,
}

impl ChipVariant {
    const fn lfsr_seed(self) -> u16 {
        match self {
            ChipVariant::SegaVdp | ChipVariant::SegaGameGear => 0x8000,
            ChipVariant::TiSn76489 => 0x4000,
        }
    }

    const fn lfsr_white_taps(self) -> u16 {
        match self {
            ChipVariant::SegaVdp | ChipVariant::SegaGameGear => 0x0009,
            ChipVariant::TiSn76489 => 0x0003,
        }
    }

    const fn lfsr_shift_top(self) -> u32 {
        match self {
            ChipVariant::SegaVdp | ChipVariant::SegaGameGear => 15,
            ChipVariant::TiSn76489 => 14,
        }
    }

    const fn period_zero_is_constant_high(self) -> bool {
        matches!(self, ChipVariant::SegaVdp | ChipVariant::SegaGameGear)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ToneChannel {
    pub(crate) period: u16,
    pub(crate) counter: u16,
    pub(crate) attenuation: u8,
    pub(crate) output_high: bool,
}

impl Default for ToneChannel {
    fn default() -> Self {
        Self {
            period: 0,
            counter: 0,
            attenuation: 15,
            output_high: true,
        }
    }
}

impl ToneChannel {
    fn clock(&mut self, variant: ChipVariant) -> i32 {
        if variant.period_zero_is_constant_high() && self.period == 0 {
            self.output_high = true;
            self.counter = 0;
        } else {
            let reload = if self.period == 0 { 1024 } else { self.period };
            if self.counter <= 1 {
                self.counter = reload;
                self.output_high = !self.output_high;
            } else {
                self.counter -= 1;
            }
        }
        let level = VOLUME_TABLE[usize::from(self.attenuation & 0x0F)];
        if self.output_high { level } else { -level }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct NoiseChannel {
    pub(crate) control: u8,
    pub(crate) counter: u16,
    pub(crate) attenuation: u8,
    pub(crate) flip_flop: bool,
    pub(crate) lfsr: u16,
}

impl NoiseChannel {
    fn new(variant: ChipVariant) -> Self {
        Self {
            control: 0,
            counter: 0x10,
            attenuation: 15,
            flip_flop: true,
            lfsr: variant.lfsr_seed(),
        }
    }

    fn reload(&self, tone2_period: u16, variant: ChipVariant) -> u16 {
        match self.control & 0x03 {
            0 => 0x10,
            1 => 0x20,
            2 => 0x40,
            _ => {
                if tone2_period == 0 {
                    if variant.period_zero_is_constant_high() {
                        1
                    } else {
                        1024
                    }
                } else {
                    tone2_period
                }
            }
        }
    }

    fn clock(&mut self, tone2_period: u16, variant: ChipVariant) -> i32 {
        let reload = self.reload(tone2_period, variant);
        if self.counter <= 1 {
            self.counter = reload;
            self.flip_flop = !self.flip_flop;
            if self.flip_flop {
                let feedback = if self.control & 0x04 != 0 {
                    // White noise: parity of the tapped bits.
                    ((self.lfsr & variant.lfsr_white_taps()).count_ones() & 1) as u16
                } else {
                    // Periodic noise: recirculate bit 0.
                    self.lfsr & 1
                };
                self.lfsr = (self.lfsr >> 1) | (feedback << variant.lfsr_shift_top());
            }
        } else {
            self.counter -= 1;
        }
        let level = VOLUME_TABLE[usize::from(self.attenuation & 0x0F)];
        if self.lfsr & 1 != 0 { level } else { -level }
    }
}

/// One SN76489 / Sega VDP / Game Gear PSG chip.
#[derive(Clone, Debug)]
pub struct Sn76489 {
    variant: ChipVariant,
    master_clock_hz: u32,
    master_clock_remainder: u32,
    latched_channel: u8,
    latched_is_volume: bool,
    stereo_mask: u8,
    channel_mute_mask: u8,
    tones: [ToneChannel; 3],
    noise: NoiseChannel,
    resampler: Resampler,
}

impl Sn76489 {
    /// Creates a new chip in its power-on state (all channels silent) at the
    /// NTSC master clock (3,579,545 Hz).
    pub fn new(variant: ChipVariant) -> Self {
        Self::power_on(variant, NTSC_MASTER_CLOCK_HZ)
    }

    /// Configures a different master clock frequency in hertz, restarting the
    /// resampler.
    ///
    /// # Panics
    ///
    /// Panics when `master_clock_hz` is 0.
    #[must_use]
    pub fn with_master_clock(mut self, master_clock_hz: u32) -> Self {
        assert!(master_clock_hz > 0, "the master clock must be positive");
        self.master_clock_hz = master_clock_hz;
        self.resampler = Resampler::new(self.resampler.mode);
        self
    }

    /// Selects the resampling mode for [`Sn76489::render_stereo_f32`] and
    /// [`Sn76489::render_stereo_i16`].
    #[must_use]
    pub fn with_resample_mode(mut self, mode: ResampleMode) -> Self {
        self.set_resample_mode(mode);
        self
    }

    /// Changes the resampling mode, restarting the resampler if the mode changed.
    pub fn set_resample_mode(&mut self, mode: ResampleMode) {
        if self.resampler.mode != mode {
            self.resampler = Resampler::new(mode);
        }
    }

    /// The active resampling mode.
    pub fn resample_mode(&self) -> ResampleMode {
        self.resampler.mode
    }

    fn power_on(variant: ChipVariant, master_clock_hz: u32) -> Self {
        Self {
            variant,
            master_clock_hz,
            master_clock_remainder: 0,
            latched_channel: 0,
            latched_is_volume: false,
            stereo_mask: 0xFF,
            channel_mute_mask: 0,
            tones: [ToneChannel::default(); 3],
            noise: NoiseChannel::new(variant),
            resampler: Resampler::default(),
        }
    }

    /// Returns the chip to its power-on state (silent channels, reset LFSR,
    /// centered stereo, cleared resampler). The variant, master clock,
    /// resample mode and host channel mute mask stay.
    pub fn reset(&mut self) {
        let mute_mask = self.channel_mute_mask;
        let mode = self.resampler.mode;
        *self = Self::power_on(self.variant, self.master_clock_hz);
        self.channel_mute_mask = mute_mask;
        self.resampler = Resampler::new(mode);
    }

    /// The hardware variant.
    pub fn variant(&self) -> ChipVariant {
        self.variant
    }

    /// The master clock in hertz.
    pub fn master_clock_hz(&self) -> u32 {
        self.master_clock_hz
    }

    /// The native tick rate: `master_clock_hz / 16`.
    pub fn native_sample_rate_hz(&self) -> f64 {
        f64::from(self.master_clock_hz) / f64::from(MASTER_CLOCKS_PER_TICK)
    }

    /// Writes a byte to the PSG register port (VGM command `0x50`, Mega Drive
    /// `$C00011` / `$7F11`, SMS/GG port `$7F`).
    ///
    /// - Bit 7 set (`1 CC T DDDD`): latches channel `CC` (0..=3) and register
    ///   type `T` (0 = tone/noise, 1 = volume), and writes the low 4 bits.
    /// - Bit 7 clear (`0 X DDDDDD`): writes the upper 6 bits of the latched
    ///   tone period, or the low bits of the latched volume/noise register.
    pub fn write(&mut self, value: u8) {
        if value & 0x80 != 0 {
            self.latched_channel = (value >> 5) & 0x03;
            self.latched_is_volume = value & 0x10 != 0;
            let data = value & 0x0F;
            if self.latched_is_volume {
                self.set_attenuation(self.latched_channel, data);
            } else if self.latched_channel < 3 {
                let tone = &mut self.tones[usize::from(self.latched_channel)];
                tone.period = (tone.period & 0x3F0) | u16::from(data);
            } else {
                self.noise.control = data & 0x07;
                self.noise.lfsr = self.variant.lfsr_seed();
            }
        } else {
            let data = value & 0x3F;
            if self.latched_is_volume {
                self.set_attenuation(self.latched_channel, data & 0x0F);
            } else if self.latched_channel < 3 {
                let tone = &mut self.tones[usize::from(self.latched_channel)];
                tone.period = (u16::from(data) << 4) | (tone.period & 0x00F);
            } else {
                self.noise.control = data & 0x07;
                self.noise.lfsr = self.variant.lfsr_seed();
            }
        }
    }

    fn set_attenuation(&mut self, channel: u8, attenuation: u8) {
        let att = attenuation & 0x0F;
        if channel < 3 {
            self.tones[usize::from(channel)].attenuation = att;
        } else {
            self.noise.attenuation = att;
        }
    }

    /// Writes the Game Gear stereo panning register (port `$06` / VGM `$4F`).
    ///
    /// Bits 0–3 enable channels 0–3 on the right side; bits 4–7 enable
    /// channels 0–3 on the left side. On non-Game Gear variants
    /// ([`ChipVariant::SegaVdp`] and [`ChipVariant::TiSn76489`]) this is a
    /// no-op and all channels remain centered (`0xFF`).
    pub fn write_stereo(&mut self, value: u8) {
        if self.variant == ChipVariant::SegaGameGear {
            self.stereo_mask = value;
        }
    }

    /// Current stereo panning mask (`0xFF` on mono variants).
    pub fn stereo_mask(&self) -> u8 {
        self.stereo_mask
    }

    /// Sets the host channel mute bitmask (bits 0–2 = tones 0–2, bit 3 = noise).
    ///
    /// Muted channels continue ticking internally so unmuting resumes in phase.
    /// Host mutes persist across [`Sn76489::reset`].
    pub fn set_channel_mute_mask(&mut self, mask: u8) {
        self.channel_mute_mask = mask & ALL_CHANNELS_MASK;
    }

    /// Current host channel mute bitmask.
    pub fn channel_mute_mask(&self) -> u8 {
        self.channel_mute_mask
    }

    /// Mutes or unmutes one channel (`0..=2` tones, `3` noise).
    ///
    /// # Panics
    ///
    /// Panics when `channel >= CHANNEL_COUNT`.
    pub fn set_channel_muted(&mut self, channel: usize, muted: bool) {
        assert!(
            channel < CHANNEL_COUNT,
            "channel index {channel} out of range"
        );
        let bit = 1u8 << channel;
        if muted {
            self.channel_mute_mask |= bit;
        } else {
            self.channel_mute_mask &= !bit;
        }
    }

    /// Whether `channel` (`0..4`) is muted in the host mix.
    ///
    /// # Panics
    ///
    /// Panics when `channel >= CHANNEL_COUNT`.
    pub fn is_channel_muted(&self, channel: usize) -> bool {
        assert!(
            channel < CHANNEL_COUNT,
            "channel index {channel} out of range"
        );
        self.channel_mute_mask & (1u8 << channel) != 0
    }

    /// Read-only snapshot of tone channel `channel` (`0..3`).
    ///
    /// # Panics
    ///
    /// Panics when `channel >= 3`.
    pub fn tone_state(&self, channel: usize) -> ToneState {
        assert!(channel < 3, "tone channel index {channel} out of range");
        let tone = self.tones[channel];
        ToneState {
            period: tone.period,
            counter: tone.counter,
            attenuation: tone.attenuation,
            output_high: tone.output_high,
        }
    }

    /// Read-only snapshot of the noise channel (channel 3).
    pub fn noise_state(&self) -> NoiseState {
        NoiseState {
            mode: if self.noise.control & 0x04 != 0 {
                NoiseMode::White
            } else {
                NoiseMode::Periodic
            },
            rate: self.noise.control & 0x03,
            counter: self.noise.counter,
            attenuation: self.noise.attenuation,
            lfsr: self.noise.lfsr,
            output_high: self.noise.lfsr & 1 != 0,
        }
    }

    /// Currently latched channel index (`0..=3`).
    pub fn latched_channel(&self) -> u8 {
        self.latched_channel
    }

    /// Whether the current register latch targets volume (`true`) or
    /// tone/noise (`false`).
    pub fn latched_is_volume(&self) -> bool {
        self.latched_is_volume
    }

    /// Master clocks accumulated toward the next 16-clock native tick via
    /// [`Sn76489::advance_master_clocks`].
    pub fn pending_master_clocks(&self) -> u32 {
        self.master_clock_remainder
    }

    /// Advances the chip by `clocks` master clock cycles, calling `on_sample`
    /// with each native stereo sample emitted whenever
    /// [`MASTER_CLOCKS_PER_TICK`] (16) master clocks elapse.
    pub fn advance_master_clocks(&mut self, clocks: u32, mut on_sample: impl FnMut([i32; 2])) {
        let total = u64::from(self.master_clock_remainder) + u64::from(clocks);
        let ticks = total / u64::from(MASTER_CLOCKS_PER_TICK);
        self.master_clock_remainder = (total % u64::from(MASTER_CLOCKS_PER_TICK)) as u32;
        for _ in 0..ticks {
            on_sample(self.clock_native_sample());
        }
    }

    /// Advances one native tick (16 master clocks) and returns each channel's
    /// individual `[left, right]` output (range `±2047` per channel). Muted
    /// channels return `[0, 0]`. Summing the four pairs equals
    /// [`Sn76489::clock_native_sample`].
    pub fn clock_native_channels(&mut self) -> [[i32; 2]; CHANNEL_COUNT] {
        let raw = [
            self.tones[0].clock(self.variant),
            self.tones[1].clock(self.variant),
            self.tones[2].clock(self.variant),
            self.noise.clock(self.tones[2].period, self.variant),
        ];
        let mut out = [[0; 2]; CHANNEL_COUNT];
        for (ch, (&level, slot)) in raw.iter().zip(out.iter_mut()).enumerate() {
            if self.channel_mute_mask & (1u8 << ch) != 0 {
                continue;
            }
            let left = if self.stereo_mask & (1u8 << (ch + 4)) != 0 {
                level
            } else {
                0
            };
            let right = if self.stereo_mask & (1u8 << ch) != 0 {
                level
            } else {
                0
            };
            *slot = [left, right];
        }
        out
    }

    /// Advances one native tick (16 master clocks) and returns the summed
    /// stereo `[left, right]` output in `±8188`.
    pub fn clock_native_sample(&mut self) -> [i32; 2] {
        let channels = self.clock_native_channels();
        let mut sum = [0; 2];
        for [l, r] in channels {
            sum[0] += l;
            sum[1] += r;
        }
        sum
    }

    /// Advances one native tick and scales [`Sn76489::clock_native_sample`] to
    /// signed 16-bit PCM (`native × 4`, matching `f32 × 32768`).
    pub fn clock_sample_i16(&mut self) -> [i16; 2] {
        self.clock_native_sample().map(|side| {
            i16::try_from(side * I16_SCALE).expect("four PSG channels times 4 fit 16 bits")
        })
    }

    /// Fills `out` with `[left, right]` normalized `f32` frames (`±8192` native
    /// = `±1.0`) at `sample_rate_hz`. Calls continue seamlessly across chunks.
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn render_stereo_f32(&mut self, sample_rate_hz: u32, out: &mut [[f32; 2]]) {
        let mut resampler = self.resampler;
        resampler.render_f32(self.master_clock_hz, sample_rate_hz, out, || {
            self.clock_native_sample()
        });
        self.resampler = resampler;
    }

    /// Fills `out` with 16-bit stereo PCM frames at `sample_rate_hz`.
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn render_stereo_i16(&mut self, sample_rate_hz: u32, out: &mut [[i16; 2]]) {
        let mut resampler = self.resampler;
        resampler.render_i16(self.master_clock_hz, sample_rate_hz, out, || {
            self.clock_native_sample()
        });
        self.resampler = resampler;
    }

    /// Serializes the complete chip state into a deterministic [`STATE_SIZE`]-byte
    /// snapshot that can be restored with [`Sn76489::load_state`].
    pub fn save_state(&self) -> [u8; STATE_SIZE] {
        let mut out = [0u8; STATE_SIZE];
        state::save_into(self, &mut out).expect("fixed array matches STATE_SIZE");
        out
    }

    /// Writes the complete chip state into `out` (length [`STATE_SIZE`]).
    pub fn save_state_into(&self, out: &mut [u8]) -> Result<(), StateError> {
        state::save_into(self, out)
    }

    /// Restores the complete chip state from a snapshot. On error, `self` is
    /// left unchanged.
    pub fn load_state(&mut self, data: &[u8]) -> Result<(), StateError> {
        *self = state::load(data)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn power_on_is_silent_and_centered() {
        for variant in [
            ChipVariant::SegaVdp,
            ChipVariant::SegaGameGear,
            ChipVariant::TiSn76489,
        ] {
            let mut psg = Sn76489::new(variant);
            assert_eq!(psg.stereo_mask(), 0xFF);
            for _ in 0..64 {
                assert_eq!(psg.clock_native_sample(), [0, 0]);
                assert_eq!(psg.clock_sample_i16(), [0, 0]);
            }
        }
    }

    #[test]
    fn latch_and_data_bytes_update_latched_channel_and_register() {
        let mut psg = Sn76489::new(ChipVariant::SegaVdp);
        // Tone 1 period = 0x1A5: low nibble 5, high 6 bits 0x1A.
        psg.write(0xA0 | 0x05);
        assert_eq!(psg.latched_channel(), 1);
        assert!(!psg.latched_is_volume());
        psg.write(0x1A);
        assert_eq!(psg.tone_state(1).period, 0x1A5);

        // Second data byte updates high 6 bits again while preserving low 4 bits.
        psg.write(0x2F);
        assert_eq!(psg.tone_state(1).period, 0x2F5);

        // Volume latch + data follow-up byte.
        psg.write(0xB3); // tone 1 attenuation = 3
        assert_eq!(psg.latched_channel(), 1);
        assert!(psg.latched_is_volume());
        assert_eq!(psg.tone_state(1).attenuation, 3);
        psg.write(0x07); // data byte updates attenuation to 7
        assert_eq!(psg.tone_state(1).attenuation, 7);
    }

    #[test]
    fn four_full_scale_channels_fit_signed_16_bits() {
        let mut psg = Sn76489::new(ChipVariant::SegaVdp);
        for ch in 0..4u8 {
            psg.write(0x90 | (ch << 5)); // full volume
        }
        // Align noise polarity with the three +2047 tone channels.
        psg.noise.lfsr = 0x0001;
        let native = psg.clock_native_sample();
        assert_eq!(native, [4 * 2047, 4 * 2047]);
        psg.noise.lfsr = 0x0001;
        assert_eq!(psg.clock_sample_i16(), [32752, 32752]);
    }
}
