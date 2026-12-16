//! Save-state round-trip fidelity and atomic error handling.

use sn76489::{ChipVariant, PAL_MASTER_CLOCK_HZ, ResampleMode, STATE_SIZE, Sn76489, StateError};

fn active_psg(variant: ChipVariant, mode: ResampleMode) -> Sn76489 {
    let mut psg = Sn76489::new(variant)
        .with_master_clock(PAL_MASTER_CLOCK_HZ)
        .with_resample_mode(mode);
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
    psg.advance_master_clocks(11, |_| {});
    psg
}

#[test]
fn save_and_load_state_is_bit_exact() {
    for variant in [
        ChipVariant::SegaVdp,
        ChipVariant::SegaGameGear,
        ChipVariant::TiSn76489,
    ] {
        for mode in [ResampleMode::Average, ResampleMode::Nearest] {
            let mut orig = active_psg(variant, mode);
            let snap = orig.save_state();
            assert_eq!(snap.len(), STATE_SIZE);

            let mut restored = Sn76489::new(ChipVariant::SegaVdp);
            restored.load_state(&snap).expect("valid snapshot");
            assert_eq!(restored.save_state(), snap);

            // Native master-clock continuation matches bit-for-bit.
            let mut orig_n = orig.clone();
            let mut rest_n = restored.clone();
            let mut a = Vec::new();
            let mut b = Vec::new();
            orig_n.advance_master_clocks(400 * 16 + 7, |s| a.push(s));
            rest_n.advance_master_clocks(400 * 16 + 7, |s| b.push(s));
            assert_eq!(b, a, "{variant:?} {mode:?} native");

            // Resampled continuation matches bit-for-bit.
            let mut fa = vec![[0.0_f32; 2]; 512];
            let mut fb = vec![[0.0_f32; 2]; 512];
            orig.render_stereo_f32(48_000, &mut fa);
            restored.render_stereo_f32(48_000, &mut fb);
            assert_eq!(fb, fa, "{variant:?} {mode:?} resampled");
        }
    }
}

#[test]
fn load_state_rejects_corrupt_buffers_atomically() {
    let mut psg = active_psg(ChipVariant::SegaGameGear, ResampleMode::Average);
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
