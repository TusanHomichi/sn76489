//! Measure native, batch, and 48 kHz resampled SN76489 PSG throughput.

use sn76489::{ChipVariant, OutputFilter, ResampleMode, STATE_SIZE, Sn76489};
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

fn bench_render(mut psg: Sn76489, seconds: u32, writes_60hz: bool) -> (f64, f64) {
    let mut buf = vec![[0.0_f32; 2]; if writes_60hz { 800 } else { 1024 }];
    let total = 48_000 * (seconds as usize);
    let start = Instant::now();
    let mut done = 0;
    let mut facc = 0.0_f64;
    let mut tick = 0u32;
    while done < total {
        let n = (total - done).min(buf.len());
        if writes_60hz {
            let p = 100 + ((tick * 17) & 0xFF) as u16;
            psg.write(0x80 | (p & 0x0F) as u8);
            psg.write((p >> 4) as u8);
            tick += 1;
        }
        psg.render_stereo_f32(48_000, &mut buf[..n]);
        facc += f64::from(buf[n - 1][0]);
        done += n;
    }
    (f64::from(seconds) / start.elapsed().as_secs_f64(), facc)
}

fn main() {
    let seconds = 5u32;

    let mut native = busy_psg(ResampleMode::BandLimited);
    let ticks = (native.native_sample_rate_hz() * f64::from(seconds)) as usize;
    let start = Instant::now();
    let mut acc = 0i64;
    for _ in 0..ticks {
        let [l, r] = native.clock_native_sample();
        acc = acc.wrapping_add(i64::from(l)).wrapping_add(i64::from(r));
    }
    let native_x = f64::from(seconds) / start.elapsed().as_secs_f64();

    let mut batch = busy_psg(ResampleMode::BandLimited);
    let mut batch_buf = vec![[0i32; 2]; 4096];
    let start = Instant::now();
    let mut rem = ticks;
    while rem > 0 {
        let n = rem.min(batch_buf.len());
        batch.clock_native_samples(&mut batch_buf[..n]);
        acc = acc.wrapping_add(i64::from(batch_buf[n - 1][0]));
        rem -= n;
    }
    let batch_x = f64::from(seconds) / start.elapsed().as_secs_f64();

    let (blep_x, f1) = bench_render(busy_psg(ResampleMode::BandLimited), seconds, false);
    let (avg_x, f2) = bench_render(busy_psg(ResampleMode::Average), seconds, false);
    let (filt_x, f3) = bench_render(
        busy_psg(ResampleMode::BandLimited).with_output_filter(OutputFilter::MegaDriveModel1),
        seconds,
        true,
    );

    black_box((acc, f1 + f2 + f3));
    println!(
        "sn76489 efficiency: size_of::<Sn76489>() = {} bytes, STATE_SIZE = {} bytes",
        core::mem::size_of::<Sn76489>(),
        STATE_SIZE
    );
    println!("sn76489 throughput ({seconds}s busy 4-channel patch):");
    println!("  clock_native_sample (~223.7kHz):             {native_x:7.1}x realtime");
    println!("  clock_native_samples (run-length batch):     {batch_x:7.1}x realtime");
    println!("  render_stereo_f32 BandLimited (BLEP) 48k:    {blep_x:7.1}x realtime");
    println!("  render_stereo_f32 Average 48k:               {avg_x:7.1}x realtime");
    println!("  render_stereo_f32 BLEP+MD1 48k (60Hz wr):    {filt_x:7.1}x realtime");
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn busy_psg_renders_finite_audio() {
        let mut psg = busy_psg(ResampleMode::BandLimited);
        let mut buf = [[0.0_f32; 2]; 256];
        psg.render_stereo_f32(48_000, &mut buf);
        assert!(buf.iter().all(|[l, r]| l.is_finite() && r.is_finite()));
        assert!(buf.iter().any(|[l, _]| l.abs() > 0.05));
    }
}
