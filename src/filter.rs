//! Optional console analog output filters (`#![no_std]`).
//!
//! Real Mega Drive, Master System and Game Gear consoles AC-couple and
//! low-pass filter the PSG output before the audio jack. Filtering is off by
//! default ([`OutputFilter::None`]) so raw digital output remains bit-exact
//! unless a host opts in.

use core::f64::consts::{FRAC_PI_2, PI, SQRT_2};

/// Cutoff frequency of [`OutputFilter::DcBlock`] (1st-order AC-coupling high-pass).
pub const DC_BLOCK_CUTOFF_HZ: u32 = 5;

/// Cutoff frequency of [`OutputFilter::MegaDriveModel1`] (1st-order RC low-pass).
pub const MODEL1_CUTOFF_HZ: u32 = 3_390;

/// Cutoff frequency of [`OutputFilter::MegaDriveModel1Va3`] (1st-order RC low-pass).
pub const MODEL1_VA3_CUTOFF_HZ: u32 = 2_840;

/// Cutoff frequency of [`OutputFilter::MegaDriveModel2`] (2nd-order Butterworth low-pass).
pub const MODEL2_CUTOFF_HZ: u32 = 3_390;

/// Optional analog post-filter applied by [`crate::Sn76489::render_stereo_f32`],
/// [`crate::Sn76489::render_stereo_i16`], [`crate::Sn76489::mix_stereo_f32`],
/// and [`crate::Sn76489::mix_stereo_i16`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum OutputFilter {
    /// Unfiltered digital output (default).
    #[default]
    None,
    /// 1st-order AC-coupling DC blocker (~5 Hz high-pass), removing DC offset
    /// from period-0 volume-PCM playback without coloring audible bass.
    DcBlock,
    /// Mega Drive Model 1 1st-order RC low-pass filter (~3.39 kHz).
    MegaDriveModel1,
    /// Mega Drive Model 1 (VA3–VA6) warmer 1st-order RC low-pass (~2.84 kHz).
    MegaDriveModel1Va3,
    /// Mega Drive Model 2 2nd-order Butterworth low-pass filter (~3.39 kHz).
    MegaDriveModel2,
    /// Custom 1st-order RC low-pass filter at `cutoff_hz` (0 disables filtering).
    LowPass {
        /// -3 dB cutoff frequency in hertz.
        cutoff_hz: u32,
    },
}

/// Stereo Direct Form II transposed biquad filter state (`#![no_std]`).
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct FilterState {
    pub(crate) kind: OutputFilter,
    pub(crate) rate_hz: u32,
    pub(crate) z1: [f64; 2],
    pub(crate) z2: [f64; 2],
    b0: f64,
    b1: f64,
    b2: f64,
    a1: f64,
    a2: f64,
}

impl Default for FilterState {
    fn default() -> Self {
        Self::new(OutputFilter::None)
    }
}

impl FilterState {
    pub(crate) fn new(kind: OutputFilter) -> Self {
        Self {
            kind,
            rate_hz: 0,
            z1: [0.0; 2],
            z2: [0.0; 2],
            b0: 1.0,
            b1: 0.0,
            b2: 0.0,
            a1: 0.0,
            a2: 0.0,
        }
    }

    #[inline]
    pub(crate) fn is_bypass(&self) -> bool {
        matches!(
            self.kind,
            OutputFilter::None | OutputFilter::LowPass { cutoff_hz: 0 }
        )
    }

    pub(crate) fn prepare(&mut self, rate_hz: u32) {
        if self.rate_hz == rate_hz {
            return;
        }
        self.rate_hz = rate_hz;
        self.recompute_coefficients();
    }

    pub(crate) fn recompute_coefficients(&mut self) {
        if self.rate_hz == 0 {
            self.set_bypass();
            return;
        }
        let fs = f64::from(self.rate_hz);
        match self.kind {
            OutputFilter::None | OutputFilter::LowPass { cutoff_hz: 0 } => self.set_bypass(),
            OutputFilter::DcBlock => {
                self.set_first_order_highpass(f64::from(DC_BLOCK_CUTOFF_HZ), fs)
            }
            OutputFilter::MegaDriveModel1 => {
                self.set_first_order_lowpass(f64::from(MODEL1_CUTOFF_HZ), fs)
            }
            OutputFilter::MegaDriveModel1Va3 => {
                self.set_first_order_lowpass(f64::from(MODEL1_VA3_CUTOFF_HZ), fs)
            }
            OutputFilter::MegaDriveModel2 => {
                self.set_second_order_butterworth(f64::from(MODEL2_CUTOFF_HZ), fs)
            }
            OutputFilter::LowPass { cutoff_hz } => {
                self.set_first_order_lowpass(f64::from(cutoff_hz), fs)
            }
        }
    }

    fn set_bypass(&mut self) {
        self.b0 = 1.0;
        self.b1 = 0.0;
        self.b2 = 0.0;
        self.a1 = 0.0;
        self.a2 = 0.0;
    }

    fn set_first_order_highpass(&mut self, cutoff_hz: f64, sample_rate_hz: f64) {
        let ratio = (cutoff_hz / sample_rate_hz).clamp(1e-6, 0.49);
        let k = tan_approx(PI * ratio);
        let norm = 1.0 / (1.0 + k);
        self.b0 = norm;
        self.b1 = -norm;
        self.b2 = 0.0;
        self.a1 = (k - 1.0) * norm;
        self.a2 = 0.0;
    }

    fn set_first_order_lowpass(&mut self, cutoff_hz: f64, sample_rate_hz: f64) {
        let ratio = (cutoff_hz / sample_rate_hz).clamp(1e-6, 0.49);
        let k = tan_approx(PI * ratio);
        let norm = 1.0 / (1.0 + k);
        self.b0 = k * norm;
        self.b1 = k * norm;
        self.b2 = 0.0;
        self.a1 = (k - 1.0) * norm;
        self.a2 = 0.0;
    }

    fn set_second_order_butterworth(&mut self, cutoff_hz: f64, sample_rate_hz: f64) {
        let ratio = (cutoff_hz / sample_rate_hz).clamp(1e-6, 0.49);
        let k = tan_approx(PI * ratio);
        let k2 = k * k;
        let norm = 1.0 / (1.0 + SQRT_2 * k + k2);
        self.b0 = k2 * norm;
        self.b1 = 2.0 * self.b0;
        self.b2 = self.b0;
        self.a1 = 2.0 * (k2 - 1.0) * norm;
        self.a2 = (1.0 - SQRT_2 * k + k2) * norm;
    }

    #[inline]
    pub(crate) fn process(&mut self, frame: [f32; 2]) -> [f32; 2] {
        if self.is_bypass() {
            return frame;
        }
        let mut out = [0.0_f32; 2];
        for side in 0..2 {
            let x = f64::from(frame[side]);
            let y = self.b0 * x + self.z1[side];
            self.z1[side] = self.b1 * x - self.a1 * y + self.z2[side];
            self.z2[side] = self.b2 * x - self.a2 * y;
            out[side] = y as f32;
        }
        out
    }
}

fn tan_approx(x: f64) -> f64 {
    if x > PI * 0.25 {
        return 1.0 / tan_approx(FRAC_PI_2 - x);
    }
    let x2 = x * x;
    let d = 9.0 - x2 / 11.0;
    let d = 7.0 - x2 / d;
    let d = 5.0 - x2 / d;
    let d = 3.0 - x2 / d;
    x / (1.0 - x2 / d)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dc_block_attenuates_dc_and_preserves_passband() {
        let mut f = FilterState::new(OutputFilter::DcBlock);
        f.prepare(48_000);
        let mut last = [0.0_f32; 2];
        for _ in 0..24_000 {
            last = f.process([0.5, -0.5]);
        }
        assert!(last[0].abs() < 1e-4 && last[1].abs() < 1e-4);

        let mut f2 = FilterState::new(OutputFilter::DcBlock);
        f2.prepare(48_000);
        let mut peak = 0.0_f32;
        for n in 0..4000 {
            let x = (2.0 * PI * 440.0 * f64::from(n) / 48_000.0).sin() as f32;
            let [y, _] = f2.process([x, x]);
            if n >= 2000 {
                peak = peak.max(y.abs());
            }
        }
        assert!((peak - 1.0).abs() < 0.01, "440 Hz peak {peak}");
    }

    #[test]
    fn low_pass_filters_attenuate_high_frequencies() {
        let measure = |kind: OutputFilter, hz: f64| {
            let mut f = FilterState::new(kind);
            f.prepare(48_000);
            let mut peak = 0.0_f32;
            for n in 0..4000 {
                let x = (2.0 * PI * hz * f64::from(n) / 48_000.0).sin() as f32;
                let [y, _] = f.process([x, x]);
                if n >= 2000 {
                    peak = peak.max(y.abs());
                }
            }
            peak
        };
        let m1_hi = measure(OutputFilter::MegaDriveModel1, 13_560.0);
        let m2_hi = measure(OutputFilter::MegaDriveModel2, 13_560.0);
        assert!(m1_hi < 0.35 && m2_hi < m1_hi * 0.4, "{m1_hi} vs {m2_hi}");
    }
}
