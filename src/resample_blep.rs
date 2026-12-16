//! Event-driven polyphase Blackman-windowed-sinc band-limited step (BLEP)
//! resampler (`#![no_std]`, zero heap allocation, exact integer integration).
//!
//! Because an SN76489's native output is piecewise constant—changing only when
//! a tone counter toggles, the noise LFSR shifts, or a host register write
//! alters volume/panning—passing every step transition `delta` through a
//! linearly interpolated 64-phase (16,384 effective sub-phases), 16-tap
//! Blackman-windowed sinc impulse kernel and integrating the result produces
//! brickwall-quality anti-aliasing (>70 dB alias rejection, flat audible
//! passband, exact sub-tick transition placement) while skipping constant spans
//! at event-driven speed.
//!
//! Every phase row of the compile-time kernel sums to exactly `KERNEL_UNIT`
//! (`65_536`), and linear interpolation between adjacent rows scales unity to
//! exactly [`BLEP_UNIT`] (`65_536 × 256 = 2^24`), so the `i64` running
//! integrator preserves DC with zero floating-point drift over arbitrary run
//! times.

use core::f64::consts::PI;

/// Number of FIR taps per band-limited step impulse (group delay = 8 samples).
pub(crate) const BLEP_TAPS: usize = 16;

/// Coarse polyphase table phases (with 8-bit linear interpolation between
/// adjacent rows -> 16,384 effective sub-sample phases).
pub(crate) const BLEP_PHASES: usize = 64;

/// Number of sub-phase interpolation steps between adjacent kernel rows.
pub(crate) const BLEP_SUB_BITS: u32 = 8;
pub(crate) const BLEP_SUB_STEPS: u64 = 1 << BLEP_SUB_BITS;

/// Power-of-two delta ring buffer size (`>= BLEP_TAPS`).
pub(crate) const BLEP_RING: usize = 32;
const BLEP_RING_MASK: usize = BLEP_RING - 1;

/// Per-row fixed-point unity weight (`2^16`).
const KERNEL_UNIT: i64 = 1 << 16;

/// Exact fixed-point unity weight after 8-bit sub-phase interpolation (`2^24`).
pub(crate) const BLEP_UNIT: i64 = KERNEL_UNIT << BLEP_SUB_BITS;

/// Low-pass cutoff as a fraction of the host sample rate (`0.44 * fs`, i.e.
/// ~21.1 kHz at 48 kHz: flat passband with ~74 dB Blackman stopband rejection).
const CUTOFF: f64 = 0.44;

/// Compile-time `sin(x)` using range reduction to `[-pi/2, pi/2]` and a
/// 9-term Taylor series (accurate to `< 1e-15` across `[-32, 32]`).
const fn const_sin(mut x: f64) -> f64 {
    let two_pi = 2.0 * PI;
    while x > PI {
        x -= two_pi;
    }
    while x < -PI {
        x += two_pi;
    }
    if x > PI * 0.5 {
        x = PI - x;
    } else if x < -PI * 0.5 {
        x = -PI - x;
    }
    let x2 = x * x;
    let mut term = x;
    let mut sum = x;
    let mut k = 1u32;
    while k <= 9 {
        let d = (2 * k) * (2 * k + 1);
        term = -term * x2 / (d as f64);
        sum += term;
        k += 1;
    }
    sum
}

/// Compile-time `cos(x)`.
const fn const_cos(x: f64) -> f64 {
    const_sin(x + PI * 0.5)
}

/// Generates all `BLEP_PHASES + 1` (0..=64) rows of the 16-tap Blackman-windowed
/// sinc impulse kernel at compile time, normalized so every row sums to
/// `KERNEL_UNIT` (`65_536`) exactly.
///
/// Row `BLEP_PHASES` corresponds to `frac = 1.0`, matching row `0` shifted right
/// by one tap (since the Blackman window vanishes at `u = ±8`), enabling exact
/// linear interpolation across the entire `[0, 1)` phase interval.
const fn build_blep_table() -> [[i32; BLEP_TAPS]; BLEP_PHASES + 1] {
    let mut table = [[0i32; BLEP_TAPS]; BLEP_PHASES + 1];
    let half = (BLEP_TAPS / 2) as f64;
    let mut phase = 0usize;
    while phase <= BLEP_PHASES {
        let frac = (phase as f64) / (BLEP_PHASES as f64);
        let center = (BLEP_TAPS / 2 - 1) as f64 + frac;
        let mut raw = [0.0_f64; BLEP_TAPS];
        let mut sum = 0.0_f64;
        let mut tap = 0usize;
        while tap < BLEP_TAPS {
            let u = (tap as f64) - center;
            let sinc = if u.abs() < 1e-12 {
                2.0 * CUTOFF
            } else {
                let x = 2.0 * PI * CUTOFF * u;
                const_sin(x) / (PI * u)
            };
            let w_arg = PI * u / half;
            let window = 0.42 + 0.5 * const_cos(w_arg) + 0.08 * const_cos(2.0 * w_arg);
            let val = sinc * window;
            raw[tap] = val;
            sum += val;
            tap += 1;
        }
        let scale = (KERNEL_UNIT as f64) / sum;
        let mut int_sum = 0i64;
        let mut tap = 0usize;
        while tap < BLEP_TAPS {
            let scaled = raw[tap] * scale;
            let rounded = if scaled >= 0.0 {
                (scaled + 0.5) as i32
            } else {
                (scaled - 0.5) as i32
            };
            table[phase][tap] = rounded;
            int_sum += rounded as i64;
            tap += 1;
        }
        let center_tap = if phase < BLEP_PHASES / 2 {
            BLEP_TAPS / 2 - 1
        } else {
            BLEP_TAPS / 2
        };
        table[phase][center_tap] += (KERNEL_UNIT - int_sum) as i32;
        phase += 1;
    }
    table
}

/// Precomputed 65-row × 16-tap Blackman-windowed sinc BLEP kernel (~4.1 KiB ROM).
pub(crate) static BLEP_KERNEL: [[i32; BLEP_TAPS]; BLEP_PHASES + 1] = build_blep_table();

/// Ring-buffered exact-integer BLEP step integrator.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct BlepState {
    /// Last native stereo sample integrated into the BLEP stream.
    pub(crate) last_input: [i32; 2],
    /// Exact fixed-point running integrator (`native * BLEP_UNIT`).
    pub(crate) integrator: [i64; 2],
    /// Circular delta accumulation buffers (left / right).
    pub(crate) buf_l: [i64; BLEP_RING],
    pub(crate) buf_r: [i64; BLEP_RING],
    /// Next output slot in `0..BLEP_RING`.
    pub(crate) read_idx: u8,
}

impl Default for BlepState {
    fn default() -> Self {
        Self::new()
    }
}

impl BlepState {
    pub(crate) const fn new() -> Self {
        Self {
            last_input: [0, 0],
            integrator: [0, 0],
            buf_l: [0; BLEP_RING],
            buf_r: [0; BLEP_RING],
            read_idx: 0,
        }
    }

    /// Primes the integrator at `initial` so steady DC outputs have zero
    /// startup transient.
    pub(crate) fn prime(&mut self, initial: [i32; 2]) {
        self.last_input = initial;
        self.integrator = [
            i64::from(initial[0]) * BLEP_UNIT,
            i64::from(initial[1]) * BLEP_UNIT,
        ];
        self.buf_l = [0; BLEP_RING];
        self.buf_r = [0; BLEP_RING];
        self.read_idx = 0;
    }

    /// Splats a step transition `(dl, dr)` at fixed-point phase `phase_fp` in
    /// `0..(BLEP_PHASES << BLEP_SUB_BITS)` (`0..16_384`), linearly interpolating
    /// between adjacent kernel rows with exact integer DC unity.
    #[inline]
    pub(crate) fn add_delta(&mut self, phase_fp: usize, dl: i64, dr: i64) {
        let phase = (phase_fp >> BLEP_SUB_BITS) & (BLEP_PHASES - 1);
        let sub = (phase_fp & ((BLEP_SUB_STEPS as usize) - 1)) as i64;
        let inv_sub = (BLEP_SUB_STEPS as i64) - sub;
        let k0 = &BLEP_KERNEL[phase];
        let k1 = &BLEP_KERNEL[phase + 1];

        let start = usize::from(self.read_idx) & BLEP_RING_MASK;
        let first = (BLEP_RING - start).min(BLEP_TAPS);
        if dl != 0 {
            let dl0 = dl * inv_sub;
            let dl1 = dl * sub;
            for ((slot, &w0), &w1) in self.buf_l[start..start + first]
                .iter_mut()
                .zip(&k0[..first])
                .zip(&k1[..first])
            {
                *slot += dl0 * i64::from(w0) + dl1 * i64::from(w1);
            }
            if first < BLEP_TAPS {
                for ((slot, &w0), &w1) in self.buf_l[..BLEP_TAPS - first]
                    .iter_mut()
                    .zip(&k0[first..])
                    .zip(&k1[first..])
                {
                    *slot += dl0 * i64::from(w0) + dl1 * i64::from(w1);
                }
            }
        }
        if dr != 0 {
            let dr0 = dr * inv_sub;
            let dr1 = dr * sub;
            for ((slot, &w0), &w1) in self.buf_r[start..start + first]
                .iter_mut()
                .zip(&k0[..first])
                .zip(&k1[..first])
            {
                *slot += dr0 * i64::from(w0) + dr1 * i64::from(w1);
            }
            if first < BLEP_TAPS {
                for ((slot, &w0), &w1) in self.buf_r[..BLEP_TAPS - first]
                    .iter_mut()
                    .zip(&k0[first..])
                    .zip(&k1[first..])
                {
                    *slot += dr0 * i64::from(w0) + dr1 * i64::from(w1);
                }
            }
        }
    }

    /// Integrates and consumes the next stereo output frame.
    #[inline]
    pub(crate) fn pop_frame(&mut self, inv_scale: f64) -> [f32; 2] {
        let idx = usize::from(self.read_idx) & BLEP_RING_MASK;
        self.integrator[0] += self.buf_l[idx];
        self.integrator[1] += self.buf_r[idx];
        self.buf_l[idx] = 0;
        self.buf_r[idx] = 0;
        self.read_idx = ((idx + 1) & BLEP_RING_MASK) as u8;
        [
            (self.integrator[0] as f64 * inv_scale) as f32,
            (self.integrator[1] as f64 * inv_scale) as f32,
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_phase_row_sums_to_exact_unity() {
        for (phase, row) in BLEP_KERNEL.iter().enumerate() {
            let sum: i64 = row.iter().map(|&v| i64::from(v)).sum();
            assert_eq!(sum, KERNEL_UNIT, "phase {phase} sum {sum}");
        }
    }

    #[test]
    fn alternating_step_sequence_returns_integrator_to_exact_zero() {
        let mut blep = BlepState::new();
        let inv = 1.0 / (BLEP_UNIT as f64 * 8192.0);
        let total_phases = BLEP_PHASES << BLEP_SUB_BITS;
        for i in 0..2000usize {
            let phase_fp = (i * 3317) % total_phases;
            let delta = if i % 2 == 0 { 4094 } else { -4094 };
            blep.add_delta(phase_fp, delta, -delta);
            let _ = blep.pop_frame(inv);
        }
        // Flush the 16-tap tail; exact integer math leaves zero residual drift.
        for _ in 0..BLEP_RING {
            let _ = blep.pop_frame(inv);
        }
        assert_eq!(blep.integrator, [0, 0]);
    }
}
