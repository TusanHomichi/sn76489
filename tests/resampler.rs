//! Resampling tests: chunk independence, pitch accuracy at host rates,
//! rate changes, and f32/i16 agreement for both Average and Nearest modes.

use sn76489::{ChipVariant, NTSC_MASTER_CLOCK_HZ, OutputFilter, ResampleMode, Sn76489};

fn tone_psg(period: u16, mode: ResampleMode) -> Sn76489 {
    let mut psg = Sn76489::new(ChipVariant::SegaVdp).with_resample_mode(mode);
    psg.write(0x80 | (period & 0x0F) as u8);
    psg.write(((period >> 4) & 0x3F) as u8);
    psg.write(0x90);
    psg
}

fn render_chunks(psg: &mut Sn76489, rate: u32, chunks: &[usize]) -> Vec<[f32; 2]> {
    let mut out = Vec::new();
    for &size in chunks {
        let mut buf = vec![[0.0; 2]; size];
        psg.render_stereo_f32(rate, &mut buf);
        out.extend(buf);
    }
    out
}

#[test]
fn chunk_boundaries_change_nothing() {
    for mode in [
        ResampleMode::BandLimited,
        ResampleMode::Average,
        ResampleMode::Nearest,
    ] {
        for rate in [22_050, 44_100, 48_000, 96_000] {
            let whole = render_chunks(&mut tone_psg(254, mode), rate, &[8000]);
            let sizes = [1, 2, 3, 5, 8, 13, 21, 34, 55, 89, 144, 233, 377, 610, 987];
            let mut chunks = sizes.to_vec();
            chunks.push(8000 - sizes.iter().sum::<usize>());
            let split = render_chunks(&mut tone_psg(254, mode), rate, &chunks);
            assert_eq!(split, whole, "{mode:?} @ {rate} Hz");
        }
    }
}

#[test]
fn host_rates_preserve_pitch_and_i16_matches_f32() {
    let period = 254u16;
    let expected_hz = f64::from(NTSC_MASTER_CLOCK_HZ) / (32.0 * f64::from(period));

    for mode in [ResampleMode::BandLimited, ResampleMode::Average] {
        for rate in [44_100u32, 48_000] {
            let mut f32_psg = tone_psg(period, mode);
            let mut i16_psg = f32_psg.clone();
            let mut f32_buf = vec![[0.0_f32; 2]; rate as usize / 2];
            let mut i16_buf = vec![[0_i16; 2]; rate as usize / 2];
            f32_psg.render_stereo_f32(rate, &mut f32_buf);
            i16_psg.render_stereo_i16(rate, &mut i16_buf);

            // Check i16 matches f32 * 32768 within 1 LSB.
            for (&f, &s) in f32_buf.iter().zip(&i16_buf) {
                let want = (f64::from(f[0]) * 32768.0).round() as i16;
                assert!(s[0].abs_diff(want) <= 1);
            }

            // Measure frequency via rising zero crossings (skip BLEP 16-sample startup).
            let mut crossings = Vec::new();
            for i in 32..f32_buf.len() {
                if f32_buf[i - 1][0] <= 0.0 && f32_buf[i][0] > 0.0 {
                    crossings.push(i);
                }
            }
            let span = (crossings.last().unwrap() - crossings.first().unwrap()) as f64;
            let cycles = (crossings.len() - 1) as f64;
            let measured_hz = cycles * f64::from(rate) / span;
            assert!(
                (measured_hz / expected_hz - 1.0).abs() < 0.002,
                "{mode:?} {rate} Hz: measured {measured_hz:.2} vs {expected_hz:.2}"
            );
        }
    }
}

#[test]
fn output_filters_are_chunk_independent_and_block_dc_or_high_frequencies() {
    // Sega period-0 volume PCM emits pure DC; DcBlock settles it to 0.
    let mut dc_psg = Sn76489::new(ChipVariant::SegaVdp).with_output_filter(OutputFilter::DcBlock);
    dc_psg.write(0x80); // tone 0 period 0
    dc_psg.write(0x00);
    dc_psg.write(0x90); // full volume
    let dc_frames = render_chunks(&mut dc_psg, 48_000, &[24_000]);
    let tail = dc_frames[20_000..]
        .iter()
        .map(|f| f[0].abs())
        .fold(0.0_f32, f32::max);
    assert!(tail < 1e-4, "DC tail {tail}");

    // High-frequency square wave (~11.2 kHz: period 10) attenuated by MD1 & MD2 LPFs.
    let peak_of = |filter: OutputFilter| {
        let mut whole = tone_psg(10, ResampleMode::Average).with_output_filter(filter);
        let frames = render_chunks(&mut whole, 48_000, &[4096]);
        let mut split = tone_psg(10, ResampleMode::Average).with_output_filter(filter);
        let pieces = render_chunks(&mut split, 48_000, &[11, 47, 251, 907, 2880]);
        assert_eq!(pieces, frames, "{filter:?} chunk independence");
        frames[1024..]
            .iter()
            .map(|f| f[0].abs())
            .fold(0.0_f32, f32::max)
    };
    let dry = peak_of(OutputFilter::None);
    let md1 = peak_of(OutputFilter::MegaDriveModel1);
    let va3 = peak_of(OutputFilter::MegaDriveModel1Va3);
    let md2 = peak_of(OutputFilter::MegaDriveModel2);
    assert!(md1 < dry * 0.6, "MD1 {md1} vs dry {dry}");
    assert!(va3 < md1, "MD1 VA3 {va3} warmer than MD1 {md1}");
    assert!(md2 < md1 * 0.6, "MD2 {md2} vs MD1 {md1}");
}

#[test]
fn mix_stereo_f32_and_i16_add_into_existing_buffers() {
    for mode in [
        ResampleMode::BandLimited,
        ResampleMode::Average,
        ResampleMode::Nearest,
    ] {
        let mut ref_psg = tone_psg(254, mode).with_output_filter(OutputFilter::MegaDriveModel1);
        let mut mix_psg = ref_psg.clone();
        let mut ref_f32 = vec![[0.0_f32; 2]; 512];
        ref_psg.render_stereo_f32(48_000, &mut ref_f32);

        let mut mix_f32 = vec![[0.2_f32, -0.3_f32]; 512];
        mix_psg.mix_stereo_f32(48_000, 0.4, &mut mix_f32[..111]);
        mix_psg.mix_stereo_f32(48_000, 0.4, &mut mix_f32[111..]);
        for (i, (&base, &mixed)) in ref_f32.iter().zip(&mix_f32).enumerate() {
            assert!(
                (mixed[0] - (0.2 + base[0] * 0.4)).abs() < 1e-6,
                "{mode:?} left {i}"
            );
            assert!(
                (mixed[1] - (-0.3 + base[1] * 0.4)).abs() < 1e-6,
                "{mode:?} right {i}"
            );
        }

        let mut sat_psg = tone_psg(254, mode);
        let mut mix_i16 = vec![[i16::MAX - 5, i16::MIN + 5]; 256];
        sat_psg.mix_stereo_i16(48_000, 1.0, &mut mix_i16);
        assert!(mix_i16.iter().any(|&[l, _]| l == i16::MAX));
        assert!(mix_i16.iter().any(|&[_, r]| r == i16::MIN));
    }
}
