# Changelog

All notable changes to `sn76489` are documented in this file.

## [Unreleased]

## [0.2.0] - 2026-12-16

### Added
- `ResampleMode::BandLimited` (now default): event-driven 64-phase (16,384 interpolated sub-phases), 16-tap Blackman-windowed-sinc BLEP resampler (`src/resample_blep.rs`) with exact `i64` zero-drift integration (>70 dB alias rejection, flat passband, sub-tick register write tracking, zero heap allocation).
- `OutputPolarity` (`Bipolar` default, `Unipolar` real-silicon `0..+level` DAC enabling ultrasonic `period = 1` volume-register PCM playback), configured via `with_output_polarity` / `set_output_polarity` / `output_polarity`.
- Hardware `READY` pin timing (`READY_MASTER_CLOCKS = 32`, `SN76494_READY_MASTER_CLOCKS = 4`, `is_ready()`, `busy_master_clocks_remaining()`) and optional strict write-dropping while busy (`with_drop_writes_while_busy`).
- Additional hardware variants: `ChipVariant::TiSn76494` (`/2` divider, 4-clock `READY`) and `ChipVariant::Ncr8496` (Tandy 1000 EX/HX/TX: 16-bit XNOR `0x0022` LFSR, conditional mode-change reset, inverted polarity).
- True hardware Tone 2 → Noise clock phase coupling when noise rate is `3` (`$E3`/`$E7`).
- Run-length batch native APIs (`clock_native_samples`, `clock_samples_i16`) and `OutputFilter::MegaDriveModel1Va3` (`MODEL1_VA3_CUTOFF_HZ = 2_840`) for full API parity with `opn2`.
- Version 3 save-state snapshots (`STATE_SIZE = 649`) preserving BLEP state, polarity, `READY` timing, and new chip/filter variants with strict bounds validation.

### Performance & Efficiency
- O(1) incremental per-channel stereo cache updates on flips and attenuation writes (avoiding 4-channel recomputation on every toggle).
- Zero-division fast path in `Resampler` inner loops when `safe_extra == 0` or `remaining <= denom`.
- Event-driven run-length `slice::fill` in `clock_native_samples` / `clock_samples_i16` (~6,800× realtime).

## [0.1.0] - 2026-12-16

### Added
- Clean-room `#![no_std]`, `#![forbid(unsafe_code)]`, zero-dependency TI SN76489 and Sega VDP / Game Gear Programmable Sound Generator (PSG) model.
- Three 10-bit square-wave tone channels, one periodic/white LFSR noise channel (with Tone 2 period coupling), and 4-bit logarithmic attenuation (2 dB/step).
- Hardware variants: `ChipVariant::SegaVdp` (16-bit LFSR `0x0009` taps, period `0` constant `+1`), `ChipVariant::SegaGameGear` (with 8-bit stereo panning via `write_stereo`), and `ChipVariant::TiSn76489` (15-bit LFSR `0x0003` taps, period `0` = `1024`).
- Exact-fraction boxcar-integrating (`ResampleMode::Average`) and nearest (`ResampleMode::Nearest`) resamplers with event-driven multi-tick skipping, `render_stereo_f32`, `render_stereo_i16`, `mix_stereo_f32`, and `mix_stereo_i16`.
- Optional `#![no_std]` output filters (`OutputFilter::DcBlock`, `MegaDriveModel1`, `MegaDriveModel2`, and custom `LowPass`).
- Master-clock stepping (`advance_master_clocks`), per-channel native output (`clock_native_channels`), host mute masks, read-only state inspection (`tone_state`, `noise_state`), and deterministic binary save-state snapshots (`save_state`, `save_state_into`, `load_state`).
- Examples: `chiptune` (four-channel Game Gear stereo phrase), `vgm` (SMS/Game Gear/Mega Drive PSG VGM renderer), and `bench` (throughput benchmark).
