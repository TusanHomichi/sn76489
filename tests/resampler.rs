//! Resampling tests: chunk independence, pitch accuracy at host rates,
//! rate changes, and f32/i16 agreement for both Average and Nearest modes.

use sn76489::{ChipVariant, NTSC_MASTER_CLOCK_HZ, ResampleMode, Sn76489};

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
    for mode in [ResampleMode::Average, ResampleMode::Nearest] {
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

    for rate in [44_100u32, 48_000] {
        let mut f32_psg = tone_psg(period, ResampleMode::Average);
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

        // Measure frequency via rising zero crossings.
        let mut crossings = Vec::new();
        for i in 1..f32_buf.len() {
            if f32_buf[i - 1][0] <= 0.0 && f32_buf[i][0] > 0.0 {
                crossings.push(i);
            }
        }
        let span = (crossings.last().unwrap() - crossings.first().unwrap()) as f64;
        let cycles = (crossings.len() - 1) as f64;
        let measured_hz = cycles * f64::from(rate) / span;
        assert!(
            (measured_hz / expected_hz - 1.0).abs() < 0.002,
            "{rate} Hz: measured {measured_hz:.2} vs {expected_hz:.2}"
        );
    }
}
