//! Exact-fraction resampling from the PSG native tick rate (`clock / 16`,
//! ~223.7 kHz on NTSC) to a host audio sample rate.
//!
//! Because the PSG native rate is roughly 4.6× higher than 48 kHz, naive point
//! sampling aliases square-wave harmonics and high-frequency noise severely.
//! [`ResampleMode::Average`] (the default) integrates the exact weighted
//! average of every native tick spanning each host sample window, suppressing
//! ultrasonic aliasing with zero drift and exact chunk independence.

/// Full scale of the native stereo output (`4 × 2047` fits `±8192`).
pub(crate) const NATIVE_FULL_SCALE: f64 = 8192.0;
const INV_NATIVE_FULL_SCALE: f64 = 1.0 / NATIVE_FULL_SCALE;

/// Native tick generator supporting exact event-driven skipping across
/// constant-output spans.
pub(crate) trait TickSource {
    /// Advances one native tick and returns `(stereo_sample, extra_constant_ticks)`
    /// where `extra_constant_ticks` is the number of subsequent native ticks
    /// guaranteed to produce the exact same sample without flipping any channel.
    fn clock_tick(&mut self) -> ([i32; 2], u16);

    /// Advances `count` additional constant ticks (`count <= extra_constant_ticks`).
    fn skip_ticks(&mut self, count: u16);
}

/// Resampling strategy used by [`crate::Sn76489::render_stereo_f32`] and
/// [`crate::Sn76489::render_stereo_i16`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum ResampleMode {
    /// Exact boxcar integration across each host sample window (default).
    /// Eliminates aliasing from ultrasonic square waves and noise ticks.
    #[default]
    Average,
    /// Point-sampled nearest tick (zero averaging latency).
    Nearest,
}

/// Resampler state tracking fractional position over `16 × rate_hz`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Resampler {
    pub(crate) mode: ResampleMode,
    /// Host rate `remaining` is scaled to, or `0` before first render.
    pub(crate) rate_hz: u32,
    /// Current native tick held across a frame boundary.
    pub(crate) current: [i32; 2],
    /// Remaining unconsumed fraction of `current` (in `1 / (16 × rate_hz)` ticks).
    pub(crate) remaining: u64,
}

impl Default for Resampler {
    fn default() -> Self {
        Self::new(ResampleMode::Average)
    }
}

impl Resampler {
    pub(crate) fn new(mode: ResampleMode) -> Self {
        Self {
            mode,
            rate_hz: 0,
            current: [0, 0],
            remaining: 0,
        }
    }

    pub(crate) fn render_f32(
        &mut self,
        master_clock_hz: u32,
        rate_hz: u32,
        out: &mut [[f32; 2]],
        source: &mut impl TickSource,
    ) {
        self.prepare(rate_hz, source);
        let denom = denominator_for(rate_hz);
        let step = u64::from(master_clock_hz);
        let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
        match self.mode {
            ResampleMode::Average => {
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

    pub(crate) fn mix_f32(
        &mut self,
        master_clock_hz: u32,
        rate_hz: u32,
        gain: f32,
        out: &mut [[f32; 2]],
        source: &mut impl TickSource,
        mut post: impl FnMut([f32; 2]) -> [f32; 2],
    ) {
        self.prepare(rate_hz, source);
        let denom = denominator_for(rate_hz);
        let step = u64::from(master_clock_hz);
        let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
        match self.mode {
            ResampleMode::Average => {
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
        rate_hz: u32,
        out: &mut [[i16; 2]],
        source: &mut impl TickSource,
        mut post: impl FnMut([f32; 2]) -> [f32; 2],
    ) {
        self.prepare(rate_hz, source);
        let denom = denominator_for(rate_hz);
        let step = u64::from(master_clock_hz);
        let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
        match self.mode {
            ResampleMode::Average => {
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

    pub(crate) fn mix_i16(
        &mut self,
        master_clock_hz: u32,
        rate_hz: u32,
        gain: f32,
        out: &mut [[i16; 2]],
        source: &mut impl TickSource,
        mut post: impl FnMut([f32; 2]) -> [f32; 2],
    ) {
        self.prepare(rate_hz, source);
        let denom = denominator_for(rate_hz);
        let step = u64::from(master_clock_hz);
        let inv_scale = 1.0 / (step as f64 * NATIVE_FULL_SCALE);
        match self.mode {
            ResampleMode::Average => {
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

    fn prepare(&mut self, rate_hz: u32, source: &mut impl TickSource) {
        assert!(rate_hz > 0, "the output sample rate must be positive");
        let denom = denominator_for(rate_hz);
        if self.rate_hz == 0 {
            self.current = source.clock_tick().0;
            self.remaining = denom;
        } else if self.rate_hz != rate_hz {
            let old_denom = denominator_for(self.rate_hz);
            let rescaled = (u128::from(self.remaining) * u128::from(denom)) / u128::from(old_denom);
            self.remaining = u64::try_from(rescaled)
                .expect("rescaled remaining fits u64")
                .min(denom);
        }
        self.rate_hz = rate_hz;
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
            let max_extra = (need - 1) / denom;
            let skip = u64::from(safe_extra).min(max_extra);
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
            let max_extra = (need - 1) / denom;
            let skip = u64::from(safe_extra).min(max_extra);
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

fn denominator_for(rate_hz: u32) -> u64 {
    u64::from(crate::MASTER_CLOCKS_PER_TICK) * u64::from(rate_hz)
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

    struct ClosureSource<F>(F);

    impl<F: FnMut() -> [i32; 2]> TickSource for ClosureSource<F> {
        fn clock_tick(&mut self) -> ([i32; 2], u16) {
            ((self.0)(), 0)
        }

        fn skip_ticks(&mut self, _count: u16) {}
    }

    #[test]
    fn average_mode_preserves_dc_and_suppresses_nyquist_alternation() {
        let mut dc = Resampler::new(ResampleMode::Average);
        let mut out = [[0.0; 2]; 32];
        let mut src = ClosureSource(|| [2047, -1024]);
        dc.render_f32(3_579_545, 48_000, &mut out, &mut src);
        for frame in out {
            assert!((frame[0] - 2047.0 / 8192.0).abs() < 1e-6);
            assert!((frame[1] + 1024.0 / 8192.0).abs() < 1e-6);
        }

        // Native Nyquist alternation (+2047 / -2047 every tick, ~111.86 kHz)
        // integrates down to a tiny residual instead of full-scale aliasing.
        let mut flip = false;
        let mut nyq_src = ClosureSource(|| {
            flip = !flip;
            let v = if flip { 2047 } else { -2047 };
            [v, v]
        });
        let mut avg = Resampler::new(ResampleMode::Average);
        let mut avg_out = [[0.0; 2]; 128];
        avg.render_f32(3_579_545, 48_000, &mut avg_out, &mut nyq_src);
        let peak = avg_out.iter().map(|f| f[0].abs()).fold(0.0_f32, f32::max);
        assert!(peak < 0.06, "boxcar peak {peak} vs raw 0.25");
    }

    #[test]
    fn matching_rate_passes_native_ticks_through_exactly() {
        let mut resampler = Resampler::new(ResampleMode::Average);
        let mut val = 0;
        let mut src = ClosureSource(|| {
            val += 100;
            [val, -val]
        });
        let mut out = [[0.0; 2]; 4];
        resampler.render_f32(16 * 1000, 1000, &mut out, &mut src);
        let expected: Vec<[f32; 2]> = [100, 200, 300, 400]
            .into_iter()
            .map(|v| [v as f32 / 8192.0, -v as f32 / 8192.0])
            .collect();
        assert_eq!(out.to_vec(), expected);
    }
}
