//! Noise channel LFSR behavior: periodic vs white noise, Sega 16-bit (0x0009)
//! vs TI 15-bit (0x0003) polynomials, Tone 2 period coupling, and LFSR reset.

use sn76489::{ChipVariant, NoiseMode, Sn76489};

#[test]
fn periodic_noise_repeats_with_lfsr_width() {
    for (variant, expected_period) in [
        (ChipVariant::SegaVdp, 16usize),
        (ChipVariant::SegaGameGear, 16),
        (ChipVariant::TiSn76489, 15),
    ] {
        let mut psg = Sn76489::new(variant);
        psg.write(0xE0); // periodic noise, rate 0 (/16 -> shifts every 32 ticks)
        psg.write(0xF0); // noise full volume
        assert_eq!(psg.noise_state().mode, NoiseMode::Periodic);
        assert_eq!(psg.noise_state().rate, 0);

        // Capture one bit per LFSR shift (every 32 ticks).
        let mut bits = Vec::new();
        for _ in 0..(expected_period * 3) {
            let mut last_bit = false;
            for _ in 0..32 {
                psg.clock_native_sample();
                last_bit = psg.noise_state().output_high;
            }
            bits.push(last_bit);
        }
        // Exactly one high bit per LFSR period, repeating identically.
        let high_count: usize = bits[..expected_period].iter().filter(|&&b| b).count();
        assert_eq!(
            high_count, 1,
            "{variant:?}: 1 pulse per {expected_period} shifts"
        );
        assert_eq!(
            bits[..expected_period],
            bits[expected_period..expected_period * 2],
            "{variant:?}: periodic repeat"
        );
    }
}

#[test]
fn white_noise_produces_distinct_sega_16bit_and_ti_15bit_sequences() {
    let run_white = |variant: ChipVariant| -> Vec<i32> {
        let mut psg = Sn76489::new(variant);
        psg.write(0xE4); // white noise, rate 0
        psg.write(0xF0); // full volume
        assert_eq!(psg.noise_state().mode, NoiseMode::White);
        (0..4000).map(|_| psg.clock_native_sample()[0]).collect()
    };

    let sega = run_white(ChipVariant::SegaVdp);
    let ti = run_white(ChipVariant::TiSn76489);
    assert_ne!(
        sega, ti,
        "Sega 16-bit (0x0009) and TI 15-bit (0x0003) must differ"
    );

    // Both should transition frequently between +2047 and -2047.
    for (name, seq) in [("sega", &sega), ("ti", &ti)] {
        let transitions = seq.windows(2).filter(|w| w[0] != w[1]).count();
        assert!(transitions > 20, "{name}: {transitions} transitions");
    }
}

#[test]
fn noise_rate_3_tracks_tone_2_period_and_writing_noise_resets_lfsr() {
    let mut psg = Sn76489::new(ChipVariant::SegaVdp);
    // Tone 2 period = 8 -> noise shifts every 16 ticks.
    psg.write(0xC8); // tone 2 low nibble = 8
    psg.write(0x00); // high bits = 0
    psg.write(0xE3); // periodic noise, rate 3 (tone 2)
    psg.write(0xF0); // full volume

    let seed = psg.noise_state().lfsr;
    assert_eq!(seed, 0x8000);
    for _ in 0..200 {
        psg.clock_native_sample();
    }
    assert_ne!(psg.noise_state().lfsr, seed, "LFSR shifted with tone 2");

    // Writing noise control (latch or data) resets LFSR to seed.
    psg.write(0xE7);
    assert_eq!(psg.noise_state().lfsr, seed);
    for _ in 0..200 {
        psg.clock_native_sample();
    }
    assert_ne!(psg.noise_state().lfsr, seed);
    psg.write(0x07); // data byte while latched to noise control
    assert_eq!(psg.noise_state().lfsr, seed);
}
