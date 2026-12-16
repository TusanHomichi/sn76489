//! Save-state round-trip fidelity and atomic error handling.

use sn76489::{
    ChipVariant, OutputFilter, OutputPolarity, PAL_MASTER_CLOCK_HZ, ResampleMode, STATE_SIZE,
    Sn76489, StateError,
};

fn active_psg(variant: ChipVariant, mode: ResampleMode, polarity: OutputPolarity) -> Sn76489 {
    let mut psg = Sn76489::new(variant)
        .with_master_clock(PAL_MASTER_CLOCK_HZ)
        .with_resample_mode(mode)
        .with_output_polarity(polarity)
        .with_output_filter(OutputFilter::MegaDriveModel1Va3);
    psg.set_channel_mute_mask(0b0010);
    psg.write_stereo(0xE7);
    for (ch, period, att) in [(0u8, 123u16, 1u8), (1, 245, 3), (2, 77, 2)] {
        psg.write(0x80 | (ch << 5) | (period & 0x0F) as u8);
        psg.write((period >> 4) as u8);
        psg.write(0x90 | (ch << 5) | att);
    }
    psg.write(0xE7); // white noise driven by tone 2
    psg.write(0xF2);
    let mut warmup = [[0.0_f32; 2]; 257];
    psg.render_stereo_f32(44_100, &mut warmup);
    // Leave an active READY busy countdown + partial master-clock remainder.
    psg.write(0x91);
    psg.advance_master_clocks(1, |_| {});
    psg
}

#[test]
fn save_and_load_state_is_bit_exact() {
    for variant in [
        ChipVariant::SegaVdp,
        ChipVariant::SegaGameGear,
        ChipVariant::TiSn76489,
        ChipVariant::TiSn76494,
        ChipVariant::Ncr8496,
    ] {
        for mode in [
            ResampleMode::BandLimited,
            ResampleMode::Average,
            ResampleMode::Nearest,
        ] {
            for polarity in [OutputPolarity::Bipolar, OutputPolarity::Unipolar] {
                let mut orig = active_psg(variant, mode, polarity);
                let snap = orig.save_state();
                assert_eq!(snap.len(), STATE_SIZE);

                let mut restored = Sn76489::new(ChipVariant::SegaVdp);
                restored.load_state(&snap).expect("valid snapshot");
                assert_eq!(restored.save_state(), snap);
                assert_eq!(restored.output_polarity(), polarity);
                assert_eq!(
                    restored.busy_master_clocks_remaining(),
                    orig.busy_master_clocks_remaining()
                );

                // Native master-clock continuation matches bit-for-bit.
                let mut orig_n = orig.clone();
                let mut rest_n = restored.clone();
                let mut a = Vec::new();
                let mut b = Vec::new();
                orig_n.advance_master_clocks(400 * 16 + 7, |s| a.push(s));
                rest_n.advance_master_clocks(400 * 16 + 7, |s| b.push(s));
                assert_eq!(b, a, "{variant:?} {mode:?} {polarity:?} native");

                // Resampled continuation matches bit-for-bit.
                let mut fa = vec![[0.0_f32; 2]; 512];
                let mut fb = vec![[0.0_f32; 2]; 512];
                orig.render_stereo_f32(48_000, &mut fa);
                restored.render_stereo_f32(48_000, &mut fb);
                assert_eq!(fb, fa, "{variant:?} {mode:?} {polarity:?} resampled");
            }
        }
    }
}

#[test]
fn load_state_rejects_corrupt_buffers_atomically() {
    let mut psg = active_psg(
        ChipVariant::SegaGameGear,
        ResampleMode::BandLimited,
        OutputPolarity::Unipolar,
    );
    let good = psg.save_state();

    let mut short = [0u8; 8];
    assert_eq!(
        psg.save_state_into(&mut short),
        Err(StateError::InvalidLength {
            expected: STATE_SIZE,
            actual: 8
        })
    );
    assert_eq!(
        psg.load_state(&short),
        Err(StateError::InvalidLength {
            expected: STATE_SIZE,
            actual: 8
        })
    );

    let mut bad_magic = good;
    bad_magic[0] = b'X';
    assert_eq!(psg.load_state(&bad_magic), Err(StateError::InvalidMagic));

    let mut bad_ver = good;
    bad_ver[4..6].copy_from_slice(&9u16.to_le_bytes());
    assert_eq!(
        psg.load_state(&bad_ver),
        Err(StateError::UnsupportedVersion(9))
    );

    let mut bad_variant = good;
    bad_variant[6] = 99;
    assert!(matches!(
        psg.load_state(&bad_variant),
        Err(StateError::InvalidData(_))
    ));

    assert_eq!(psg.save_state(), good);
}

#[test]
fn fuzz_corrupt_snapshots_and_random_writes_never_panic() {
    let mut seed = 0xCAFE_BABEu32;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 17;
        seed ^= seed << 5;
        seed
    };

    let base = active_psg(
        ChipVariant::SegaGameGear,
        ResampleMode::BandLimited,
        OutputPolarity::Bipolar,
    );
    let valid = base.save_state();
    let mut probe = base.clone();

    // Flip bits across every byte offset of a valid snapshot.
    for offset in 0..STATE_SIZE {
        let mut mutated = valid;
        mutated[offset] ^= 0xFF;
        if probe.load_state(&mutated).is_ok() {
            let mut out = [[0.0_f32; 2]; 16];
            probe.render_stereo_f32(48_000, &mut out);
            assert!(out.iter().all(|[l, r]| l.is_finite() && r.is_finite()));
        }
    }

    // Random garbage buffers of varying lengths.
    let mut guard = base.clone();
    for len in [0usize, 1, 4, 8, STATE_SIZE - 1, STATE_SIZE, STATE_SIZE + 1] {
        let mut buf = vec![0u8; len];
        for b in &mut buf {
            *b = (next() & 0xFF) as u8;
        }
        let _ = guard.load_state(&buf);
    }

    // Random register write storm + rendering + save/load round-trips.
    let mut psg = Sn76489::new(ChipVariant::SegaGameGear).with_output_filter(OutputFilter::DcBlock);
    let mut f32_buf = [[0.0_f32; 2]; 32];
    let mut i16_buf = [[0_i16; 2]; 32];
    for step in 0..500 {
        for _ in 0..8 {
            psg.write((next() & 0xFF) as u8);
            if next() & 3 == 0 {
                psg.write_stereo((next() & 0xFF) as u8);
            }
        }
        psg.advance_master_clocks(next() % 128, |_| {});
        if step % 2 == 0 {
            psg.render_stereo_f32(48_000, &mut f32_buf);
            assert!(f32_buf.iter().all(|[l, r]| l.is_finite() && r.is_finite()));
        } else {
            psg.render_stereo_i16(44_100, &mut i16_buf);
        }
        if step % 50 == 0 {
            let snap = psg.save_state();
            let mut clone = Sn76489::new(ChipVariant::SegaVdp);
            clone.load_state(&snap).expect("fresh snapshot valid");
            assert_eq!(clone.save_state(), snap);
        }
    }
}
