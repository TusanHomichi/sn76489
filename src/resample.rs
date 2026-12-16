//! Exact-fraction resampling from the PSG native tick rate (`clock / divider`,
//! ~223.7 kHz on NTSC SN76489 / Sega VDP) to a host audio sample rate.
//!
//! Because square waves and high-rate LFSR noise carry energy far past 24 kHz,
//! naive point sampling aliases severely. [`ResampleMode::BandLimited`] (the
//! default) integrates every output transition through a 64-phase, 16-tap
//! Blackman-windowed-sinc BLEP kernel with exact integer accumulation (>70 dB
//! alias suppression, flat audible passband, zero DC drift) while skipping
//! constant spans at event-driven speed. [`ResampleMode::Average`] (zero-latency
//! boxcar integration) and [`ResampleMode::Nearest`] are also available.

use crate::resample_blep::{BLEP_PHASES, BLEP_SUB_STEPS, BLEP_UNIT, BlepState};

/// Full scale of the native stereo output (`4 × 2047` fits `±8192`).
pub(crate) const NATIVE_FULL_SCALE: f64 = 8192.0;
const INV_NATIVE_FULL_SCALE: f64 = 1.0 / NATIVE_FULL_SCALE;
const INV_BLEP_FULL_SCALE: f64 = 1.0 / ((BLEP_UNIT as f64) * NATIVE_FULL_SCALE);

/// Native tick generator supporting exact event-driven skipping across
/// constant-output spans.
pub(crate) trait TickSource {
    /// Current stereo output level before advancing the next tick.
    fn current_stereo(&self) -> [i32; 2];

    /// Advances one native tick and returns `(stereo_sample, extra_constant_ticks)`
    /// where `extra_constant_ticks` is the number of subsequent native ticks
    /// guaranteed to produce the exact same sample without flipping any channel.
    fn clock_tick(&mut self) -> ([i32; 2], u16);

    /// Advances `count` additional constant ticks (`count <= extra_constant_ticks`).
    fn skip_ticks(&mut self, count: u16);
}

/// Resampling strategy used by [`crate::Sn76489::render_stereo_f32`],
/// [`crate::Sn76489::render_stereo_i16`], [`crate::Sn76489::mix_stereo_f32`],
/// and [`crate::Sn76489::mix_stereo_i16`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ResampleMode {
    /// Event-driven polyphase Blackman-windowed-sinc band-limited step (BLEP)
    /// synthesis (default): >70 dB alias rejection, flat audible passband,
    /// sub-tick transition placement, and exact integer zero-drift integration
    /// (8 output samples group delay).
    #[default]
    BandLimited,
    /// Exact zero-latency boxcar integration across each host sample window.
    Average,
    /// Point-sampled nearest tick (zero averaging latency).
    Nearest,
}

/// Resampler state tracking fractional position over `clock_divider × rate_hz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resampler {
    pub(crate) mode: ResampleMode,
    /// Host rate `remaining` is scaled to, or `0` before first render.
    pub(crate) rate_hz: u32,
    /// Current native tick held across a frame boundary (Average / Nearest).
    pub(crate) current: [i32; 2],
    /// Remaining unconsumed fraction of the current tick (in `1 / (divider × rate_hz)`).
    pub(crate) remaining: u64,
    /// Exact-integer BLEP step integrator state (`BandLimited` mode).
    pub(crate) blep: BlepState,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new(ResampleMode::BandLimited)
    }
}

impl Resampler {
    pub(crate) const fn new(mode: ResampleMode) -> Self {
        Self {
            mode,
            rate_hz: 0,
            current: [0, 0],
            remaining: 0,
            blep: BlepState::new(),
        }
    }

    pub(crate) fn render_f32(
        &mut self,
        master_clock_hz: u32,
        clock_divider: u32,
        rate_hz: u32,
        out: &mut [[f32; 2]],
        source: &mut impl TickSource,
    ) {
        self.prepare(clock_divider, rate_hz, source);
        let denom = denominator_for(clock_divider, rate_hz);
        let step = u64::from(master_clock_hz);
        match self.mode {
            ResampleMode::BandLimited => {
                self.sync_blep_write(source);
                for frame in out {
                    *frame = self.next_blep(step, denom, source);
                }
            }
            ResampleMode::Average => {
                let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
                for frame in out {
                    *frame = self.next_average(step, denom, inv_scale, source);
                }
            }
            ResampleMode::Nearest => {
                for frame in out {
                    *frame = self.next_nearest(step, denom, source);
                }
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal zero-copy split-borrow render helper"
    )]
    pub(crate) fn mix_f32(
        &mut self,
        master_clock_hz: u32,
        clock_divider: u32,
        rate_hz: u32,
        gain: f32,
        out: &mut [[f32; 2]],
        source: &mut impl TickSource,
        mut post: impl FnMut([f32; 2]) -> [f32; 2],
    ) {
        self.prepare(clock_divider, rate_hz, source);
        let denom = denominator_for(clock_divider, rate_hz);
        let step = u64::from(master_clock_hz);
        match self.mode {
            ResampleMode::BandLimited => {
                self.sync_blep_write(source);
                for frame in out {
                    let [l, r] = post(self.next_blep(step, denom, source));
                    frame[0] += l * gain;
                    frame[1] += r * gain;
                }
            }
            ResampleMode::Average => {
                let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
                for frame in out {
                    let [l, r] = post(self.next_average(step, denom, inv_scale, source));
                    frame[0] += l * gain;
                    frame[1] += r * gain;
                }
            }
            ResampleMode::Nearest => {
                for frame in out {
                    let [l, r] = post(self.next_nearest(step, denom, source));
                    frame[0] += l * gain;
                    frame[1] += r * gain;
                }
            }
        }
    }

    pub(crate) fn render_i16(
        &mut self,
        master_clock_hz: u32,
        clock_divider: u32,
        rate_hz: u32,
        out: &mut [[i16; 2]],
        source: &mut impl TickSource,
        mut post: impl FnMut([f32; 2]) -> [f32; 2],
    ) {
        self.prepare(clock_divider, rate_hz, source);
        let denom = denominator_for(clock_divider, rate_hz);
        let step = u64::from(master_clock_hz);
        match self.mode {
            ResampleMode::BandLimited => {
                self.sync_blep_write(source);
                for frame in out {
                    let [l, r] = post(self.next_blep(step, denom, source));
                    *frame = [f32_to_i16(l), f32_to_i16(r)];
                }
            }
            ResampleMode::Average => {
                let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
                for frame in out {
                    let [l, r] = post(self.next_average(step, denom, inv_scale, source));
                    *frame = [f32_to_i16(l), f32_to_i16(r)];
                }
            }
            ResampleMode::Nearest => {
                for frame in out {
                    let [l, r] = post(self.next_nearest(step, denom, source));
                    *frame = [f32_to_i16(l), f32_to_i16(r)];
                }
            }
        }
    }

    #[expect(
        clippy::too_many_arguments,
        reason = "internal zero-copy split-borrow render helper"
    )]
    pub(crate) fn mix_i16(
        &mut self,
        master_clock_hz: u32,
        clock_divider: u32,
        rate_hz: u32,
        gain: f32,
        out: &mut [[i16; 2]],
        source: &mut impl TickSource,
        mut post: impl FnMut([f32; 2]) -> [f32; 2],
    ) {
        self.prepare(clock_divider, rate_hz, source);
        let denom = denominator_for(clock_divider, rate_hz);
        let step = u64::from(master_clock_hz);
        match self.mode {
            ResampleMode::BandLimited => {
                self.sync_blep_write(source);
                for frame in out {
                    let [l, r] = post(self.next_blep(step, denom, source));
                    frame[0] = frame[0].saturating_add(f32_to_i16(l * gain));
                    frame[1] = frame[1].saturating_add(f32_to_i16(r * gain));
                }
            }
            ResampleMode::Average => {
                let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
                for frame in out {
                    let [l, r] = post(self.next_average(step, denom, inv_scale, source));
                    frame[0] = frame[0].saturating_add(f32_to_i16(l * gain));
                    frame[1] = frame[1].saturating_add(f32_to_i16(r * gain));
                }
            }
            ResampleMode::Nearest => {
                for frame in out {
                    let [l, r] = post(self.next_nearest(step, denom, source));
                    frame[0] = frame[0].saturating_add(f32_to_i16(l * gain));
                    frame[1] = frame[1].saturating_add(f32_to_i16(r * gain));
                }
            }
        }
    }

    fn prepare(&mut self, clock_divider: u32, rate_hz: u32, source: &mut impl TickSource) {
        assert!(rate_hz > 0, "the output sample rate must be positive");
        let denom = denominator_for(clock_divider, rate_hz);
        if self.rate_hz == 0 {
            match self.mode {
                ResampleMode::BandLimited => {
                    let cur = source.current_stereo();
                    self.blep.prime(cur);
                    self.current = cur;
                    self.remaining = 0;
                }
                ResampleMode::Average | ResampleMode::Nearest => {
                    self.current = source.clock_tick().0;
                    self.remaining = denom;
                }
            }
        } else if self.rate_hz != rate_hz {
            let old_denom = denominator_for(clock_divider, self.rate_hz);
            let rescaled = (u128::from(self.remaining) * u128::from(denom)) / u128::from(old_denom);
            self.remaining = u64::try_from(rescaled)
                .expect("rescaled remaining fits u64")
                .min(denom);
        }
        self.rate_hz = rate_hz;
    }

    /// Captures any immediate level change caused by register writes between
    /// render calls at exact frame boundary phase `0`.
    #[inline]
    fn sync_blep_write(&mut self, source: &impl TickSource) {
        let cur = source.current_stereo();
        if cur != self.blep.last_input {
            let dl = i64::from(cur[0] - self.blep.last_input[0]);
            let dr = i64::from(cur[1] - self.blep.last_input[1]);
            self.blep.last_input = cur;
            self.blep.add_delta(0, dl, dr);
        }
    }

    #[inline]
    fn next_blep(&mut self, step: u64, denom: u64, source: &mut impl TickSource) -> [f32; 2] {
        let mut elapsed: u64 = 0;
        if self.remaining > 0 {
            let take = step.min(self.remaining);
            self.remaining -= take;
            elapsed = take;
        }

        while elapsed < step {
            let (sample, safe_extra) = source.clock_tick();
            if sample != self.blep.last_input {
                let phase_fp =
                    ((elapsed * ((BLEP_PHASES as u64) * BLEP_SUB_STEPS)) / step) as usize;
                let dl = i64::from(sample[0] - self.blep.last_input[0]);
                let dr = i64::from(sample[1] - self.blep.last_input[1]);
                self.blep.last_input = sample;
                self.blep.add_delta(phase_fp, dl, dr);
            }
            let rem_frame = step - elapsed;
            let skip = if safe_extra == 0 || rem_frame <= denom {
                0
            } else {
                u64::from(safe_extra).min((rem_frame - 1) / denom)
            };
            if skip > 0 {
                source.skip_ticks(skip as u16);
            }
            let span = (skip + 1) * denom;
            let take = rem_frame.min(span);
            self.remaining = span - take;
            elapsed += take;
        }

        self.blep.pop_frame(INV_BLEP_FULL_SCALE)
    }

    #[inline]
    fn next_average(
        &mut self,
        step: u64,
        denom: u64,
        inv_scale: f64,
        source: &mut impl TickSource,
    ) -> [f32; 2] {
        let mut need = step;
        let mut acc_l: i64 = 0;
        let mut acc_r: i64 = 0;

        if self.remaining > 0 {
            let take = need.min(self.remaining);
            acc_l += i64::from(self.current[0]) * (take as i64);
            acc_r += i64::from(self.current[1]) * (take as i64);
            self.remaining -= take;
            need -= take;
        }

        while need > 0 {
            let (sample, safe_extra) = source.clock_tick();
            self.current = sample;
            let skip = if safe_extra == 0 || need <= denom {
                0
            } else {
                u64::from(safe_extra).min((need - 1) / denom)
            };
            if skip > 0 {
                source.skip_ticks(skip as u16);
            }
            let span = (skip + 1) * denom;
            let take = need.min(span);
            acc_l += i64::from(sample[0]) * (take as i64);
            acc_r += i64::from(sample[1]) * (take as i64);
            self.remaining = span - take;
            need -= take;
        }

        [
            (acc_l as f64 * inv_scale) as f32,
            (acc_r as f64 * inv_scale) as f32,
        ]
    }

    #[inline]
    fn next_nearest(&mut self, step: u64, denom: u64, source: &mut impl TickSource) -> [f32; 2] {
        let out = [
            (f64::from(self.current[0]) * INV_NATIVE_FULL_SCALE) as f32,
            (f64::from(self.current[1]) * INV_NATIVE_FULL_SCALE) as f32,
        ];
        let mut need = step;
        if self.remaining > 0 {
            let take = need.min(self.remaining);
            self.remaining -= take;
            need -= take;
        }
        while need > 0 {
            let (sample, safe_extra) = source.clock_tick();
            self.current = sample;
            let skip = if safe_extra == 0 || need <= denom {
                0
            } else {
                u64::from(safe_extra).min((need - 1) / denom)
            };
            if skip > 0 {
                source.skip_ticks(skip as u16);
            }
            let span = (skip + 1) * denom;
            let take = need.min(span);
            self.remaining = span - take;
            need -= take;
        }
        out
    }
}

pub(crate) fn denominator_for(clock_divider: u32, rate_hz: u32) -> u64 {
    u64::from(clock_divider) * u64::from(rate_hz)
}

#[inline]
fn f32_to_i16(sample: f32) -> i16 {
    let scaled = f64::from(sample) * 32768.0;
    let rounded = if scaled >= 0.0 {
        scaled + 0.5
    } else {
        scaled - 0.5
    };
    rounded.clamp(f64::from(i16::MIN), f64::from(i16::MAX)) as i16
}

#[cfg(test)]
mod tests {
    use super::*;

    struct ClosureSource<F> {
        cur: [i32; 2],
        f: F,
    }

    impl<F: FnMut() -> [i32; 2]> ClosureSource<F> {
        fn new(initial: [i32; 2], f: F) -> Self {
            Self { cur: initial, f }
        }
    }

    impl<F: FnMut() -> [i32; 2]> TickSource for ClosureSource<F> {
        fn current_stereo(&self) -> [i32; 2] {
            self.cur
        }

        fn clock_tick(&mut self) -> ([i32; 2], u16) {
            self.cur = (self.f)();
            (self.cur, 0)
        }

        fn skip_ticks(&mut self, _count: u16) {}
    }

    #[test]
    fn blep_preserves_dc_and_crushes_ultrasonic_aliasing() {
        // Steady DC settles to exact level from frame 0.
        let mut dc = Resampler::new(ResampleMode::BandLimited);
        let mut out = [[0.0; 2]; 32];
        let mut src = ClosureSource::new([2047, -1024], || [2047, -1024]);
        dc.render_f32(3_579_545, 16, 48_000, &mut out, &mut src);
        for frame in out {
            assert!((frame[0] - 2047.0 / 8192.0).abs() < 1e-6);
            assert!((frame[1] + 1024.0 / 8192.0).abs() < 1e-6);
        }

        // Native Nyquist alternation (+2047 / -2047 every tick, ~111.86 kHz):
        // BLEP suppresses it far deeper than boxcar Average.
        let mut flip_a = false;
        let mut src_a = ClosureSource::new([2047, 2047], || {
            flip_a = !flip_a;
            let v = if flip_a { 2047 } else { -2047 };
            [v, v]
        });
        let mut avg = Resampler::new(ResampleMode::Average);
        let mut avg_out = [[0.0; 2]; 256];
        avg.render_f32(3_579_545, 16, 48_000, &mut avg_out, &mut src_a);
        let avg_peak = avg_out[32..]
            .iter()
            .map(|f| f[0].abs())
            .fold(0.0_f32, f32::max);

        let mut flip_b = false;
        let mut src_b = ClosureSource::new([2047, 2047], || {
            flip_b = !flip_b;
            let v = if flip_b { 2047 } else { -2047 };
            [v, v]
        });
        let mut blep = Resampler::new(ResampleMode::BandLimited);
        let mut blep_out = [[0.0; 2]; 256];
        blep.render_f32(3_579_545, 16, 48_000, &mut blep_out, &mut src_b);
        let blep_peak = blep_out[32..]
            .iter()
            .map(|f| f[0].abs())
            .fold(0.0_f32, f32::max);

        assert!(
            blep_peak < 1e-3 && blep_peak * 20.0 < avg_peak,
            "BLEP residual {blep_peak} vs boxcar {avg_peak}"
        );
    }

    #[test]
    fn average_mode_preserves_dc_and_matching_rate_is_exact() {
        let mut dc = Resampler::new(ResampleMode::Average);
        let mut out = [[0.0; 2]; 32];
        let mut src = ClosureSource::new([2047, -1024], || [2047, -1024]);
        dc.render_f32(3_579_545, 16, 48_000, &mut out, &mut src);
        for frame in out {
            assert!((frame[0] - 2047.0 / 8192.0).abs() < 1e-6);
            assert!((frame[1] + 1024.0 / 8192.0).abs() < 1e-6);
        }

        let mut resampler = Resampler::new(ResampleMode::Average);
        let mut val = 0;
        let mut src = ClosureSource::new([0, 0], || {
            val += 100;
            [val, -val]
        });
        let mut out = [[0.0; 2]; 4];
        resampler.render_f32(16 * 1000, 16, 1000, &mut out, &mut src);
        let expected: Vec<[f32; 2]> = [100, 200, 300, 400]
            .into_iter()
            .map(|v| [v as f32 / 8192.0, -v as f32 / 8192.0])
            .collect();
        assert_eq!(out.to_vec(), expected);
    }
}
