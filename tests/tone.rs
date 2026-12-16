//! Tone channel frequency accuracy, attenuation steps, period-0 variant
//! behavior (Sega constant-high PCM vs TI 1024-period), and master-clock
//! stepping.

use sn76489::{ChipVariant, MASTER_CLOCKS_PER_TICK, NTSC_MASTER_CLOCK_HZ, Sn76489};

fn set_tone(psg: &mut Sn76489, channel: u8, period: u16, attenuation: u8) {
    assert!(channel < 3);
    psg.write(0x80 | (channel << 5) | (period & 0x0F) as u8);
    psg.write(((period >> 4) & 0x3F) as u8);
    psg.write(0x90 | (channel << 5) | (attenuation & 0x0F));
}

#[test]
fn tone_frequency_matches_clock_over_32_times_period() {
    for channel in 0..3u8 {
        for period in [10u16, 64, 254, 512, 1023] {
            let mut psg = Sn76489::new(ChipVariant::SegaVdp);
            set_tone(&mut psg, channel, period, 0);
            // Warm up one period so counter is synchronized.
            for _ in 0..(usize::from(period) * 2) {
                psg.clock_native_sample();
            }
            let total_ticks = usize::from(period) * 20;
            let mut prev = psg.clock_native_sample()[0];
            let mut crossings = 0usize;
            for _ in 0..total_ticks {
                let sample = psg.clock_native_sample()[0];
                if (prev > 0 && sample < 0) || (prev < 0 && sample > 0) {
                    crossings += 1;
                }
                prev = sample;
            }
            // 20 half-periods = 20 crossings (10 full square wave cycles).
            assert_eq!(crossings, 20, "ch {channel} period {period}");
        }
    }
}

#[test]
fn period_zero_is_constant_high_on_sega_and_1024_on_ti() {
    // Sega VDP & Game Gear: period 0 holds constant +1 (volume-register PCM).
    for variant in [ChipVariant::SegaVdp, ChipVariant::SegaGameGear] {
        let mut psg = Sn76489::new(variant);
        set_tone(&mut psg, 0, 0, 0);
        for _ in 0..3000 {
            assert_eq!(psg.clock_native_sample(), [2047, 2047], "{variant:?}");
        }
        // Varying attenuation steps DC level cleanly for 4-bit PCM playback.
        psg.write(0x90 | 4);
        assert_eq!(psg.clock_native_sample(), [815, 815]);
        psg.write(0x90 | 15);
        assert_eq!(psg.clock_native_sample(), [0, 0]);
    }

    // TI SN76489: period 0 counts as 1024 (toggles every 1024 ticks).
    let mut ti = Sn76489::new(ChipVariant::TiSn76489);
    set_tone(&mut ti, 0, 0, 0);
    for _ in 0..2048 {
        ti.clock_native_sample();
    }
    let mut prev = ti.clock_native_sample()[0];
    let mut crossings = 0usize;
    for _ in 0..(1024 * 6) {
        let cur = ti.clock_native_sample()[0];
        if (prev > 0 && cur < 0) || (prev < 0 && cur > 0) {
            crossings += 1;
        }
        prev = cur;
    }
    assert_eq!(crossings, 6, "TI period 0 toggles every 1024 ticks");
}

#[test]
fn attenuation_steps_are_two_db_and_15_is_silent() {
    let mut psg = Sn76489::new(ChipVariant::SegaVdp);
    set_tone(&mut psg, 0, 0, 0);
    let mut levels = Vec::new();
    for att in 0..16u8 {
        psg.write(0x90 | att);
        levels.push(psg.clock_native_sample()[0]);
    }
    assert_eq!(levels[0], 2047);
    assert_eq!(levels[15], 0);
    for step in 0..14 {
        let db = 20.0 * (f64::from(levels[step]) / f64::from(levels[step + 1])).log10();
        assert!(
            (db - 2.0).abs() < 0.10,
            "step {step}->{}: {db:.3} dB",
            step + 1
        );
    }
}

#[test]
fn advance_master_clocks_matches_native_ticks_across_arbitrary_splits() {
    let mut native = Sn76489::new(ChipVariant::SegaVdp);
    set_tone(&mut native, 0, 120, 1);
    set_tone(&mut native, 1, 200, 3);
    let mut stepped = native.clone();

    let expected: Vec<[i32; 2]> = (0..400).map(|_| native.clock_native_sample()).collect();
    let mut got = Vec::new();
    let chunks = [1u32, 3, 7, 16, 31, 64, 100];
    let mut remaining = 400 * MASTER_CLOCKS_PER_TICK;
    let mut i = 0;
    while remaining > 0 {
        let step = chunks[i % chunks.len()].min(remaining);
        stepped.advance_master_clocks(step, |s| got.push(s));
        remaining -= step;
        i += 1;
    }
    assert_eq!(stepped.pending_master_clocks(), 0);
    assert_eq!(got, expected);
    assert!(
        (stepped.native_sample_rate_hz() - f64::from(NTSC_MASTER_CLOCK_HZ) / 16.0).abs() < 1e-9
    );
}
