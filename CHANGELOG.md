# Changelog

All notable changes to `sn76489` are documented in this file.

## [0.1.0] - 2026-12-16

### Added
- Clean-room `#![no_std]`, `#![forbid(unsafe_code)]`, zero-dependency TI SN76489 and Sega VDP / Game Gear Programmable Sound Generator (PSG) model.
- Three 10-bit square-wave tone channels, one periodic/white LFSR noise channel (with Tone 2 period coupling), and 4-bit logarithmic attenuation (2 dB/step).
- Hardware variants: `ChipVariant::SegaVdp` (16-bit LFSR `0x0009` taps, period `0` constant `+1`), `ChipVariant::SegaGameGear` (with 8-bit stereo panning via `write_stereo`), and `ChipVariant::TiSn76489` (15-bit LFSR `0x0003` taps, period `0` = `1024`).
- Exact-fraction boxcar-integrating (`ResampleMode::Average`) and nearest (`ResampleMode::Nearest`) resamplers with event-driven multi-tick skipping, `render_stereo_f32`, `render_stereo_i16`, `mix_stereo_f32`, and `mix_stereo_i16`.
- Optional `#![no_std]` output filters (`OutputFilter::DcBlock`, `MegaDriveModel1`, `MegaDriveModel2`, and custom `LowPass`).
- Master-clock stepping (`advance_master_clocks`), per-channel native output (`clock_native_channels`), host mute masks, read-only state inspection (`tone_state`, `noise_state`), and deterministic binary save-state snapshots (`save_state`, `save_state_into`, `load_state`).
- Examples: `chiptune` (four-channel Game Gear stereo phrase), `vgm` (SMS/Game Gear/Mega Drive PSG VGM renderer), and `bench` (throughput benchmark).
