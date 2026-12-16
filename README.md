# sn76489

[![CI](https://github.com/TusanHomichi/sn76489/actions/workflows/ci.yml/badge.svg)](https://github.com/TusanHomichi/sn76489/actions/workflows/ci.yml)

A dependency-free, `#![no_std]` Rust emulator of the Texas Instruments
SN76489 and Sega VDP / Game Gear Programmable Sound Generator (PSG).

Write latch/data bytes (and optional Game Gear stereo panning), step the
chip, and read mono or stereo samples. It models three 10-bit square-wave
tone channels, one LFSR noise channel (periodic and white noise), 4-bit
logarithmic attenuation (2 dB per step), and the hardware differences
between original TI silicon and Sega's integrated VDP / Game Gear variants.

The library forbids unsafe code, has zero third-party dependencies, and is
released under the [MIT license](LICENSE). It pairs cleanly with
[opn2](https://github.com/TusanHomichi/opn2) for full Mega Drive / Genesis
audio.

## Hear it

With Rust 1.88 or later, render the [chiptune example](examples/chiptune.rs),
render an uncompressed SMS/Game Gear/Mega Drive PSG [`.vgm` file](examples/vgm.rs),
or run the [throughput benchmark](examples/bench.rs):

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
cargo add sn76489 --git https://github.com/TusanHomichi/sn76489
```

Cargo records the selected revision in your lockfile. Use `--rev <commit>`
to request a specific revision.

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
| Master-clock stepping | `advance_master_clocks(clocks, on_sample)` |
| Native tick output (`clock / 16`), 16-bit, or per-channel | `clock_native_sample()`, `clock_sample_i16()`, `clock_native_channels()` |
| Anti-aliased resampled frames (`f32` or `i16`) | `render_stereo_f32(rate_hz, &mut frames)` or `render_stereo_i16(...)` |
| Additive mixing into an existing stereo buffer | `mix_stereo_f32(rate_hz, gain, &mut frames)` or `mix_stereo_i16(...)` |
| Optional DC-blocking & console analog LPFs | `with_output_filter(OutputFilter::DcBlock)` / `MegaDriveModel1` / `MegaDriveModel2` |
| Host channel muting & inspection | `set_channel_muted(ch, muted)`, `tone_state(ch)`, `noise_state()` |
| Deterministic binary save states | `save_state()` / `save_state_into(&mut buf)` and `load_state(&buf)` |
| A different master clock (e.g. PAL) | `Sn76489::new(variant).with_master_clock(hz)` |

## Variants

| Variant | LFSR width & white-noise taps | Period `0` behavior | Stereo (`write_stereo`) |
| --- | --- | --- | --- |
| `ChipVariant::SegaVdp` | 16-bit, bits 0 & 3 (`0x0009`) | Constant `+1` (PCM/PWM trick) | Ignored (centered) |
| `ChipVariant::SegaGameGear` | 16-bit, bits 0 & 3 (`0x0009`) | Constant `+1` (PCM/PWM trick) | 8-bit L/R channel mask |
| `ChipVariant::TiSn76489` | 15-bit, bits 0 & 1 (`0x0003`) | Treated as `1024` | Ignored (centered) |

## Sources

Derived strictly from public hardware documentation:

- Texas Instruments *SN76489AN Digital Complex Sound Generator* datasheet
  (register latch/data format, `/16` clock divider, 2 dB attenuation steps,
  noise rate selection).
- Maxim's *SN76489 Notes* (SMS Power!): Sega 16-bit (`0x0009`) vs. TI 15-bit
  (`0x0003`) LFSR taps and reset seeds, period `0` behavior on Sega VDP vs.
  TI silicon, and Game Gear stereo port `$06`.

## Contribute

Bug reports, hardware measurements, tests and patches are welcome. See
[Contributing](CONTRIBUTING.md) for the test commands and clean-room rules,
or run `cargo doc --no-deps --open` for the API.
