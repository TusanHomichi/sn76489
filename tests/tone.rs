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

#[test]
fn unipolar_polarity_enables_period_one_volume_register_pcm() {
    use sn76489::{OutputPolarity, ResampleMode};

    for variant in [ChipVariant::SegaVdp, ChipVariant::TiSn76489] {
        for mode in [ResampleMode::BandLimited, ResampleMode::Average] {
            let mut uni = Sn76489::new(variant)
                .with_output_polarity(OutputPolarity::Unipolar)
                .with_resample_mode(mode);
            set_tone(&mut uni, 0, 1, 0); // period 1: 111.86 kHz ultrasonic carrier

            let mut bi = Sn76489::new(variant)
                .with_output_polarity(OutputPolarity::Bipolar)
                .with_resample_mode(mode);
            set_tone(&mut bi, 0, 1, 0);

            let mut uni_buf = vec![[0.0_f32; 2]; 256];
            let mut bi_buf = vec![[0.0_f32; 2]; 256];
            uni.render_stereo_f32(48_000, &mut uni_buf);
            bi.render_stereo_f32(48_000, &mut bi_buf);

            // Unipolar integrates 0 / +2047 to +1023.5 / 8192 (~0.125), enabling PCM!
            let uni_mean: f32 =
                uni_buf[64..].iter().map(|f| f[0]).sum::<f32>() / (uni_buf.len() - 64) as f32;
            let bi_mean: f32 =
                bi_buf[64..].iter().map(|f| f[0]).sum::<f32>() / (bi_buf.len() - 64) as f32;
            assert!(
                (uni_mean - (2047.0 / 2.0 / 8192.0)).abs() < 0.005,
                "{variant:?} {mode:?} unipolar mean {uni_mean}"
            );
            assert!(
                bi_mean.abs() < 0.005,
                "{variant:?} {mode:?} bipolar mean {bi_mean}"
            );

            // Stepping attenuation downwards steps the carrier mean down by ~2 dB per step.
            uni.write(0x90 | 6);
            let mut quiet_buf = vec![[0.0_f32; 2]; 256];
            uni.render_stereo_f32(48_000, &mut quiet_buf);
            let quiet_mean: f32 =
                quiet_buf[64..].iter().map(|f| f[0]).sum::<f32>() / (quiet_buf.len() - 64) as f32;
            assert!(
                quiet_mean > 0.02 && quiet_mean < uni_mean * 0.35,
                "{variant:?} {mode:?} quiet mean {quiet_mean}"
            );
        }
    }
}

#[test]
fn ready_pin_timing_and_busy_write_dropping_follow_datasheets() {
    use sn76489::{READY_MASTER_CLOCKS, SN76494_READY_MASTER_CLOCKS};

    // Standard SN76489 / Sega VDP: 32 master clocks busy per write.
    let mut psg = Sn76489::new(ChipVariant::SegaVdp).with_drop_writes_while_busy(true);
    assert!(psg.is_ready());
    assert_eq!(psg.busy_master_clocks_remaining(), 0);

    psg.write(0x90); // Tone 0 full volume (att = 0)
    assert!(!psg.is_ready());
    assert_eq!(psg.busy_master_clocks_remaining(), READY_MASTER_CLOCKS);

    // Write arriving while busy is ignored and does not reload busy_clocks.
    psg.write(0x9F);
    assert_eq!(psg.tone_state(0).attenuation, 0);
    assert_eq!(psg.busy_master_clocks_remaining(), READY_MASTER_CLOCKS);

    psg.advance_master_clocks(31, |_| {});
    assert!(!psg.is_ready());
    assert_eq!(psg.busy_master_clocks_remaining(), 1);
    psg.write(0x9F);
    assert_eq!(psg.tone_state(0).attenuation, 0);

    psg.advance_master_clocks(1, |_| {});
    assert!(psg.is_ready());
    psg.write(0x9F);
    assert_eq!(psg.tone_state(0).attenuation, 15);

    // TI SN76494 (no /8 prescaler): 4 master clocks busy and /2 tick divider.
    let mut sn94 = Sn76489::new(ChipVariant::TiSn76494).with_drop_writes_while_busy(true);
    assert!((sn94.native_sample_rate_hz() - f64::from(NTSC_MASTER_CLOCK_HZ) / 2.0).abs() < 1e-9);
    sn94.write(0x90);
    assert_eq!(
        sn94.busy_master_clocks_remaining(),
        SN76494_READY_MASTER_CLOCKS
    );
    let mut ticks = 0usize;
    sn94.advance_master_clocks(4, |_| ticks += 1);
    assert_eq!(ticks, 2, "4 clocks / 2 = 2 native ticks");
    assert!(sn94.is_ready());
}

#[test]
fn batch_native_apis_match_single_tick_bit_for_bit() {
    use sn76489::OutputPolarity;

    for variant in [
        ChipVariant::SegaVdp,
        ChipVariant::SegaGameGear,
        ChipVariant::TiSn76489,
        ChipVariant::TiSn76494,
        ChipVariant::Ncr8496,
    ] {
        for polarity in [OutputPolarity::Bipolar, OutputPolarity::Unipolar] {
            let mut single = Sn76489::new(variant).with_output_polarity(polarity);
            single.write_stereo(0xD6);
            set_tone(&mut single, 0, 0, 1);
            set_tone(&mut single, 1, 23, 2);
            set_tone(&mut single, 2, 117, 3);
            single.write(0xE7);
            single.write(0xF1);

            let mut batch_i32 = single.clone();
            let mut batch_i16 = single.clone();

            let expected_i32: Vec<[i32; 2]> =
                (0..1024).map(|_| single.clock_native_sample()).collect();
            let mut got_i32 = vec![[0i32; 2]; 1024];
            batch_i32.clock_native_samples(&mut got_i32);
            assert_eq!(got_i32, expected_i32, "{variant:?} {polarity:?} i32");
            assert_eq!(
                batch_i32.busy_master_clocks_remaining(),
                single.busy_master_clocks_remaining()
            );

            let mut got_i16 = vec![[0i16; 2]; 1024];
            batch_i16.clock_samples_i16(&mut got_i16);
            let expected_i16: Vec<[i16; 2]> = expected_i32
                .iter()
                .map(|&[l, r]| [(l * 4) as i16, (r * 4) as i16])
                .collect();
            assert_eq!(got_i16, expected_i16, "{variant:?} {polarity:?} i16");
        }
    }
}
