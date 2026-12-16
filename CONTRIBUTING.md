# Contributing to sn76489

Bug reports, hardware measurements, tests and patches are welcome.
[Open an issue](https://github.com/TusanHomichi/sn76489/issues/new) or send
a pull request against `main`.

## Design principles

- Clean-room implementation from public hardware documentation (the Texas
  Instruments SN76489AN datasheet and Maxim's SMS Power! SN76489 hardware
  notes). Leave emulator source code, ROMs and game audio out of patches.
- `#![no_std]` library with `#![forbid(unsafe_code)]` and zero third-party
  dependencies.
- Rust 1.88 is the minimum supported version.

## Check a change

From the repository root, run:

```sh
cargo fmt --all --check
cargo clippy --locked --all-targets -- -D warnings
cargo test --locked --all-targets
cargo test --locked --doc
RUSTDOCFLAGS="-D warnings" cargo doc --locked --no-deps
cargo run --locked --offline --release --example chiptune -- chiptune.wav
cargo package --locked --offline
```
