//! Game Gear stereo panning (`write_stereo` / port `$06` / VGM `$4F`),
//! per-channel native outputs, and host channel muting.

use sn76489::{ChipVariant, Sn76489};

#[test]
fn game_gear_stereo_routes_each_channel_independently() {
    let mut gg = Sn76489::new(ChipVariant::SegaGameGear);
    // All 3 tones at constant +2047 (period 0, att 0) + noise full volume.
    for ch in 0..3u8 {
        gg.write(0x80 | (ch << 5));
        gg.write(0x00);
        gg.write(0x90 | (ch << 5));
    }

    // Tone 0 left only (bit 4), Tone 1 right only (bit 1), Tone 2 both (bits 6 & 2).
    gg.write_stereo((1 << 4) | (1 << 1) | (1 << 6) | (1 << 2));
    assert_eq!(gg.stereo_mask(), 0x56);

    let per_ch = gg.clock_native_channels();
    assert_eq!(per_ch[0], [2047, 0]);
    assert_eq!(per_ch[1], [0, 2047]);
    assert_eq!(per_ch[2], [2047, 2047]);
    assert_eq!(per_ch[3], [0, 0]);
    assert_eq!(gg.clock_native_sample(), [4094, 4094]);

    // Mono variants ignore write_stereo and keep channels centered.
    let mut mono = Sn76489::new(ChipVariant::SegaVdp);
    mono.write(0x80);
    mono.write(0x00);
    mono.write(0x90);
    mono.write_stereo(0x00);
    assert_eq!(mono.stereo_mask(), 0xFF);
    assert_eq!(mono.clock_native_sample(), [2047, 2047]);
}

#[test]
fn host_mute_mask_silences_output_without_stalling_synthesis() {
    let mut unmuted = Sn76489::new(ChipVariant::SegaVdp);
    for (ch, period) in [(0u8, 60u16), (1, 95), (2, 140)] {
        unmuted.write(0x80 | (ch << 5) | (period & 0x0F) as u8);
        unmuted.write((period >> 4) as u8);
        unmuted.write(0x90 | (ch << 5) | 2);
    }
    unmuted.write(0xE4);
    unmuted.write(0xF4);

    let mut muted = unmuted.clone();
    muted.set_channel_muted(0, true);
    muted.set_channel_muted(3, true);
    assert_eq!(muted.channel_mute_mask(), 0b1001);
    assert!(muted.is_channel_muted(0));
    assert!(!muted.is_channel_muted(1));

    for _ in 0..200 {
        let u = unmuted.clock_native_channels();
        let m = muted.clock_native_channels();
        assert_eq!(m[0], [0, 0]);
        assert_eq!(m[1], u[1]);
        assert_eq!(m[2], u[2]);
        assert_eq!(m[3], [0, 0]);
    }

    // Unmuting resumes bit-for-bit identically.
    muted.set_channel_mute_mask(0);
    for _ in 0..200 {
        assert_eq!(muted.clock_native_sample(), unmuted.clock_native_sample());
    }

    // Mute mask persists across reset.
    muted.set_channel_mute_mask(0b0101);
    muted.reset();
    assert_eq!(muted.channel_mute_mask(), 0b0101);
}
