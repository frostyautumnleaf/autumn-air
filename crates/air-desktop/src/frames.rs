//! Raw screen pixels to what the model gets: a downscaled JPEG with sides that are multiples of 32.
use air_core::feed::{Clock, Feed, Frame};
use std::sync::{Arc, Mutex, atomic::AtomicBool};

/// the newest full-size frame, kept for screenshots
#[derive(Default)]
pub struct RawFrame {
    pub w: u32,
    pub h: u32,
    pub stride: u32,
    /// bytes in memory order B, G, R, A (ARGB8888 / XRGB8888 little endian); `rgb_order` when they are R, G, B, A
    pub data: Vec<u8>,
    pub rgb_order: bool,
    pub seq: u64,
    /// when it was taken (the program's clock)
    pub t: f64,
}

#[derive(Default)]
pub struct CaptureShared {
    pub latest: Mutex<RawFrame>,
    pub error: Mutex<String>,
    /// what the capture is waiting for (for example the user's answer to the screen sharing dialog)
    pub note: Mutex<String>,
    pub stop: AtomicBool,
    pub frames: std::sync::atomic::AtomicU64,
    /// when a frame was last turned into a JPEG for the model (the program's clock, as f64 bits)
    pub last_encode: std::sync::atomic::AtomicU64,
}

pub struct CaptureHandle {
    pub shared: Arc<CaptureShared>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl CaptureHandle {
    pub fn new(shared: Arc<CaptureShared>, thread: std::thread::JoinHandle<()>) -> CaptureHandle {
        CaptureHandle { shared, thread: Some(thread) }
    }
    /// From now on this capture publishes nothing more (it ends on its own a moment later; `stop` waits for that).
    pub fn signal_stop(&self) {
        self.shared.stop.store(true, std::sync::atomic::Ordering::Relaxed);
    }
    pub fn stop(&mut self) {
        self.shared.stop.store(true, std::sync::atomic::Ordering::Relaxed);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}
impl Drop for CaptureHandle {
    fn drop(&mut self) {
        self.stop();
    }
}

#[derive(Clone, Copy)]
pub struct EncodeCfg {
    pub max_side: u32,
    pub quality: u8,
    /// the settings' video token budget (0 = automatic) and frame rate: they say how many frames can be used
    pub token_budget: u32,
    /// how the model reads frames (Qwen: video; Gemma 4 and Muse-Glimmer: each frame a picture): fewer frames are useful for a picture reader
    pub reader: air_core::agent::Reader,
    /// screenshots, not video: a step uses only the newest frame (it has the same size as in a video, see `target_size_for`)
    pub shots: bool,
    pub fps: u32,
    /// make the frames on the graphics card (the CPU does it when there is none)
    pub gpu: bool,
}

/// The size the model sees for a screen. `max_side` 0 (or more than the screen has) is the screen's own size;
/// a smaller one scales the screen down with both sides a multiple of 32.
pub fn target_size(w: u32, h: u32, max_side: u32) -> (u32, u32) {
    target_size_for(w, h, max_side, false, air_core::agent::Reader::Video)
}

/// The size a frame is made at, for a video and for screenshots: the screen's own, unless the setting names a longest side. Only Muse-Glimmer's screenshots
/// are always made smaller (`agent::shot_size`): it cannot read more than 1024 cells of a picture.
pub fn target_size_for(w: u32, h: u32, max_side: u32, shots: bool, reader: air_core::agent::Reader) -> (u32, u32) {
    if shots && reader == air_core::agent::Reader::Muse {
        return air_core::agent::shot_size(w, h, reader.cell());
    }
    if max_side == 0 || max_side >= w.max(h) {
        return (w, h);
    }
    let k = max_side as f32 / w.max(h) as f32;
    let r = |v: f32| (((v * k) / 32.0).round() as u32).max(1) * 32;
    (r(w as f32), r(h as f32))
}

/// The same frame made on the CPU (the fallback of the GPU path).
pub fn encode_cpu(src: &[u8], w: u32, h: u32, stride: u32, rgb_order: bool, cfg: EncodeCfg) -> Option<(Vec<u8>, u32, u32)> {
    let (tw, th) = target_size_for(w, h, cfg.max_side, cfg.shots, cfg.reader);
    let mut rgb = vec![0u8; (tw * th * 3) as usize];
    let (sx, sy) = (w as f32 / tw as f32, h as f32 / th as f32);
    // a few evenly spread samples in each source block
    let nx = (sx.ceil() as u32).clamp(1, 4);
    let ny = (sy.ceil() as u32).clamp(1, 4);
    let (ri, bi) = if rgb_order { (0, 2) } else { (2, 0) };
    for y in 0..th {
        for x in 0..tw {
            let (mut r, mut g, mut b) = (0u32, 0u32, 0u32);
            for j in 0..ny {
                let py = (((y as f32 + (j as f32 + 0.5) / ny as f32) * sy) as u32).min(h - 1);
                for i in 0..nx {
                    let px = (((x as f32 + (i as f32 + 0.5) / nx as f32) * sx) as u32).min(w - 1);
                    let o = (py * stride + px * 4) as usize;
                    r += src[o + ri] as u32;
                    g += src[o + 1] as u32;
                    b += src[o + bi] as u32;
                }
            }
            let n = nx * ny;
            let o = ((y * tw + x) * 3) as usize;
            rgb[o] = (r / n) as u8;
            rgb[o + 1] = (g / n) as u8;
            rgb[o + 2] = (b / n) as u8;
        }
    }
    let mut out = Vec::with_capacity(32 * 1024);
    let enc = jpeg_encoder::Encoder::new(&mut out, cfg.quality);
    enc.encode(&rgb, tw as u16, th as u16, jpeg_encoder::ColorType::Rgb).ok()?;
    Some((out, tw, th))
}

/// Where the frames are made: the graphics card, once it has been found and works, else the CPU.
enum Slot {
    Untried,
    #[cfg(feature = "gpu")]
    Ready(Box<crate::gpujpeg::GpuJpeg>, u32),
    Off(String),
}
static GPU: Mutex<Slot> = Mutex::new(Slot::Untried);

/// "GPU: <card>" or "CPU: <why>" once a frame has been made (what the status line and the log say); empty before that.
pub fn video_path() -> String {
    match &*GPU.lock().unwrap() {
        Slot::Untried => String::new(),
        #[cfg(feature = "gpu")]
        Slot::Ready(g, _) => format!("GPU: {}", g.name),
        Slot::Off(why) => format!("CPU: {why}"),
    }
}

/// One frame for the model: made on the GPU when that is on and works (the first frame finds the card), else on the CPU.
pub fn encode(src: &[u8], w: u32, h: u32, stride: u32, rgb_order: bool, cfg: EncodeCfg) -> Option<(Vec<u8>, u32, u32)> {
    #[cfg(feature = "gpu")]
    if cfg.gpu {
        let mut slot = GPU.lock().unwrap();
        if let Slot::Untried = &*slot {
            *slot = match crate::gpujpeg::GpuJpeg::new() {
                Ok(g) => {
                    log::info!("video frames are made on the GPU: {}", g.name);
                    Slot::Ready(Box::new(g), 0)
                }
                Err(e) => {
                    log::warn!("video frames are made on the CPU: {e}");
                    Slot::Off(e)
                }
            };
        }
        if let Slot::Ready(g, fails) = &mut *slot {
            let (tw, th) = target_size_for(w, h, cfg.max_side, cfg.shots, cfg.reader);
            match g.encode(src, w, h, stride, rgb_order, tw, th, cfg.quality) {
                Ok(jpeg) => {
                    *fails = 0;
                    return Some((jpeg, tw, th));
                }
                Err(e) => {
                    // this frame goes the CPU way; a card that keeps failing is given up
                    *fails += 1;
                    log::warn!("a video frame could not be made on the GPU ({e})");
                    if *fails >= 5 {
                        *slot = Slot::Off(e);
                    }
                }
            }
        }
    }
    encode_cpu(src, w, h, stride, rgb_order, cfg)
}

/// Store one captured frame: the full-size copy for screenshots and the model's JPEG in the feed.
pub fn publish(shared: &CaptureShared, feed: &Feed, clock: &Clock, src: &[u8], w: u32, h: u32, stride: u32, rgb_order: bool, cfg: EncodeCfg) {
    let t = clock.now();
    // a capture that was told to stop (another screen is watched now) must not add to the video
    if shared.stop.load(std::sync::atomic::Ordering::Relaxed) {
        return;
    }
    // the full-size copy is only for screenshots: a few a second are plenty
    let keep = {
        let l = shared.latest.lock().unwrap();
        l.seq == 0 || t - l.t > 0.15 || l.w != w || l.h != h
    };
    if keep {
        let mut l = shared.latest.lock().unwrap();
        l.t = t;
        l.w = w;
        l.h = h;
        l.stride = stride;
        l.rgb_order = rgb_order;
        l.data.clear();
        l.data.extend_from_slice(&src[..(stride * h) as usize]);
        l.seq += 1;
    }
    // A step can take at most `video_budget` tokens of frames, however many arrive; at a big screen size that is
    // a dozen frames every few seconds. Turning every one of 24 frames a second into a JPEG would cost a
    // core for pictures nobody reads, so only as many are made as a step can use.
    let (tw0, th0) = target_size_for(w, h, cfg.max_side, cfg.shots, cfg.reader);
    let usable = air_core::agent::video_budget_for(cfg.reader, cfg.token_budget, tw0, th0) / air_core::agent::group_tokens_for(cfg.reader, tw0, th0).max(1) * 2;
    // a screenshot step uses the newest frame only: a couple a second keep it fresh
    let want_fps = if cfg.shots { SHOT_RATE.min(cfg.fps.max(1) as f32) } else { encode_rate(usable, cfg.fps) };
    let last = f64::from_bits(shared.last_encode.load(std::sync::atomic::Ordering::Relaxed));
    if t - last < 0.9 / want_fps as f64 {
        return;
    }
    shared.last_encode.store(t.to_bits(), std::sync::atomic::Ordering::Relaxed);
    if let Some((jpeg, tw, th)) = encode(src, w, h, stride, rgb_order, cfg) {
        feed.push(Frame { t, w: tw, h: th, jpeg });
        shared.frames.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }
}

/// frames a second made while the model is sent screenshots
const SHOT_RATE: f32 = 2.0;

/// frames a second worth turning into JPEGs: what a step can use, at least 4 and at most the setting (a setting below 4 is the ceiling:
/// `clamp` panics when its minimum is above its maximum)
fn encode_rate(usable_frames: u32, fps_setting: u32) -> f32 {
    let top = fps_setting.max(1) as f32;
    (usable_frames as f32 / 2.0).clamp(4.0f32.min(top), top)
}

#[cfg(test)]
mod size_tests {
    use super::target_size_for;
    use air_core::agent::Reader;

    #[test]
    fn a_screenshot_has_the_size_of_the_screen() {
        for reader in [Reader::Video, Reader::Gemma] {
            for (w, h) in [(1920, 1080), (1280, 720), (1366, 768), (2560, 1440), (3840, 2160)] {
                assert_eq!(target_size_for(w, h, 0, true, reader), (w, h));
                assert_eq!(target_size_for(w, h, 0, false, reader), (w, h));
            }
        }
        assert_eq!(target_size_for(1920, 1080, 960, true, Reader::Video), (960, 544), "the setting still makes it smaller");
        assert_eq!(target_size_for(1920, 1080, 0, true, Reader::Muse), (1008, 560));
    }
}

#[cfg(test)]
mod rate_tests {
    use super::encode_rate;

    #[test]
    fn a_low_fps_setting_does_not_panic() {
        for fps in [1, 2, 3, 4, 5, 24, 60] {
            for usable in [0, 2, 4, 12, 100] {
                let r = encode_rate(usable, fps);
                assert!(r <= fps as f32 && r >= 1.0f32.min(fps as f32), "{usable} frames, {fps} fps -> {r}");
            }
        }
        assert_eq!(encode_rate(4, 2), 2.0);
        assert_eq!(encode_rate(4, 24), 4.0);
        assert_eq!(encode_rate(30, 24), 15.0);
    }
}

/// Save a rectangle (pixels of the full-size frame) as a PNG.
pub fn save_crop(raw: &RawFrame, x: u32, y: u32, w: u32, h: u32, path: &std::path::Path) -> Result<(), String> {
    if raw.w == 0 || raw.data.is_empty() {
        return Err("no screen picture has been captured yet".into());
    }
    let (x, y) = (x.min(raw.w - 1), y.min(raw.h - 1));
    let (w, h) = (w.min(raw.w - x).max(1), h.min(raw.h - y).max(1));
    let mut pm = resvg::tiny_skia::Pixmap::new(w, h).ok_or("empty rectangle")?;
    let (ri, bi) = if raw.rgb_order { (0, 2) } else { (2, 0) };
    for row in 0..h {
        for col in 0..w {
            let o = ((y + row) * raw.stride + (x + col) * 4) as usize;
            let d = ((row * w + col) * 4) as usize;
            let dst = pm.data_mut();
            dst[d] = raw.data[o + ri];
            dst[d + 1] = raw.data[o + 1];
            dst[d + 2] = raw.data[o + bi];
            dst[d + 3] = 255;
        }
    }
    pm.save_png(path).map_err(|e| e.to_string())
}
