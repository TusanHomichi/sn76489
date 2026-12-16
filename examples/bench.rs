//! Measure native and 48 kHz resampled SN76489 PSG throughput.

use sn76489::{ChipVariant, OutputFilter, ResampleMode, Sn76489};
use std::hint::black_box;
use std::time::Instant;

fn busy_psg(mode: ResampleMode) -> Sn76489 {
    let mut psg = Sn76489::new(ChipVariant::SegaGameGear).with_resample_mode(mode);
    psg.write_stereo(0xE7);
    for (ch, period) in [(0u8, 127u16), (1, 190), (2, 254)] {
        psg.write(0x80 | (ch << 5) | (period & 0x0F) as u8);
        psg.write((period >> 4) as u8);
        psg.write(0x90 | (ch << 5) | 1);
    }
    psg.write(0xE7);
    psg.write(0xF2);
    psg
}

fn main() {
    let seconds = 5u32;

    let mut native = busy_psg(ResampleMode::Average);
    let ticks = (native.native_sample_rate_hz() * f64::from(seconds)) as usize;
    let start = Instant::now();
    let mut acc = 0i64;
    for _ in 0..ticks {
        let [l, r] = native.clock_native_sample();
        acc = acc.wrapping_add(i64::from(l)).wrapping_add(i64::from(r));
    }
    let native_x = f64::from(seconds) / start.elapsed().as_secs_f64();

    let mut avg = busy_psg(ResampleMode::Average);
    let mut buf = vec![[0.0_f32; 2]; 1024];
    let total = 48_000 * (seconds as usize);
    let start = Instant::now();
    let mut done = 0;
    let mut facc = 0.0_f64;
    while done < total {
        let n = (total - done).min(buf.len());
        avg.render_stereo_f32(48_000, &mut buf[..n]);
        facc += f64::from(buf[n - 1][0]);
        done += n;
    }
    let avg_x = f64::from(seconds) / start.elapsed().as_secs_f64();

    let mut filtered =
        busy_psg(ResampleMode::Average).with_output_filter(OutputFilter::MegaDriveModel1);
    let mut buf60 = vec![[0.0_f32; 2]; 800];
    let start = Instant::now();
    let mut done = 0;
    let mut tick = 0u32;
    while done < total {
        let n = (total - done).min(buf60.len());
        let p = 100 + ((tick * 17) & 0xFF) as u16;
        filtered.write(0x80 | (p & 0x0F) as u8);
        filtered.write((p >> 4) as u8);
        filtered.render_stereo_f32(48_000, &mut buf60[..n]);
        facc += f64::from(buf60[n - 1][0]);
        done += n;
        tick += 1;
    }
    let filt_x = f64::from(seconds) / start.elapsed().as_secs_f64();

    black_box((acc, facc));
    println!("sn76489 throughput ({seconds}s busy 4-channel patch):");
    println!("  clock_native_sample (~223.7kHz):            {native_x:6.1}x realtime");
    println!("  render_stereo_f32 Average 48k:              {avg_x:6.1}x realtime");
    println!("  render_stereo_f32 Average+MD1 48k (60Hz wr):{filt_x:6.1}x realtime");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_psg_renders_finite_audio() {
        let mut psg = busy_psg(ResampleMode::Average);
        let mut buf = [[0.0_f32; 2]; 256];
        psg.render_stereo_f32(48_000, &mut buf);
        assert!(buf.iter().all(|[l, r]| l.is_finite() && r.is_finite()));
        assert!(buf.iter().any(|[l, _]| l.abs() > 0.05));
    }
}
