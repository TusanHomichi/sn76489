//! Render the SN76489 PSG track of an uncompressed `.vgm` file (Master System,
//! Game Gear, Mega Drive, ColecoVision, SG-1000) to a 16-bit stereo WAV file.
//!
//! Usage:
//! ```sh
//! cargo run --release --example vgm -- input.vgm output.wav \
//!     [--sega|--gg|--ti|--sn76494|--ncr8496] [--bipolar|--unipolar] \
//!     [--band-limited|--average|--nearest] \
//!     [--filter none|dc-block|md1|md1-va3|md2|lp:<hz>] \
//!     [--rate 48000] [--loops 1] [--fade 0]
//! ```

use sn76489::{
    ChipVariant, NTSC_MASTER_CLOCK_HZ, OutputFilter, OutputPolarity, ResampleMode, Sn76489,
};
use std::fs::{self, File};
use std::io::{self, BufWriter, Write};

const VGM_BASE_RATE: u32 = 44_100;

struct VgmHeader {
    psg_clock: u32,
    data_offset: usize,
    loop_offset: Option<usize>,
}

fn read_u32_le(data: &[u8], offset: usize) -> Option<u32> {
    let bytes: [u8; 4] = data.get(offset..offset + 4)?.try_into().ok()?;
    Some(u32::from_le_bytes(bytes))
}

fn read_u16_le(data: &[u8], offset: usize) -> Option<u16> {
    let bytes: [u8; 2] = data.get(offset..offset + 2)?.try_into().ok()?;
    Some(u16::from_le_bytes(bytes))
}

fn parse_header(data: &[u8]) -> Result<VgmHeader, &'static str> {
    if data.len() < 0x40 || &data[0..4] != b"Vgm " {
        return Err("not an uncompressed VGM file (missing \"Vgm \" header)");
    }
    let version = read_u32_le(data, 0x08).ok_or("truncated VGM version")?;
    let raw_clock = read_u32_le(data, 0x0C).unwrap_or(0) & 0x3FFF_FFFF;
    let psg_clock = if raw_clock == 0 {
        NTSC_MASTER_CLOCK_HZ
    } else {
        raw_clock
    };
    let data_offset = if version >= 0x150 {
        let rel = read_u32_le(data, 0x34).unwrap_or(0) as usize;
        if rel == 0 { 0x40 } else { 0x34 + rel }
    } else {
        0x40
    };
    if data_offset > data.len() {
        return Err("VGM data offset points past end of file");
    }
    let loop_rel = read_u32_le(data, 0x1C).unwrap_or(0) as usize;
    let loop_offset = (loop_rel != 0 && 0x1C + loop_rel < data.len()).then_some(0x1C + loop_rel);
    Ok(VgmHeader {
        psg_clock,
        data_offset,
        loop_offset,
    })
}

struct RenderConfig {
    variant: ChipVariant,
    polarity: OutputPolarity,
    resample_mode: ResampleMode,
    output_filter: OutputFilter,
    output_rate_hz: u32,
    loops: u32,
    fade_seconds: f64,
}

fn render_vgm(data: &[u8], cfg: &RenderConfig) -> Result<Vec<[i16; 2]>, &'static str> {
    let header = parse_header(data)?;
    let mut psg = Sn76489::new(cfg.variant)
        .with_master_clock(header.psg_clock)
        .with_output_polarity(cfg.polarity)
        .with_resample_mode(cfg.resample_mode)
        .with_output_filter(cfg.output_filter);
    let mut frames: Vec<[i16; 2]> = Vec::new();
    let mut wait_rem: u64 = 0;
    let mut pos = header.data_offset;
    let mut loops_remaining = cfg.loops.saturating_sub(1);
    let output_rate_hz = cfg.output_rate_hz;
    let fade_seconds = cfg.fade_seconds;

    let mut render_wait = |psg: &mut Sn76489, vgm_samples: u32| {
        if vgm_samples == 0 {
            return;
        }
        let numer = u64::from(vgm_samples) * u64::from(output_rate_hz) + wait_rem;
        let out_frames = (numer / u64::from(VGM_BASE_RATE)) as usize;
        wait_rem = numer % u64::from(VGM_BASE_RATE);
        if out_frames > 0 {
            let start = frames.len();
            frames.resize(start + out_frames, [0; 2]);
            psg.render_stereo_i16(output_rate_hz, &mut frames[start..]);
        }
    };

    while pos < data.len() {
        let cmd = data[pos];
        pos += 1;
        match cmd {
            0x4F => {
                let val = *data.get(pos).ok_or("truncated 0x4F")?;
                pos += 1;
                psg.write_stereo(val);
            }
            0x50 => {
                let val = *data.get(pos).ok_or("truncated 0x50")?;
                pos += 1;
                psg.write(val);
            }
            0x61 => {
                let wait = read_u16_le(data, pos).ok_or("truncated 0x61")?;
                pos += 2;
                render_wait(&mut psg, u32::from(wait));
            }
            0x62 => render_wait(&mut psg, 735),
            0x63 => render_wait(&mut psg, 882),
            0x66 => {
                if loops_remaining > 0
                    && let Some(loop_pos) = header.loop_offset
                {
                    loops_remaining -= 1;
                    pos = loop_pos;
                    continue;
                }
                break;
            }
            0x67 => {
                let blen = read_u32_le(data, pos + 2).ok_or("truncated data block")? as usize;
                pos += 6 + blen;
            }
            0x70..=0x7F => render_wait(&mut psg, u32::from(cmd - 0x70) + 1),
            0x80..=0x8F => render_wait(&mut psg, u32::from(cmd - 0x80)),
            0x30..=0x3F | 0x94 => pos += 1,
            0x40..=0x4E | 0x51..=0x5F | 0xA0..=0xBF => pos += 2,
            0xC0..=0xDF => pos += 3,
            0x90 | 0x91 | 0x95 | 0xE0..=0xFF => pos += 4,
            0x92 => pos += 5,
            0x93 => pos += 10,
            0x68 => pos += 11,
            _ => return Err("unsupported VGM command"),
        }
    }

    if fade_seconds > 0.0 && !frames.is_empty() {
        let fade_frames = (fade_seconds * f64::from(output_rate_hz)).round() as usize;
        let fade_frames = fade_frames.min(frames.len());
        let start = frames.len() - fade_frames;
        for (i, frame) in frames[start..].iter_mut().enumerate() {
            let gain = if fade_frames <= 1 {
                0.0
            } else {
                1.0 - (i as f64) / ((fade_frames - 1) as f64)
            };
            frame[0] = (f64::from(frame[0]) * gain).round() as i16;
            frame[1] = (f64::from(frame[1]) * gain).round() as i16;
        }
    }
    Ok(frames)
}

fn write_wav(path: &str, rate_hz: u32, frames: &[[i16; 2]]) -> io::Result<()> {
    let mut out = BufWriter::new(File::create_new(path)?);
    let data_len = u32::try_from(frames.len() * 4)
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "WAV exceeds 4 GiB"))?;
    out.write_all(b"RIFF")?;
    out.write_all(&(36 + data_len).to_le_bytes())?;
    out.write_all(b"WAVEfmt ")?;
    out.write_all(&16_u32.to_le_bytes())?;
    out.write_all(&1_u16.to_le_bytes())?;
    out.write_all(&2_u16.to_le_bytes())?;
    out.write_all(&rate_hz.to_le_bytes())?;
    out.write_all(&(rate_hz * 4).to_le_bytes())?;
    out.write_all(&4_u16.to_le_bytes())?;
    out.write_all(&16_u16.to_le_bytes())?;
    out.write_all(b"data")?;
    out.write_all(&data_len.to_le_bytes())?;
    for &[left, right] in frames {
        out.write_all(&left.to_le_bytes())?;
        out.write_all(&right.to_le_bytes())?;
    }
    out.flush()
}

fn parse_filter(spec: &str) -> Result<OutputFilter, io::Error> {
    match spec {
        "none" => Ok(OutputFilter::None),
        "dc-block" => Ok(OutputFilter::DcBlock),
        "md1" => Ok(OutputFilter::MegaDriveModel1),
        "md1-va3" => Ok(OutputFilter::MegaDriveModel1Va3),
        "md2" => Ok(OutputFilter::MegaDriveModel2),
        other => {
            if let Some(hz) = other.strip_prefix("lp:")
                && let Ok(cutoff_hz) = hz.parse::<u32>()
            {
                return Ok(OutputFilter::LowPass { cutoff_hz });
            }
            Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid --filter (expected none, dc-block, md1, md1-va3, md2, or lp:<hz>)",
            ))
        }
    }
}

fn usage() -> io::Error {
    io::Error::new(
        io::ErrorKind::InvalidInput,
        "usage: vgm <input.vgm> <output.wav> [--sega|--gg|--ti|--sn76494|--ncr8496] [--bipolar|--unipolar] [--band-limited|--average|--nearest] [--filter none|dc-block|md1|md1-va3|md2|lp:<hz>] [--rate <hz>] [--loops <n>] [--fade <secs>]",
    )
}

fn main() -> io::Result<()> {
    let mut args = std::env::args().skip(1);
    let mut input = None;
    let mut output = None;
    let mut variant = ChipVariant::SegaVdp;
    let mut polarity = OutputPolarity::Bipolar;
    let mut resample_mode = ResampleMode::BandLimited;
    let mut output_filter = OutputFilter::None;
    let mut rate_hz = 48_000u32;
    let mut loops = 1u32;
    let mut fade = 0.0_f64;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--sega" => variant = ChipVariant::SegaVdp,
            "--gg" => variant = ChipVariant::SegaGameGear,
            "--ti" => variant = ChipVariant::TiSn76489,
            "--sn76494" => variant = ChipVariant::TiSn76494,
            "--ncr8496" => variant = ChipVariant::Ncr8496,
            "--bipolar" => polarity = OutputPolarity::Bipolar,
            "--unipolar" => polarity = OutputPolarity::Unipolar,
            "--band-limited" => resample_mode = ResampleMode::BandLimited,
            "--average" => resample_mode = ResampleMode::Average,
            "--nearest" => resample_mode = ResampleMode::Nearest,
            "--filter" => {
                let spec = args.next().ok_or_else(usage)?;
                output_filter = parse_filter(&spec)?;
            }
            "--rate" => {
                rate_hz = args
                    .next()
                    .ok_or_else(usage)?
                    .parse()
                    .map_err(|_| usage())?;
                if rate_hz == 0 {
                    return Err(usage());
                }
            }
            "--loops" => {
                loops = args
                    .next()
                    .ok_or_else(usage)?
                    .parse()
                    .map_err(|_| usage())?;
                if loops == 0 {
                    return Err(usage());
                }
            }
            "--fade" => {
                fade = args
                    .next()
                    .ok_or_else(usage)?
                    .parse()
                    .map_err(|_| usage())?;
                if !fade.is_finite() || fade < 0.0 {
                    return Err(usage());
                }
            }
            _ if input.is_none() => input = Some(arg),
            _ if output.is_none() => output = Some(arg),
            _ => return Err(usage()),
        }
    }

    let (Some(input), Some(output)) = (input, output) else {
        return Err(usage());
    };
    let data = fs::read(&input)?;
    let cfg = RenderConfig {
        variant,
        polarity,
        resample_mode,
        output_filter,
        output_rate_hz: rate_hz,
        loops,
        fade_seconds: fade,
    };
    let frames =
        render_vgm(&data, &cfg).map_err(|msg| io::Error::new(io::ErrorKind::InvalidData, msg))?;
    write_wav(&output, rate_hz, &frames)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn renders_synthetic_game_gear_psg_vgm() {
        let mut vgm = vec![0u8; 0x40];
        vgm[0..4].copy_from_slice(b"Vgm ");
        vgm[0x08..0x0C].copy_from_slice(&0x150u32.to_le_bytes());
        vgm[0x0C..0x10].copy_from_slice(&NTSC_MASTER_CLOCK_HZ.to_le_bytes());
        vgm[0x34..0x38].copy_from_slice(&0x0Cu32.to_le_bytes());
        // Pan tone 0 left only (0x10), set period 254, full volume, wait 1 frame.
        vgm.extend_from_slice(&[0x4F, 0x10, 0x50, 0x8E, 0x50, 0x0F, 0x50, 0x90, 0x62, 0x66]);

        let cfg = RenderConfig {
            variant: ChipVariant::SegaGameGear,
            polarity: OutputPolarity::Bipolar,
            resample_mode: ResampleMode::BandLimited,
            output_filter: OutputFilter::None,
            output_rate_hz: 48_000,
            loops: 1,
            fade_seconds: 0.0,
        };
        let frames = render_vgm(&vgm, &cfg).expect("ok");
        assert!(frames.len() >= 700);
        assert!(frames.iter().any(|&[l, _]| l.abs() > 2000));
        assert!(frames.iter().all(|&[_, r]| r == 0), "panned left only");
    }
}
