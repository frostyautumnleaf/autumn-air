//! Makes the model's JPEG of a raw frame on the GPU and on the CPU, and times both.
//!   framecheck FRAME.bgra WIDTH HEIGHT OUTDIR [MAX_SIDE]
//! (FRAME.bgra: `ffmpeg -i shot.png -pix_fmt bgra -f rawvideo FRAME.bgra`)
use air_desktop::frames::{EncodeCfg, encode, encode_cpu, video_path};
use std::time::Instant;

fn main() {
    let a: Vec<String> = std::env::args().collect();
    if a.len() < 5 {
        eprintln!("usage: framecheck FRAME.bgra WIDTH HEIGHT OUTDIR [MAX_SIDE]");
        std::process::exit(2);
    }
    let data = std::fs::read(&a[1]).expect("frame");
    let (w, h): (u32, u32) = (a[2].parse().unwrap(), a[3].parse().unwrap());
    let max_side: u32 = a.get(5).map(|s| s.parse().unwrap()).unwrap_or(0);
    let cfg = EncodeCfg { max_side, quality: 70, token_budget: 0, reader: air_core::agent::Reader::Video, shots: false, fps: 24, gpu: true };
    assert!(data.len() >= (w * h * 4) as usize, "frame is smaller than WIDTH x HEIGHT x 4");
    std::fs::create_dir_all(&a[4]).unwrap();
    for (name, f) in [("gpu", true), ("cpu", false)] {
        let c = EncodeCfg { gpu: f, ..cfg };
        let (jpeg, tw, th) = if f { encode(&data, w, h, w * 4, false, c) } else { encode_cpu(&data, w, h, w * 4, false, c) }.expect("no frame");
        std::fs::write(format!("{}/{name}.jpg", a[4]), &jpeg).unwrap();
        // warm up, then time 30 frames
        let t0 = Instant::now();
        let n = 30;
        for _ in 0..n {
            let _ = if f { encode(&data, w, h, w * 4, false, c) } else { encode_cpu(&data, w, h, w * 4, false, c) };
        }
        let ms = t0.elapsed().as_secs_f64() * 1000.0 / n as f64;
        println!("{name}: {tw}x{th}, {} bytes, {ms:.2} ms a frame   [{}]", jpeg.len(), video_path());
    }
}
