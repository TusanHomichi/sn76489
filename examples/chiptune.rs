//! Render a short four-channel Game Gear stereo chiptune phrase to a new WAV file.

use sn76489::{ChipVariant, Sn76489};
use std::fs::File;
use std::io::{self, BufWriter, Write};

const RATE: u32 = 48_000;

fn set_tone(psg: &mut Sn76489, ch: u8, period: u16, att: u8) {
    psg.write(0x80 | (ch << 5) | (period & 0x0F) as u8);
    psg.write(((period >> 4) & 0x3F) as u8);
    psg.write(0x90 | (ch << 5) | (att & 0x0F));
}

fn play_phrase() -> Vec<[i16; 2]> {
    let mut psg = Sn76489::new(ChipVariant::SegaGameGear);
    // Bass centered (ch 0), lead left+right (ch 1), arpeggio right (ch 2), hi-hat left (ch 3).
    psg.write_stereo(0b1011_1111);

    let step_frames = (RATE as usize) / 10; // 100 ms per step
    let bass = [508u16, 508, 427, 427, 381, 381, 427, 453];
    let arp = [254u16, 202, 169, 127, 254, 202, 169, 127];
    let mut out = Vec::with_capacity(step_frames * 16);

    for step in 0..16usize {
        set_tone(&mut psg, 0, bass[step % bass.len()], 2);
        set_tone(&mut psg, 1, arp[step % arp.len()], 4);
        set_tone(&mut psg, 2, arp[(step + 2) % arp.len()], 5);
        // Short crisp white-noise hi-hat on every other step.
        psg.write(0xE4); // white noise, fast shift
        psg.write(0xF0 | if step % 2 == 0 { 5 } else { 15 });

        let mut chunk = vec![[0i16; 2]; step_frames];
        let (attack, tail) = chunk.split_at_mut(step_frames / 3);
        psg.render_stereo_i16(RATE, attack);
        psg.write(0xFF); // silence hi-hat tail
        psg.render_stereo_i16(RATE, tail);
        out.extend_from_slice(&chunk);
    }
    out
}

fn main() -> io::Result<()> {
    let mut args = std::env::args_os().skip(1);
    let Some(path) = args.next().filter(|_| args.next().is_none()) else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "usage: cargo run --release --example chiptune -- chiptune.wav",
        ));
    };
    let frames = play_phrase();
    let mut out = BufWriter::new(File::create_new(path)?);
    let data_len = u32::try_from(frames.len() * 4).expect("phrase fits in WAV");
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_len).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16_u32.to_le_bytes())?;
    out.write_all(&1_u16.to_le_bytes())?;
    out.write_all(&2_u16.to_le_bytes())?;
    out.write_all(&RATE.to_le_bytes())?;
    out.write_all(&(RATE * 4).to_le_bytes())?;
    out.write_all(&4_u16.to_le_bytes())?;
    out.write_all(&16_u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;
    for [left, right] in frames {
        out.write_all(&left.to_le_bytes())?;
        out.write_all(&right.to_le_bytes())?;
    }
    out.flush()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_renders_stereo_chiptune_audio() {
        let frames = play_phrase();
        assert!(frames.len() >= RATE as usize);
        assert!(frames.iter().any(|&[l, _]| l.abs() > 2000));
        assert!(
            frames.iter().any(|&[l, r]| l != r),
            "Game Gear stereo active"
        );
    }
}
