//! A clean-room, `#![no_std]` model of the Texas Instruments SN76489 / SN76494,
//! Sega VDP / Game Gear, and Tandy NCR 8496 Programmable Sound Generators (PSG).
//!
//! The chip provides three 10-bit square-wave tone channels and one LFSR
//! noise channel (periodic or white noise), each with a 4-bit logarithmic
//! attenuation control (2 dB per step, `0` loudest to `15` silent). On standard
//! SN76489 / Sega VDP / NCR 8496 chips the master clock is divided by 16
//! (~223.72 kHz on an NTSC Mega Drive / Master System / Game Gear); on the
//! SN76494 (which omits the `/8` input prescaler) the clock is divided by 2.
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
//! - Texas Instruments *SN76489AN / SN76494N / SN76496N Digital Complex Sound
//!   Generator* datasheets: register latch/data format, `/16` vs. `/2` clock
//!   dividers, 32-clock vs. 4-clock `READY` handshake timing, 10-bit tone
//!   counters, Tone 2 → Noise clock mux, and 2 dB/step unipolar attenuation.
//! - Maxim's *SN76489 Notes* (SMS Power!): Sega 16-bit LFSR (`0x0009` taps,
//!   `0x8000` seed) vs. TI 15-bit LFSR (`0x0003` taps, `0x4000` seed),
//!   period-0 behavior on Sega VDP vs. TI silicon, and Game Gear stereo port
//!   `$06` (VGM command `$4F`).
//! - Public Tandy 1000 / VGM hardware specifications for the NCR 8496 PSG:
//!   16-bit XNOR LFSR (`0x0022` taps, `0x8000` seed), conditional LFSR reset
//!   on noise mode changes, and inverted output polarity.

#![cfg_attr(not(test), no_std)]
#![forbid(unsafe_code)]

#[cfg(doctest)]
#[doc = include_str!("../README.md")]
mod readme {}

mod filter;
mod inspect;
mod resample;
mod resample_blep;
mod state;
mod tables;

pub use filter::{
    DC_BLOCK_CUTOFF_HZ, MODEL1_CUTOFF_HZ, MODEL1_VA3_CUTOFF_HZ, MODEL2_CUTOFF_HZ, OutputFilter,
};
pub use inspect::{NoiseMode, NoiseState, ToneState};
pub use resample::ResampleMode;
pub use state::{STATE_SIZE, StateError};

use filter::FilterState;
use resample::{Resampler, TickSource};
use tables::VOLUME_TABLE;

/// NTSC master clock (Mega Drive, Master System, Game Gear, ColecoVision,
/// SG-1000): 3.579545 MHz.
pub const NTSC_MASTER_CLOCK_HZ: u32 = 3_579_545;

/// PAL master clock (Mega Drive, Master System): 3.546893 MHz.
pub const PAL_MASTER_CLOCK_HZ: u32 = 3_546_893;

/// Master clocks per native PSG tick on standard SN76489 / Sega VDP / NCR 8496
/// chips (internal `/16` divider).
pub const MASTER_CLOCKS_PER_TICK: u32 = 16;

/// Master clocks per native PSG tick on [`ChipVariant::TiSn76494`] (no `/8`
/// input prescaler: `/2` divider).
pub const SN76494_MASTER_CLOCKS_PER_TICK: u32 = 2;

/// Master clocks the hardware `READY` pin stays low (busy) after a write on
/// standard SN76489 / Sega VDP / NCR 8496 chips.
pub const READY_MASTER_CLOCKS: u32 = 32;

/// Master clocks the hardware `READY` pin stays low (busy) after a write on
/// [`ChipVariant::TiSn76494`].
pub const SN76494_READY_MASTER_CLOCKS: u32 = 4;

/// Total number of sound channels (3 tone channels + 1 noise channel).
pub const CHANNEL_COUNT: usize = 4;

const ALL_CHANNELS_MASK: u8 = (1 << CHANNEL_COUNT) - 1;
/// Native-to-i16 scale (`±8188 × 4 = ±32752`, exact match with `f32 × 32768`).
const I16_SCALE: i32 = 4;

/// Which SN76489-family hardware lineage to emulate.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum ChipVariant {
    /// Sega VDP integrated PSG (Master System, Mega Drive / Genesis):
    /// 16-bit XOR LFSR (`0x0009` taps, `0x8000` seed), period `0` holds
    /// constant high (for volume-register PCM tricks), `/16` divider,
    /// 32-clock `READY`, mono output.
    SegaVdp,
    /// Sega Game Gear VDP PSG: identical synthesis to [`ChipVariant::SegaVdp`]
    /// plus the 8-bit stereo panning register ([`Sn76489::write_stereo`]).
    SegaGameGear,
    /// Texas Instruments SN76489A / SN76489AN / SN76496 (ColecoVision, BBC
    /// Micro, SG-1000, SC-3000, IBM PCjr, Tandy 1000): 15-bit XOR LFSR
    /// (`0x0003` taps, `0x4000` seed), period `0` counts as `1024`, `/16`
    /// divider, 32-clock `READY`, mono output.
    TiSn76489,
    /// Texas Instruments SN76494 / SN76494N (no `/8` input clock prescaler):
    /// 15-bit XOR LFSR (`0x0003` taps, `0x4000` seed), period `0` counts as
    /// `1024`, `/2` clock divider, 4-clock `READY`, mono output.
    TiSn76494,
    /// Tandy 1000 EX/HX/TX NCR 8496 PSG: 16-bit XNOR LFSR (`0x0022` taps,
    /// `0x8000` seed), LFSR resets only when the noise mode bit (bit 2)
    /// changes, inverted output polarity, period `0` counts as `1024`, `/16`
    /// divider, 32-clock `READY`, mono output.
    Ncr8496,
}

impl ChipVariant {
    /// Master clocks per native tick (`16` for standard chips, `2` for SN76494).
    #[inline]
    pub const fn clock_divider(self) -> u32 {
        match self {
            ChipVariant::TiSn76494 => SN76494_MASTER_CLOCKS_PER_TICK,
            ChipVariant::SegaVdp
            | ChipVariant::SegaGameGear
            | ChipVariant::TiSn76489
            | ChipVariant::Ncr8496 => MASTER_CLOCKS_PER_TICK,
        }
    }

    /// Master clocks the `READY` line stays busy after a register write
    /// (`32` for standard chips, `4` for SN76494).
    #[inline]
    pub const fn ready_clocks(self) -> u32 {
        match self {
            ChipVariant::TiSn76494 => SN76494_READY_MASTER_CLOCKS,
            ChipVariant::SegaVdp
            | ChipVariant::SegaGameGear
            | ChipVariant::TiSn76489
            | ChipVariant::Ncr8496 => READY_MASTER_CLOCKS,
        }
    }

    pub(crate) const fn lfsr_seed(self) -> u16 {
        match self {
            ChipVariant::SegaVdp | ChipVariant::SegaGameGear | ChipVariant::Ncr8496 => 0x8000,
            ChipVariant::TiSn76489 | ChipVariant::TiSn76494 => 0x4000,
        }
    }

    const fn lfsr_white_taps(self) -> u16 {
        match self {
            ChipVariant::SegaVdp | ChipVariant::SegaGameGear => 0x0009,
            ChipVariant::TiSn76489 | ChipVariant::TiSn76494 => 0x0003,
            ChipVariant::Ncr8496 => 0x0022,
        }
    }

    const fn lfsr_shift_top(self) -> u32 {
        match self {
            ChipVariant::SegaVdp | ChipVariant::SegaGameGear | ChipVariant::Ncr8496 => 15,
            ChipVariant::TiSn76489 | ChipVariant::TiSn76494 => 14,
        }
    }

    const fn lfsr_uses_xnor(self) -> bool {
        matches!(self, ChipVariant::Ncr8496)
    }

    const fn lfsr_reset_on_mode_change_only(self) -> bool {
        matches!(self, ChipVariant::Ncr8496)
    }

    const fn inverts_output(self) -> bool {
        matches!(self, ChipVariant::Ncr8496)
    }

    pub(crate) const fn is_15_bit_lfsr(self) -> bool {
        matches!(self, ChipVariant::TiSn76489 | ChipVariant::TiSn76494)
    }

    const fn period_zero_is_constant_high(self) -> bool {
        matches!(self, ChipVariant::SegaVdp | ChipVariant::SegaGameGear)
    }
}

/// Output DAC polarity model.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OutputPolarity {
    /// Centered bipolar output (`-level` when low, `+level` when high; default).
    /// Produces zero DC offset on symmetric square waves and full `±1.0` swing
    /// without requiring a DC-blocking filter, while still supporting Sega
    /// `period = 0` volume-register PCM.
    #[default]
    Bipolar,
    /// Hardware-authentic unipolar DAC output (`0` when low, `+level` when
    /// high). Matches real TI / Sega silicon voltages so ultrasonic
    /// `period = 1` volume-register PCM averages to `+level / 2` instead of
    /// cancelling to zero. Pair with [`OutputFilter::DcBlock`] or a console
    /// analog filter to model the PCB AC-coupling capacitor.
    Unipolar,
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
    #[inline]
    fn tick(&mut self, variant: ChipVariant) -> bool {
        if variant.period_zero_is_constant_high() && self.period == 0 {
            self.counter = 0;
            let changed = !self.output_high;
            self.output_high = true;
            return changed;
        }
        if self.counter <= 1 {
            self.counter = if self.period == 0 { 1024 } else { self.period };
            self.output_high = !self.output_high;
            true
        } else {
            self.counter -= 1;
            false
        }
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

    #[inline]
    fn fixed_reload(&self) -> u16 {
        match self.control & 0x03 {
            0 => 0x10,
            1 => 0x20,
            _ => 0x40,
        }
    }

    #[inline]
    fn shift_lfsr(&mut self, variant: ChipVariant) -> bool {
        let old_bit = self.lfsr & 1;
        let feedback = if self.control & 0x04 != 0 {
            // White noise: XOR (Sega / TI) or XNOR (NCR 8496) parity of tapped bits.
            let parity = ((self.lfsr & variant.lfsr_white_taps()).count_ones() & 1) as u16;
            if variant.lfsr_uses_xnor() {
                parity ^ 1
            } else {
                parity
            }
        } else {
            // Periodic noise: recirculate output bit 0.
            old_bit
        };
        self.lfsr = (self.lfsr >> 1) | (feedback << variant.lfsr_shift_top());
        (self.lfsr & 1) != old_bit
    }

    #[inline]
    fn tick(&mut self, tone2_period: u16, tone2_rising: bool, variant: ChipVariant) -> bool {
        if self.control & 0x03 == 3 {
            // Rate 3: clocked directly by Tone 2's output rising edge (phase-locked).
            if variant.period_zero_is_constant_high() && tone2_period == 0 {
                // On Sega VDP, Tone 2 period 0 clamps its audio output high while
                // still clocking noise at maximum rate (period 1 -> shift every 2 ticks).
                self.flip_flop = !self.flip_flop;
                if self.flip_flop {
                    return self.shift_lfsr(variant);
                }
                return false;
            }
            if tone2_rising {
                return self.shift_lfsr(variant);
            }
            false
        } else if self.counter <= 1 {
            self.counter = self.fixed_reload();
            self.flip_flop = !self.flip_flop;
            if self.flip_flop {
                return self.shift_lfsr(variant);
            }
            false
        } else {
            self.counter -= 1;
            false
        }
    }
}

/// Internal synthesis core separated from the resampler and output filter for
/// zero-copy split borrows during rendering and mixing.
#[derive(Clone, Debug)]
pub(crate) struct Core {
    pub(crate) variant: ChipVariant,
    pub(crate) output_polarity: OutputPolarity,
    pub(crate) master_clock_hz: u32,
    pub(crate) master_clock_remainder: u32,
    /// Remaining master clocks the hardware `READY` pin is low (busy).
    pub(crate) busy_clocks: u32,
    /// When true, register writes arriving while `!is_ready()` are dropped.
    pub(crate) drop_writes_while_busy: bool,
    pub(crate) latched_channel: u8,
    pub(crate) latched_is_volume: bool,
    pub(crate) stereo_mask: u8,
    pub(crate) channel_mute_mask: u8,
    pub(crate) tones: [ToneChannel; 3],
    pub(crate) noise: NoiseChannel,
    /// Per-channel stereo contributions (`[left, right]`) updated incrementally
    /// in O(1) whenever a channel flips or its attenuation/pan/mute changes.
    ch_stereo: [[i32; 2]; CHANNEL_COUNT],
    /// Sum of `ch_stereo`, updated incrementally in O(1).
    cached_stereo: [i32; 2],
}

impl Core {
    fn power_on(variant: ChipVariant, master_clock_hz: u32) -> Self {
        let mut core = Self {
            variant,
            output_polarity: OutputPolarity::Bipolar,
            master_clock_hz,
            master_clock_remainder: 0,
            busy_clocks: 0,
            drop_writes_while_busy: false,
            latched_channel: 0,
            latched_is_volume: false,
            stereo_mask: 0xFF,
            channel_mute_mask: 0,
            tones: [ToneChannel::default(); 3],
            noise: NoiseChannel::new(variant),
            ch_stereo: [[0, 0]; CHANNEL_COUNT],
            cached_stereo: [0, 0],
        };
        core.recompute_stereo_cache();
        core
    }

    #[inline]
    fn channel_level(&self, attenuation: u8, output_high: bool) -> i32 {
        let level = VOLUME_TABLE[usize::from(attenuation & 0x0F)];
        let high = output_high ^ self.variant.inverts_output();
        match self.output_polarity {
            OutputPolarity::Bipolar => {
                if high {
                    level
                } else {
                    -level
                }
            }
            OutputPolarity::Unipolar => {
                if high {
                    level
                } else {
                    0
                }
            }
        }
    }

    #[inline]
    fn update_channel_cache(&mut self, ch: usize, raw_level: i32) {
        let new_pair = if self.channel_mute_mask & (1u8 << ch) != 0 {
            [0, 0]
        } else {
            [
                if self.stereo_mask & (1u8 << (ch + 4)) != 0 {
                    raw_level
                } else {
                    0
                },
                if self.stereo_mask & (1u8 << ch) != 0 {
                    raw_level
                } else {
                    0
                },
            ]
        };
        let old = self.ch_stereo[ch];
        self.cached_stereo[0] += new_pair[0] - old[0];
        self.cached_stereo[1] += new_pair[1] - old[1];
        self.ch_stereo[ch] = new_pair;
    }

    pub(crate) fn recompute_stereo_cache(&mut self) {
        let raw = [
            self.channel_level(self.tones[0].attenuation, self.tones[0].output_high),
            self.channel_level(self.tones[1].attenuation, self.tones[1].output_high),
            self.channel_level(self.tones[2].attenuation, self.tones[2].output_high),
            self.channel_level(self.noise.attenuation, self.noise.lfsr & 1 != 0),
        ];
        let mut sum = [0; 2];
        for (ch, &level) in raw.iter().enumerate() {
            let pair = if self.channel_mute_mask & (1u8 << ch) != 0 {
                [0, 0]
            } else {
                [
                    if self.stereo_mask & (1u8 << (ch + 4)) != 0 {
                        level
                    } else {
                        0
                    },
                    if self.stereo_mask & (1u8 << ch) != 0 {
                        level
                    } else {
                        0
                    },
                ]
            };
            self.ch_stereo[ch] = pair;
            sum[0] += pair[0];
            sum[1] += pair[1];
        }
        self.cached_stereo = sum;
    }

    #[inline]
    fn tick_all(&mut self) {
        let variant = self.variant;
        if self.tones[0].tick(variant) {
            let level = self.channel_level(self.tones[0].attenuation, self.tones[0].output_high);
            self.update_channel_cache(0, level);
        }
        if self.tones[1].tick(variant) {
            let level = self.channel_level(self.tones[1].attenuation, self.tones[1].output_high);
            self.update_channel_cache(1, level);
        }
        let prev_t2_high = self.tones[2].output_high;
        let t2_flipped = self.tones[2].tick(variant);
        if t2_flipped {
            let level = self.channel_level(self.tones[2].attenuation, self.tones[2].output_high);
            self.update_channel_cache(2, level);
        }
        let tone2_rising = t2_flipped && !prev_t2_high && self.tones[2].output_high;
        let tone2_period = self.tones[2].period;
        if self.noise.tick(tone2_period, tone2_rising, variant) {
            let level = self.channel_level(self.noise.attenuation, self.noise.lfsr & 1 != 0);
            self.update_channel_cache(3, level);
        }
    }

    #[inline]
    fn clock_native_channels(&mut self) -> [[i32; 2]; CHANNEL_COUNT] {
        if self.busy_clocks != 0 {
            self.busy_clocks = self
                .busy_clocks
                .saturating_sub(self.variant.clock_divider());
        }
        self.tick_all();
        self.ch_stereo
    }

    #[inline]
    fn clock_native_sample_inner(&mut self) -> [i32; 2] {
        self.tick_all();
        self.cached_stereo
    }

    #[inline]
    fn clock_native_sample(&mut self) -> [i32; 2] {
        if self.busy_clocks != 0 {
            self.busy_clocks = self
                .busy_clocks
                .saturating_sub(self.variant.clock_divider());
        }
        self.clock_native_sample_inner()
    }

    #[inline]
    fn safe_skip_ticks(&self) -> u16 {
        let sega_const = self.variant.period_zero_is_constant_high();
        let mut min_safe = if self.noise.control & 0x03 == 3 {
            if sega_const && self.tones[2].period == 0 {
                0
            } else {
                // Phase-locked to Tone 2's rising edge, so bounded by tones[2] below.
                u16::MAX
            }
        } else {
            self.noise.counter.saturating_sub(1)
        };
        for tone in &self.tones {
            let safe = if sega_const && tone.period == 0 {
                if tone.output_high { u16::MAX } else { 0 }
            } else {
                tone.counter.saturating_sub(1)
            };
            min_safe = min_safe.min(safe);
        }
        min_safe
    }
}

impl TickSource for Core {
    #[inline]
    fn current_stereo(&self) -> [i32; 2] {
        self.cached_stereo
    }

    #[inline]
    fn clock_tick(&mut self) -> ([i32; 2], u16) {
        let sample = self.clock_native_sample();
        (sample, self.safe_skip_ticks())
    }

    #[inline]
    fn skip_ticks(&mut self, count: u16) {
        let sega_const = self.variant.period_zero_is_constant_high();
        for tone in &mut self.tones {
            if !(sega_const && tone.period == 0) {
                tone.counter -= count;
            }
        }
        if self.noise.control & 0x03 != 3 {
            self.noise.counter -= count;
        }
        if self.busy_clocks != 0 {
            let clocks = u32::from(count).saturating_mul(self.variant.clock_divider());
            self.busy_clocks = self.busy_clocks.saturating_sub(clocks);
        }
    }
}

/// One SN76489 / SN76494 / Sega VDP / Game Gear / NCR 8496 PSG chip.
#[derive(Clone, Debug)]
pub struct Sn76489 {
    pub(crate) core: Core,
    pub(crate) resampler: Resampler,
    pub(crate) output_filter: FilterState,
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
        self.core.master_clock_hz = master_clock_hz;
        self.resampler = Resampler::new(self.resampler.mode);
        self
    }

    /// Selects the resampling mode for [`Sn76489::render_stereo_f32`],
    /// [`Sn76489::render_stereo_i16`], [`Sn76489::mix_stereo_f32`], and
    /// [`Sn76489::mix_stereo_i16`].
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

    /// Selects an optional console analog output filter applied by
    /// [`Sn76489::render_stereo_f32`], [`Sn76489::render_stereo_i16`],
    /// [`Sn76489::mix_stereo_f32`], and [`Sn76489::mix_stereo_i16`].
    #[must_use]
    pub fn with_output_filter(mut self, filter: OutputFilter) -> Self {
        self.set_output_filter(filter);
        self
    }

    /// Changes the optional output filter, resetting its delay state if the
    /// filter selection changed.
    pub fn set_output_filter(&mut self, filter: OutputFilter) {
        if self.output_filter.kind != filter {
            self.output_filter = FilterState::new(filter);
        }
    }

    /// The active optional output filter.
    pub fn output_filter(&self) -> OutputFilter {
        self.output_filter.kind
    }

    /// Selects the DAC output polarity ([`OutputPolarity::Bipolar`] default or
    /// hardware-authentic [`OutputPolarity::Unipolar`]).
    #[must_use]
    pub fn with_output_polarity(mut self, polarity: OutputPolarity) -> Self {
        self.set_output_polarity(polarity);
        self
    }

    /// Changes the DAC output polarity and immediately updates cached levels.
    pub fn set_output_polarity(&mut self, polarity: OutputPolarity) {
        if self.core.output_polarity != polarity {
            self.core.output_polarity = polarity;
            self.core.recompute_stereo_cache();
        }
    }

    /// The active DAC output polarity.
    pub fn output_polarity(&self) -> OutputPolarity {
        self.core.output_polarity
    }

    /// When enabled, register writes via [`Sn76489::write`] arriving while the
    /// `READY` line is busy (`!is_ready()`) are silently ignored rather than
    /// applied. Off by default so host VGM players can write back-to-back.
    #[must_use]
    pub fn with_drop_writes_while_busy(mut self, drop: bool) -> Self {
        self.set_drop_writes_while_busy(drop);
        self
    }

    /// Toggles strict busy-write dropping.
    pub fn set_drop_writes_while_busy(&mut self, drop: bool) {
        self.core.drop_writes_while_busy = drop;
    }

    /// Whether writes arriving while busy (`!is_ready()`) are dropped.
    pub fn drop_writes_while_busy(&self) -> bool {
        self.core.drop_writes_while_busy
    }

    /// Whether the hardware `READY` pin is high (ready for the next write).
    pub fn is_ready(&self) -> bool {
        self.core.busy_clocks == 0
    }

    /// Remaining master clocks until the `READY` pin returns high (`0` when ready).
    pub fn busy_master_clocks_remaining(&self) -> u32 {
        self.core.busy_clocks
    }

    fn power_on(variant: ChipVariant, master_clock_hz: u32) -> Self {
        Self {
            core: Core::power_on(variant, master_clock_hz),
            resampler: Resampler::default(),
            output_filter: FilterState::default(),
        }
    }

    /// Returns the chip to its power-on state (silent channels, reset LFSR,
    /// centered stereo, ready bus, cleared resampler and filter state). The
    /// variant, master clock, resample mode, output filter, output polarity,
    /// busy-drop setting and host channel mute mask stay.
    pub fn reset(&mut self) {
        let mute_mask = self.core.channel_mute_mask;
        let polarity = self.core.output_polarity;
        let drop_busy = self.core.drop_writes_while_busy;
        let mode = self.resampler.mode;
        let filter = self.output_filter.kind;
        *self = Self::power_on(self.core.variant, self.core.master_clock_hz);
        self.core.channel_mute_mask = mute_mask;
        self.core.output_polarity = polarity;
        self.core.drop_writes_while_busy = drop_busy;
        self.core.recompute_stereo_cache();
        self.resampler = Resampler::new(mode);
        self.output_filter = FilterState::new(filter);
    }

    /// The hardware variant.
    pub fn variant(&self) -> ChipVariant {
        self.core.variant
    }

    /// The master clock in hertz.
    pub fn master_clock_hz(&self) -> u32 {
        self.core.master_clock_hz
    }

    /// The native tick rate: `master_clock_hz / variant.clock_divider()`.
    pub fn native_sample_rate_hz(&self) -> f64 {
        f64::from(self.core.master_clock_hz) / f64::from(self.core.variant.clock_divider())
    }

    /// Writes a byte to the PSG register port (VGM command `0x50`, Mega Drive
    /// `$C00011` / `$7F11`, SMS/GG port `$7F`).
    ///
    /// - Bit 7 set (`1 CC T DDDD`): latches channel `CC` (0..=3) and register
    ///   type `T` (0 = tone/noise, 1 = volume), and writes the low 4 bits.
    /// - Bit 7 clear (`0 X DDDDDD`): writes the upper 6 bits of the latched
    ///   tone period, or the low bits of the latched volume/noise register.
    ///
    /// Asserts the `READY` busy window (`32` master clocks, or `4` on
    /// [`ChipVariant::TiSn76494`]). When [`Sn76489::drop_writes_while_busy`] is
    /// enabled and `!is_ready()`, the write is ignored.
    pub fn write(&mut self, value: u8) {
        if self.core.drop_writes_while_busy && self.core.busy_clocks > 0 {
            return;
        }
        self.core.busy_clocks = self.core.variant.ready_clocks();
        if value & 0x80 != 0 {
            self.core.latched_channel = (value >> 5) & 0x03;
            self.core.latched_is_volume = value & 0x10 != 0;
            let data = value & 0x0F;
            if self.core.latched_is_volume {
                self.set_attenuation(self.core.latched_channel, data);
            } else if self.core.latched_channel < 3 {
                let tone = &mut self.core.tones[usize::from(self.core.latched_channel)];
                tone.period = (tone.period & 0x3F0) | u16::from(data);
            } else {
                self.write_noise_control(data & 0x07);
            }
        } else {
            let data = value & 0x3F;
            if self.core.latched_is_volume {
                self.set_attenuation(self.core.latched_channel, data & 0x0F);
            } else if self.core.latched_channel < 3 {
                let tone = &mut self.core.tones[usize::from(self.core.latched_channel)];
                tone.period = (u16::from(data) << 4) | (tone.period & 0x00F);
            } else {
                self.write_noise_control(data & 0x07);
            }
        }
    }

    fn write_noise_control(&mut self, new_control: u8) {
        let mode_changed = (self.core.noise.control ^ new_control) & 0x04 != 0;
        self.core.noise.control = new_control;
        if !self.core.variant.lfsr_reset_on_mode_change_only() || mode_changed {
            self.core.noise.lfsr = self.core.variant.lfsr_seed();
            let level = self
                .core
                .channel_level(self.core.noise.attenuation, self.core.noise.lfsr & 1 != 0);
            self.core.update_channel_cache(3, level);
        }
    }

    fn set_attenuation(&mut self, channel: u8, attenuation: u8) {
        let att = attenuation & 0x0F;
        let ch = usize::from(channel);
        if ch < 3 {
            self.core.tones[ch].attenuation = att;
            let level = self
                .core
                .channel_level(att, self.core.tones[ch].output_high);
            self.core.update_channel_cache(ch, level);
        } else {
            self.core.noise.attenuation = att;
            let level = self.core.channel_level(att, self.core.noise.lfsr & 1 != 0);
            self.core.update_channel_cache(3, level);
        }
    }

    /// Writes the Game Gear stereo panning register (port `$06` / VGM `$4F`).
    ///
    /// Bits 0–3 enable channels 0–3 on the right side; bits 4–7 enable
    /// channels 0–3 on the left side. On non-Game Gear variants this is a
    /// no-op and all channels remain centered (`0xFF`).
    pub fn write_stereo(&mut self, value: u8) {
        if self.core.variant == ChipVariant::SegaGameGear {
            self.core.stereo_mask = value;
            self.core.recompute_stereo_cache();
        }
    }

    /// Current stereo panning mask (`0xFF` on mono variants).
    pub fn stereo_mask(&self) -> u8 {
        self.core.stereo_mask
    }

    /// Sets the host channel mute bitmask (bits 0–2 = tones 0–2, bit 3 = noise).
    ///
    /// Muted channels continue ticking internally so unmuting resumes in phase.
    /// Host mutes persist across [`Sn76489::reset`].
    pub fn set_channel_mute_mask(&mut self, mask: u8) {
        self.core.channel_mute_mask = mask & ALL_CHANNELS_MASK;
        self.core.recompute_stereo_cache();
    }

    /// Current host channel mute bitmask.
    pub fn channel_mute_mask(&self) -> u8 {
        self.core.channel_mute_mask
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
            self.core.channel_mute_mask |= bit;
        } else {
            self.core.channel_mute_mask &= !bit;
        }
        self.core.recompute_stereo_cache();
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
        self.core.channel_mute_mask & (1u8 << channel) != 0
    }

    /// Read-only snapshot of tone channel `channel` (`0..3`).
    ///
    /// # Panics
    ///
    /// Panics when `channel >= 3`.
    pub fn tone_state(&self, channel: usize) -> ToneState {
        assert!(channel < 3, "tone channel index {channel} out of range");
        let tone = self.core.tones[channel];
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
            mode: if self.core.noise.control & 0x04 != 0 {
                NoiseMode::White
            } else {
                NoiseMode::Periodic
            },
            rate: self.core.noise.control & 0x03,
            counter: self.core.noise.counter,
            attenuation: self.core.noise.attenuation,
            lfsr: self.core.noise.lfsr,
            output_high: self.core.noise.lfsr & 1 != 0,
        }
    }

    /// Currently latched channel index (`0..=3`).
    pub fn latched_channel(&self) -> u8 {
        self.core.latched_channel
    }

    /// Whether the current register latch targets volume (`true`) or
    /// tone/noise (`false`).
    pub fn latched_is_volume(&self) -> bool {
        self.core.latched_is_volume
    }

    /// Master clocks accumulated toward the next native tick via
    /// [`Sn76489::advance_master_clocks`].
    pub fn pending_master_clocks(&self) -> u32 {
        self.core.master_clock_remainder
    }

    /// Advances the chip by `clocks` master clock cycles, updating `READY`
    /// timing and calling `on_sample` with each native stereo sample emitted
    /// whenever `variant.clock_divider()` master clocks elapse.
    pub fn advance_master_clocks(&mut self, clocks: u32, mut on_sample: impl FnMut([i32; 2])) {
        self.core.busy_clocks = self.core.busy_clocks.saturating_sub(clocks);
        let div = u64::from(self.core.variant.clock_divider());
        let total = u64::from(self.core.master_clock_remainder) + u64::from(clocks);
        let ticks = total / div;
        self.core.master_clock_remainder = (total % div) as u32;
        for _ in 0..ticks {
            on_sample(self.core.clock_native_sample_inner());
        }
    }

    /// Advances one native tick and returns each channel's individual
    /// `[left, right]` output (range `±2047` per channel). Muted channels
    /// return `[0, 0]`. Summing the four pairs equals
    /// [`Sn76489::clock_native_sample`].
    pub fn clock_native_channels(&mut self) -> [[i32; 2]; CHANNEL_COUNT] {
        self.core.clock_native_channels()
    }

    /// Advances one native tick and returns the summed stereo `[left, right]`
    /// output in `±8188`.
    pub fn clock_native_sample(&mut self) -> [i32; 2] {
        self.core.clock_native_sample()
    }

    /// Fills `out` with native stereo samples using event-driven run-length
    /// skipping. Bit-for-bit identical to calling [`Sn76489::clock_native_sample`]
    /// in a loop.
    pub fn clock_native_samples(&mut self, mut out: &mut [[i32; 2]]) {
        while !out.is_empty() {
            let (sample, safe) = self.core.clock_tick();
            let run = (1 + usize::from(safe)).min(out.len());
            if run > 1 {
                self.core.skip_ticks((run - 1) as u16);
            }
            out[..run].fill(sample);
            out = &mut out[run..];
        }
    }

    /// Advances one native tick and scales [`Sn76489::clock_native_sample`] to
    /// signed 16-bit PCM (`native × 4`, matching `f32 × 32768`).
    pub fn clock_sample_i16(&mut self) -> [i16; 2] {
        self.clock_native_sample().map(|side| {
            i16::try_from(side * I16_SCALE).expect("four PSG channels times 4 fit 16 bits")
        })
    }

    /// Fills `out` with native 16-bit PCM stereo samples (`native × 4`) using
    /// event-driven run-length skipping. Bit-for-bit identical to calling
    /// [`Sn76489::clock_sample_i16`] in a loop.
    pub fn clock_samples_i16(&mut self, mut out: &mut [[i16; 2]]) {
        while !out.is_empty() {
            let (sample, safe) = self.core.clock_tick();
            let run = (1 + usize::from(safe)).min(out.len());
            if run > 1 {
                self.core.skip_ticks((run - 1) as u16);
            }
            let pcm = [
                (sample[0] * I16_SCALE) as i16,
                (sample[1] * I16_SCALE) as i16,
            ];
            out[..run].fill(pcm);
            out = &mut out[run..];
        }
    }

    /// Fills `out` with `[left, right]` normalized `f32` frames (`±8192` native
    /// = `±1.0`) at `sample_rate_hz`, applying the active [`OutputFilter`].
    /// Calls continue seamlessly across chunks.
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn render_stereo_f32(&mut self, sample_rate_hz: u32, out: &mut [[f32; 2]]) {
        let master = self.core.master_clock_hz;
        let div = self.core.variant.clock_divider();
        self.resampler
            .render_f32(master, div, sample_rate_hz, out, &mut self.core);
        self.output_filter.prepare(sample_rate_hz);
        if !self.output_filter.is_bypass() {
            for frame in out {
                *frame = self.output_filter.process(*frame);
            }
        }
    }

    /// Adds `gain`-scaled `[left, right]` normalized `f32` frames at
    /// `sample_rate_hz` into `out` without allocating a temporary buffer.
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn mix_stereo_f32(&mut self, sample_rate_hz: u32, gain: f32, out: &mut [[f32; 2]]) {
        let master = self.core.master_clock_hz;
        let div = self.core.variant.clock_divider();
        let filter = &mut self.output_filter;
        filter.prepare(sample_rate_hz);
        self.resampler.mix_f32(
            master,
            div,
            sample_rate_hz,
            gain,
            out,
            &mut self.core,
            |frame| filter.process(frame),
        );
    }

    /// Fills `out` with 16-bit stereo PCM frames at `sample_rate_hz`, applying
    /// the active [`OutputFilter`].
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn render_stereo_i16(&mut self, sample_rate_hz: u32, out: &mut [[i16; 2]]) {
        let master = self.core.master_clock_hz;
        let div = self.core.variant.clock_divider();
        let filter = &mut self.output_filter;
        filter.prepare(sample_rate_hz);
        self.resampler
            .render_i16(master, div, sample_rate_hz, out, &mut self.core, |frame| {
                filter.process(frame)
            });
    }

    /// Saturatingly adds `gain`-scaled 16-bit stereo PCM frames at
    /// `sample_rate_hz` into `out` without allocating a temporary buffer.
    ///
    /// # Panics
    ///
    /// Panics when `sample_rate_hz` is 0.
    pub fn mix_stereo_i16(&mut self, sample_rate_hz: u32, gain: f32, out: &mut [[i16; 2]]) {
        let master = self.core.master_clock_hz;
        let div = self.core.variant.clock_divider();
        let filter = &mut self.output_filter;
        filter.prepare(sample_rate_hz);
        self.resampler.mix_i16(
            master,
            div,
            sample_rate_hz,
            gain,
            out,
            &mut self.core,
            |frame| filter.process(frame),
        );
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
            ChipVariant::TiSn76494,
            ChipVariant::Ncr8496,
        ] {
            let mut psg = Sn76489::new(variant);
            assert_eq!(psg.stereo_mask(), 0xFF);
            assert!(psg.is_ready());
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
        psg.core.noise.lfsr = 0x0001;
        psg.core.recompute_stereo_cache();
        let native = psg.clock_native_sample();
        assert_eq!(native, [4 * 2047, 4 * 2047]);
        psg.core.noise.lfsr = 0x0001;
        psg.core.recompute_stereo_cache();
        assert_eq!(psg.clock_sample_i16(), [32752, 32752]);
    }

    #[test]
    fn event_driven_skip_matches_tick_by_tick_bit_for_bit() {
        struct NoSkipSource(Core);
        impl TickSource for NoSkipSource {
            fn current_stereo(&self) -> [i32; 2] {
                self.0.cached_stereo
            }
            fn clock_tick(&mut self) -> ([i32; 2], u16) {
                (self.0.clock_native_sample(), 0)
            }
            fn skip_ticks(&mut self, _count: u16) {}
        }

        for variant in [
            ChipVariant::SegaVdp,
            ChipVariant::SegaGameGear,
            ChipVariant::TiSn76489,
            ChipVariant::TiSn76494,
            ChipVariant::Ncr8496,
        ] {
            for mode in [
                ResampleMode::BandLimited,
                ResampleMode::Average,
                ResampleMode::Nearest,
            ] {
                for rate in [22_050u32, 44_100, 48_000, 96_000] {
                    let mut fast = Sn76489::new(variant).with_resample_mode(mode);
                    fast.write_stereo(0xD5);
                    for (ch, p) in [(0u8, 0u16), (1, 17), (2, 254)] {
                        fast.write(0x80 | (ch << 5) | (p & 0x0F) as u8);
                        fast.write((p >> 4) as u8);
                        fast.write(0x90 | (ch << 5) | ch);
                    }
                    fast.write(0xE7);
                    fast.write(0xF1);

                    let mut slow_src = NoSkipSource(fast.core.clone());
                    let mut slow_resampler = Resampler::new(mode);
                    let mut fast_buf = vec![[0.0_f32; 2]; 1024];
                    let mut slow_buf = vec![[0.0_f32; 2]; 1024];

                    fast.render_stereo_f32(rate, &mut fast_buf);
                    slow_resampler.render_f32(
                        fast.core.master_clock_hz,
                        variant.clock_divider(),
                        rate,
                        &mut slow_buf,
                        &mut slow_src,
                    );

                    assert_eq!(fast_buf, slow_buf, "{variant:?} {mode:?} @ {rate}");
                    assert_eq!(fast.core.tones, slow_src.0.tones);
                    assert_eq!(fast.core.noise, slow_src.0.noise);
                    assert_eq!(fast.core.busy_clocks, slow_src.0.busy_clocks);
                    assert_eq!(fast.resampler, slow_resampler);
                }
            }
        }
    }
}
