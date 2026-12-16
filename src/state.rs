//! Deterministic, dependency-free binary save-state snapshots (`#![no_std]`).

use core::fmt;

use crate::filter::{FilterState, OutputFilter};
use crate::resample::{ResampleMode, Resampler, denominator_for};
use crate::resample_blep::{BLEP_RING, BlepState};
use crate::{
    ALL_CHANNELS_MASK, CHANNEL_COUNT, ChipVariant, Core, NoiseChannel, OutputPolarity, Sn76489,
    ToneChannel,
};

const MAGIC: [u8; 4] = *b"PSG1";
const VERSION: u16 = 3;

/// Exact byte length of a serialized [`Sn76489`] snapshot.
pub const STATE_SIZE: usize = 649;

/// Error returned when saving to a wrong-sized slice or loading a corrupt
/// snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    /// The supplied buffer length did not equal [`STATE_SIZE`].
    InvalidLength { expected: usize, actual: usize },
    /// The snapshot did not start with the `"PSG1"` header magic.
    InvalidMagic,
    /// The snapshot version is not supported by this crate.
    UnsupportedVersion(u16),
    /// A serialized field failed validation.
    InvalidData(&'static str),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            StateError::InvalidLength { expected, actual } => {
                write!(
                    f,
                    "invalid state length: expected {expected} bytes, got {actual}"
                )
            }
            StateError::InvalidMagic => write!(f, "invalid SN76489 state header magic"),
            StateError::UnsupportedVersion(v) => {
                write!(f, "unsupported SN76489 state version {v}")
            }
            StateError::InvalidData(msg) => write!(f, "invalid SN76489 state data: {msg}"),
        }
    }
}

impl core::error::Error for StateError {}

struct Writer<'a> {
    buf: &'a mut [u8],
    pos: usize,
}

impl<'a> Writer<'a> {
    fn new(buf: &'a mut [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn u8(&mut self, value: u8) {
        self.buf[self.pos] = value;
        self.pos += 1;
    }

    fn bool(&mut self, value: bool) {
        self.u8(u8::from(value));
    }

    fn u16(&mut self, value: u16) {
        self.buf[self.pos..self.pos + 2].copy_from_slice(&value.to_le_bytes());
        self.pos += 2;
    }

    fn u32(&mut self, value: u32) {
        self.buf[self.pos..self.pos + 4].copy_from_slice(&value.to_le_bytes());
        self.pos += 4;
    }

    fn i32(&mut self, value: i32) {
        self.u32(value as u32);
    }

    fn u64(&mut self, value: u64) {
        self.buf[self.pos..self.pos + 8].copy_from_slice(&value.to_le_bytes());
        self.pos += 8;
    }

    fn i64(&mut self, value: i64) {
        self.u64(value as u64);
    }

    fn f64(&mut self, value: f64) {
        self.u64(value.to_bits());
    }

    fn bytes(&mut self, slice: &[u8]) {
        let end = self.pos + slice.len();
        self.buf[self.pos..end].copy_from_slice(slice);
        self.pos = end;
    }
}

struct Reader<'a> {
    buf: &'a [u8],
    pos: usize,
}

impl<'a> Reader<'a> {
    fn new(buf: &'a [u8]) -> Self {
        Self { buf, pos: 0 }
    }

    fn u8(&mut self) -> u8 {
        let v = self.buf[self.pos];
        self.pos += 1;
        v
    }

    fn bool(&mut self, field: &'static str) -> Result<bool, StateError> {
        match self.u8() {
            0 => Ok(false),
            1 => Ok(true),
            _ => Err(StateError::InvalidData(field)),
        }
    }

    fn u16(&mut self) -> u16 {
        let v = u16::from_le_bytes([self.buf[self.pos], self.buf[self.pos + 1]]);
        self.pos += 2;
        v
    }

    fn u32(&mut self) -> u32 {
        let v = u32::from_le_bytes([
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ]);
        self.pos += 4;
        v
    }

    fn i32(&mut self) -> i32 {
        self.u32() as i32
    }

    fn u64(&mut self) -> u64 {
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&self.buf[self.pos..self.pos + 8]);
        self.pos += 8;
        u64::from_le_bytes(bytes)
    }

    fn i64(&mut self) -> i64 {
        self.u64() as i64
    }

    fn f64(&mut self, field: &'static str) -> Result<f64, StateError> {
        let v = f64::from_bits(self.u64());
        if !v.is_finite() {
            return Err(StateError::InvalidData(field));
        }
        Ok(v)
    }

    fn magic(&mut self) -> [u8; 4] {
        let b = [
            self.buf[self.pos],
            self.buf[self.pos + 1],
            self.buf[self.pos + 2],
            self.buf[self.pos + 3],
        ];
        self.pos += 4;
        b
    }
}

pub(crate) fn save_into(chip: &Sn76489, out: &mut [u8]) -> Result<(), StateError> {
    if out.len() != STATE_SIZE {
        return Err(StateError::InvalidLength {
            expected: STATE_SIZE,
            actual: out.len(),
        });
    }
    let core = &chip.core;
    let mut w = Writer::new(out);
    // Header: 8 bytes
    w.bytes(&MAGIC);
    w.u16(VERSION);
    let variant_tag = match core.variant {
        ChipVariant::SegaVdp => 0,
        ChipVariant::SegaGameGear => 1,
        ChipVariant::TiSn76489 => 2,
        ChipVariant::TiSn76494 => 3,
        ChipVariant::Ncr8496 => 4,
    };
    w.u8(variant_tag);
    let flags = u8::from(core.output_polarity == OutputPolarity::Unipolar)
        | (u8::from(core.drop_writes_while_busy) << 1);
    w.u8(flags);

    // Globals: 16 bytes
    w.u32(core.master_clock_hz);
    w.u32(core.master_clock_remainder);
    w.u32(core.busy_clocks);
    w.u8(core.latched_channel);
    w.bool(core.latched_is_volume);
    w.u8(core.stereo_mask);
    w.u8(core.channel_mute_mask);

    // 3 Tone channels: 3 * 6 = 18 bytes
    for tone in &core.tones {
        w.u16(tone.period);
        w.u16(tone.counter);
        w.u8(tone.attenuation);
        w.bool(tone.output_high);
    }

    // Noise channel: 8 bytes
    w.u8(core.noise.control);
    w.u16(core.noise.counter);
    w.u8(core.noise.attenuation);
    w.bool(core.noise.flip_flop);
    w.u16(core.noise.lfsr);
    w.u8(0);

    // Resampler: 21 + 537 = 558 bytes
    let mode_tag = match chip.resampler.mode {
        ResampleMode::BandLimited => 0,
        ResampleMode::Average => 1,
        ResampleMode::Nearest => 2,
    };
    w.u8(mode_tag);
    w.u32(chip.resampler.rate_hz);
    w.i32(chip.resampler.current[0]);
    w.i32(chip.resampler.current[1]);
    w.u64(chip.resampler.remaining);

    let blep = &chip.resampler.blep;
    w.i32(blep.last_input[0]);
    w.i32(blep.last_input[1]);
    w.i64(blep.integrator[0]);
    w.i64(blep.integrator[1]);
    for &v in &blep.buf_l {
        w.i64(v);
    }
    for &v in &blep.buf_r {
        w.i64(v);
    }
    w.u8(blep.read_idx);

    // Output filter: 41 bytes -> total 649 bytes
    let (filter_tag, filter_cutoff) = match chip.output_filter.kind {
        OutputFilter::None => (0u8, 0u32),
        OutputFilter::DcBlock => (1, 0),
        OutputFilter::MegaDriveModel1 => (2, 0),
        OutputFilter::MegaDriveModel1Va3 => (3, 0),
        OutputFilter::MegaDriveModel2 => (4, 0),
        OutputFilter::LowPass { cutoff_hz } => (5, cutoff_hz),
    };
    w.u8(filter_tag);
    w.u32(filter_cutoff);
    w.u32(chip.output_filter.rate_hz);
    for &z in &chip.output_filter.z1 {
        w.f64(z);
    }
    for &z in &chip.output_filter.z2 {
        w.f64(z);
    }

    debug_assert_eq!(w.pos, STATE_SIZE);
    Ok(())
}

pub(crate) fn load(data: &[u8]) -> Result<Sn76489, StateError> {
    if data.len() != STATE_SIZE {
        return Err(StateError::InvalidLength {
            expected: STATE_SIZE,
            actual: data.len(),
        });
    }
    let mut r = Reader::new(data);
    if r.magic() != MAGIC {
        return Err(StateError::InvalidMagic);
    }
    let version = r.u16();
    if version != VERSION {
        return Err(StateError::UnsupportedVersion(version));
    }
    let variant = match r.u8() {
        0 => ChipVariant::SegaVdp,
        1 => ChipVariant::SegaGameGear,
        2 => ChipVariant::TiSn76489,
        3 => ChipVariant::TiSn76494,
        4 => ChipVariant::Ncr8496,
        _ => return Err(StateError::InvalidData("chip variant")),
    };
    let flags = r.u8();
    if flags & !0x03 != 0 {
        return Err(StateError::InvalidData("header flags"));
    }
    let output_polarity = if flags & 0x01 != 0 {
        OutputPolarity::Unipolar
    } else {
        OutputPolarity::Bipolar
    };
    let drop_writes_while_busy = flags & 0x02 != 0;

    let master_clock_hz = r.u32();
    if master_clock_hz == 0 {
        return Err(StateError::InvalidData("master_clock_hz must be positive"));
    }
    let master_clock_remainder = r.u32();
    if master_clock_remainder >= variant.clock_divider() {
        return Err(StateError::InvalidData("master_clock_remainder"));
    }
    let busy_clocks = r.u32();
    if busy_clocks > variant.ready_clocks() {
        return Err(StateError::InvalidData("busy_clocks"));
    }
    let latched_channel = r.u8();
    if latched_channel > 3 {
        return Err(StateError::InvalidData("latched_channel"));
    }
    let latched_is_volume = r.bool("latched_is_volume")?;
    let stereo_mask = r.u8();
    let channel_mute_mask = r.u8();
    if channel_mute_mask > ALL_CHANNELS_MASK {
        return Err(StateError::InvalidData("channel_mute_mask"));
    }

    let mut tones = [ToneChannel::default(); 3];
    for tone in &mut tones {
        let period = r.u16();
        let counter = r.u16();
        let attenuation = r.u8();
        let output_high = r.bool("tone.output_high")?;
        if period > 0x3FF || counter > 1024 || attenuation > 15 {
            return Err(StateError::InvalidData("tone channel out of range"));
        }
        *tone = ToneChannel {
            period,
            counter,
            attenuation,
            output_high,
        };
    }

    let control = r.u8();
    let counter = r.u16();
    let attenuation = r.u8();
    let flip_flop = r.bool("noise.flip_flop")?;
    let lfsr = r.u16();
    let _pad = r.u8();
    if control > 7 || counter > 1024 || attenuation > 15 {
        return Err(StateError::InvalidData("noise channel out of range"));
    }
    if variant.is_15_bit_lfsr() && lfsr > 0x7FFF {
        return Err(StateError::InvalidData("15-bit LFSR out of range"));
    }
    let noise = NoiseChannel {
        control,
        counter,
        attenuation,
        flip_flop,
        lfsr,
    };

    let mode = match r.u8() {
        0 => ResampleMode::BandLimited,
        1 => ResampleMode::Average,
        2 => ResampleMode::Nearest,
        _ => return Err(StateError::InvalidData("resample mode")),
    };
    let rate_hz = r.u32();
    let current = [r.i32(), r.i32()];
    if current[0].unsigned_abs() > 8192 || current[1].unsigned_abs() > 8192 {
        return Err(StateError::InvalidData("resampler current out of range"));
    }
    let remaining = r.u64();
    if rate_hz > 0 {
        let denom = denominator_for(variant.clock_divider(), rate_hz);
        if remaining > denom {
            return Err(StateError::InvalidData("resampler remaining out of range"));
        }
    } else if remaining != 0 {
        return Err(StateError::InvalidData("unprimed resampler remaining"));
    }

    const MAX_BLEP_ACC: u64 = 1u64 << 44;
    let last_input = [r.i32(), r.i32()];
    if last_input[0].unsigned_abs() > 8192 || last_input[1].unsigned_abs() > 8192 {
        return Err(StateError::InvalidData("blep.last_input out of range"));
    }
    let integrator = [r.i64(), r.i64()];
    if integrator[0].unsigned_abs() > MAX_BLEP_ACC || integrator[1].unsigned_abs() > MAX_BLEP_ACC {
        return Err(StateError::InvalidData("blep.integrator out of range"));
    }
    let mut buf_l = [0i64; BLEP_RING];
    for slot in &mut buf_l {
        let v = r.i64();
        if v.unsigned_abs() > MAX_BLEP_ACC {
            return Err(StateError::InvalidData("blep.buf_l out of range"));
        }
        *slot = v;
    }
    let mut buf_r = [0i64; BLEP_RING];
    for slot in &mut buf_r {
        let v = r.i64();
        if v.unsigned_abs() > MAX_BLEP_ACC {
            return Err(StateError::InvalidData("blep.buf_r out of range"));
        }
        *slot = v;
    }
    let read_idx = r.u8();
    if usize::from(read_idx) >= BLEP_RING {
        return Err(StateError::InvalidData("blep.read_idx out of range"));
    }
    let resampler = Resampler {
        mode,
        rate_hz,
        current,
        remaining,
        blep: BlepState {
            last_input,
            integrator,
            buf_l,
            buf_r,
            read_idx,
        },
    };

    let filter_tag = r.u8();
    let filter_cutoff = r.u32();
    let filter_kind = match filter_tag {
        0 => OutputFilter::None,
        1 => OutputFilter::DcBlock,
        2 => OutputFilter::MegaDriveModel1,
        3 => OutputFilter::MegaDriveModel1Va3,
        4 => OutputFilter::MegaDriveModel2,
        5 => OutputFilter::LowPass {
            cutoff_hz: filter_cutoff,
        },
        _ => return Err(StateError::InvalidData("output filter kind")),
    };
    let filter_rate = r.u32();
    let z1 = [r.f64("filter.z1[0]")?, r.f64("filter.z1[1]")?];
    let z2 = [r.f64("filter.z2[0]")?, r.f64("filter.z2[1]")?];
    if z1[0].abs() > 1e6 || z1[1].abs() > 1e6 || z2[0].abs() > 1e6 || z2[1].abs() > 1e6 {
        return Err(StateError::InvalidData("filter delay state out of range"));
    }
    let mut output_filter = FilterState::new(filter_kind);
    output_filter.rate_hz = filter_rate;
    output_filter.z1 = z1;
    output_filter.z2 = z2;
    output_filter.recompute_coefficients();

    debug_assert_eq!(r.pos, STATE_SIZE);

    let mut core = Core {
        variant,
        output_polarity,
        master_clock_hz,
        master_clock_remainder,
        busy_clocks,
        drop_writes_while_busy,
        latched_channel,
        latched_is_volume,
        stereo_mask: if variant == ChipVariant::SegaGameGear {
            stereo_mask
        } else {
            0xFF
        },
        channel_mute_mask,
        tones,
        noise,
        ch_stereo: [[0, 0]; CHANNEL_COUNT],
        cached_stereo: [0, 0],
    };
    core.recompute_stereo_cache();

    Ok(Sn76489 {
        core,
        resampler,
        output_filter,
    })
}
