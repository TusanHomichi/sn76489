# sn76489

[![CI](https://github.com/TusanHomichi/sn76489/actions/workflows/ci.yml/badge.svg)](https://github.com/TusanHomichi/sn76489/actions/workflows/ci.yml)
[![crates.io](https://img.shields.io/crates/v/sn76489.svg)](https://crates.io/crates/sn76489)
[![docs.rs](https://docs.rs/sn76489/badge.svg)](https://docs.rs/sn76489)

A dependency-free, `#![no_std]` Rust emulator of the Texas Instruments
SN76489 / SN76494, Sega VDP / Game Gear, and Tandy NCR 8496 Programmable
Sound Generators (PSG).

Write latch/data bytes (and optional Game Gear stereo panning), step the
chip, and read mono or stereo samples. It models three 10-bit square-wave
tone channels, one LFSR noise channel (phase-locked to Tone 2 in rate-3
mode), 4-bit logarithmic attenuation (2 dB per step), hardware `READY` pin
wait-state timing, bipolar or real-silicon unipolar DAC polarity, and
event-driven polyphase band-limited step (BLEP) resampling.

The library forbids unsafe code, has zero third-party dependencies, and is
released under the [MIT license](LICENSE). It pairs cleanly with
[opn2](https://github.com/TusanHomichi/opn2) for full Mega Drive / Genesis
audio.

## Hear it

With Rust 1.88 or later, render the [chiptune example](examples/chiptune.rs),
render an uncompressed SMS/Game Gear/Mega Drive/Tandy PSG
[`.vgm` file](examples/vgm.rs), or run the [throughput benchmark](examples/bench.rs):

```sh
git clone https://github.com/TusanHomichi/sn76489.git
cd sn76489
cargo run --release --example chiptune -- chiptune.wav
cargo run --release --example vgm -- track.vgm track.wav
cargo run --release --example bench
```

Open `chiptune.wav` in a player to hear a short four-channel Game Gear stereo
phrase (bass, arpeggio and white-noise hi-hats). Both `chiptune` and `vgm`
create a new file and refuse to overwrite an existing one.

## Use it in a Rust project

```sh
cargo add sn76489
```

```rust
use sn76489::{ChipVariant, Sn76489};

let mut psg = Sn76489::new(ChipVariant::SegaVdp);
// Tone 0 period = 254 (~440 Hz at NTSC 3.579545 MHz):
psg.write(0x80 | (254 & 0x0F) as u8); // latch tone 0, low 4 bits
psg.write((254 >> 4) as u8);          // high 6 bits
psg.write(0x90);                      // tone 0 full volume (attenuation 0)

let mut frames = [[0.0_f32; 2]; 512];
psg.render_stereo_f32(48_000, &mut frames);
assert!(frames.iter().any(|[l, r]| *l > 0.1 && l == r));
```

Keep the chip between buffers. The second call continues all channels and the
resampler at the exact same phase. For real-time use, build with optimizations.

| If your host needs | Use |
| --- | --- |
| Register latch/data byte writes | `write(value)` |
| Game Gear stereo panning (port `$06` / VGM `$4F`) | `write_stereo(value)` |
| Master-clock stepping & `READY` bus timing | `advance_master_clocks(clocks, on_sample)`, `is_ready()`, `busy_master_clocks_remaining()`, `with_drop_writes_while_busy(true)` |
| Native tick output (single, run-length batch, 16-bit, per-channel) | `clock_native_sample()`, `clock_native_samples(&mut buf)`, `clock_samples_i16(&mut buf)`, `clock_native_channels()` |
| Band-limited (BLEP), boxcar, or nearest stereo frames | `render_stereo_f32(rate_hz, &mut frames)`, `render_stereo_i16(...)`, `with_resample_mode(...)` |
| Additive mixing into an existing stereo buffer | `mix_stereo_f32(rate_hz, gain, &mut frames)` or `mix_stereo_i16(...)` |
| Hardware unipolar DAC (`period = 1` PCM) vs. centered bipolar | `with_output_polarity(OutputPolarity::Unipolar)` / `OutputPolarity::Bipolar` |
| Optional DC-blocking & console analog LPFs | `with_output_filter(OutputFilter::DcBlock)` / `MegaDriveModel1` / `MegaDriveModel1Va3` / `MegaDriveModel2` / `LowPass` |
| Host channel muting & inspection | `set_channel_muted(ch, muted)`, `tone_state(ch)`, `noise_state()` |
| Deterministic binary save states | `save_state()` / `save_state_into(&mut buf)` and `load_state(&buf)` |
| A different master clock (e.g. PAL) | `Sn76489::new(variant).with_master_clock(hz)` |

## Variants

| Variant | LFSR & white-noise feedback | Period `0` | Divider / `READY` | Notes |
| --- | --- | --- | --- | --- |
| `ChipVariant::SegaVdp` | 16-bit XOR (`0x0009`, seed `0x8000`) | Constant high | `/16`, 32 clocks | SMS1/SMS2/Mega Drive VDP |
| `ChipVariant::SegaGameGear` | 16-bit XOR (`0x0009`, seed `0x8000`) | Constant high | `/16`, 32 clocks | Adds 8-bit L/R stereo `$06` |
| `ChipVariant::TiSn76489` | 15-bit XOR (`0x0003`, seed `0x4000`) | `1024` | `/16`, 32 clocks | SN76489A/AN/SN76496 (ColecoVision, BBC Micro, SG-1000, PCjr) |
| `ChipVariant::TiSn76494` | 15-bit XOR (`0x0003`, seed `0x4000`) | `1024` | `/2`, 4 clocks | No `/8` input clock prescaler |
| `ChipVariant::Ncr8496` | 16-bit XNOR (`0x0022`, seed `0x8000`) | `1024` | `/16`, 32 clocks | Tandy 1000 EX/HX/TX; resets LFSR on mode change only; inverted output |

## Sources

Derived strictly from public hardware documentation:

- Texas Instruments *SN76489AN / SN76494N / SN76496N Digital Complex Sound
  Generator* datasheets (register latch/data format, `/16` vs. `/2` clock
  dividers, 32-clock vs. 4-clock `READY` handshake, Tone 2 → Noise clock mux,
  2 dB attenuation steps).
- Maxim's *SN76489 Notes* (SMS Power!): Sega 16-bit (`0x0009`) vs. TI 15-bit
  (`0x0003`) LFSR taps and reset seeds, period `0` behavior on Sega VDP vs.
  TI silicon, and Game Gear stereo port `$06`.
- Public Tandy 1000 / VGM hardware specifications for the NCR 8496 PSG
  (16-bit XNOR `0x0022` LFSR, conditional mode-change reset, inverted polarity).

## Contribute

Bug reports, hardware measurements, tests and patches are welcome. See
[Contributing](CONTRIBUTING.md) for the test commands and clean-room rules,
or run `cargo doc --no-deps --open` for the API.
