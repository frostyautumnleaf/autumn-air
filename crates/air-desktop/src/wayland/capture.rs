//! Watching the screen through zwlr_screencopy_v1 (sway, Hyprland, labwc and other wlroots compositors).
//! KDE and GNOME offer screen sharing only through their portal; see the docs.
use crate::frames::{CaptureHandle, CaptureShared, EncodeCfg, publish};
use air_core::feed::{Clock, Feed};
use std::os::fd::AsFd;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum,
    globals::{GlobalListContents, registry_queue_init},
    protocol::{wl_buffer, wl_output, wl_registry, wl_shm, wl_shm_pool},
};
use wayland_protocols_wlr::screencopy::v1::client::{
    zwlr_screencopy_frame_v1::{self, ZwlrScreencopyFrameV1},
    zwlr_screencopy_manager_v1::ZwlrScreencopyManagerV1,
};

#[derive(Default)]
struct St {
    outputs: Vec<(wl_output::WlOutput, String)>,
    info: Option<(wl_shm::Format, u32, u32, u32)>,
    buffer_done: bool,
    ready: bool,
    failed: bool,
    flags: u32,
}

impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for St {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_output::WlOutput, ()> for St {
    fn event(s: &mut Self, o: &wl_output::WlOutput, e: wl_output::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        if let wl_output::Event::Name { name } = e {
            if let Some(x) = s.outputs.iter_mut().find(|(oo, _)| oo == o) {
                x.1 = name;
            }
        }
    }
}
macro_rules! nop {
    ($($t:ty),*) => { $(impl Dispatch<$t, ()> for St {
        fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    })* };
}
nop!(wl_shm::WlShm, wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, ZwlrScreencopyManagerV1);
impl Dispatch<ZwlrScreencopyFrameV1, ()> for St {
    fn event(s: &mut Self, _: &ZwlrScreencopyFrameV1, e: zwlr_screencopy_frame_v1::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {
        use zwlr_screencopy_frame_v1::Event as E;
        match e {
            E::Buffer { format, width, height, stride } => {
                if let WEnum::Value(f) = format {
                    if s.info.is_none() {
                        s.info = Some((f, width, height, stride));
                    }
                }
            }
            E::Flags { flags } => s.flags = flags.into(),
            E::BufferDone => s.buffer_done = true,
            E::Ready { .. } => s.ready = true,
            E::Failed => s.failed = true,
            _ => {}
        }
    }
}

pub fn start(monitor: String, fps: u32, cfg: EncodeCfg, clock: Clock, feed: Arc<Feed>) -> CaptureHandle {
    let shared = Arc::new(CaptureShared::default());
    let sh = shared.clone();
    let t = std::thread::Builder::new()
        .name("capture".into())
        .spawn(move || {
            if let Err(e) = run(&monitor, fps, cfg, &clock, &feed, &sh) {
                log::error!("capture: {e}");
                *sh.error.lock().unwrap() = e;
            }
        })
        .expect("thread");
    CaptureHandle::new(shared, t)
}

/// does this compositor offer the protocol?
pub fn available() -> bool {
    let Ok(conn) = Connection::connect_to_env() else { return false };
    let Ok((g, _q)) = registry_queue_init::<St>(&conn) else { return false };
    g.contents().with_list(|l| l.iter().any(|x| x.interface == "zwlr_screencopy_manager_v1"))
}

fn run(monitor: &str, fps: u32, cfg: EncodeCfg, clock: &Clock, feed: &Feed, sh: &CaptureShared) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| e.to_string())?;
    let (globals, mut queue) = registry_queue_init::<St>(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let mgr: ZwlrScreencopyManagerV1 = globals.bind(&qh, 1..=3, ()).map_err(|_| "this compositor has no zwlr_screencopy_manager_v1 (KDE and GNOME need the screen-sharing portal)".to_string())?;
    let shm: wl_shm::WlShm = globals.bind(&qh, 1..=1, ()).map_err(|e| e.to_string())?;
    let mut st = St::default();
    for g in globals.contents().clone_list() {
        if g.interface == "wl_output" {
            let o: wl_output::WlOutput = globals.registry().bind(g.name, g.version.min(4), &qh, ());
            st.outputs.push((o, String::new()));
        }
    }
    queue.roundtrip(&mut st).map_err(|e| e.to_string())?;
    let output = st.outputs.iter().find(|(_, n)| monitor.is_empty() || n == monitor).or(st.outputs.first()).map(|(o, _)| o.clone()).ok_or("no output")?;
    let period = Duration::from_secs_f32(1.0 / fps.max(1) as f32);
    let mut pool: Option<(wl_shm_pool::WlShmPool, wl_buffer::WlBuffer, memmap2::MmapMut, (u32, u32, u32, wl_shm::Format))> = None;
    let mut fails = 0;
    let mut wide: Vec<u8> = vec![];
    while !sh.stop.load(Ordering::Relaxed) {
        let t0 = Instant::now();
        st.info = None;
        st.buffer_done = false;
        st.ready = false;
        st.failed = false;
        let frame = mgr.capture_output(1, &output, &qh, ());
        let mut copied = false;
        while !st.ready && !st.failed {
            queue.blocking_dispatch(&mut st).map_err(|e| e.to_string())?;
            if !copied && st.info.is_some() && (st.buffer_done || mgr.version() < 3) {
                let (fmt, w, h, stride) = st.info.unwrap();
                let key = (w, h, stride, fmt);
                if pool.as_ref().map(|p| p.3) != Some(key) {
                    let size = (stride * h) as usize;
                    let fd = rustix::fs::memfd_create("autumn-air-capture", rustix::fs::MemfdFlags::CLOEXEC).map_err(|e| e.to_string())?;
                    let file = std::fs::File::from(fd);
                    file.set_len(size as u64).map_err(|e| e.to_string())?;
                    let map = unsafe { memmap2::MmapMut::map_mut(&file) }.map_err(|e| e.to_string())?;
                    let p = shm.create_pool(file.as_fd(), size as i32, &qh, ());
                    let b = p.create_buffer(0, w as i32, h as i32, stride as i32, fmt, &qh, ());
                    pool = Some((p, b, map, key));
                }
                frame.copy(&pool.as_ref().unwrap().1);
                copied = true;
            }
        }
        frame.destroy();
        if st.failed {
            fails += 1;
            if fails > 50 {
                return Err("the compositor keeps refusing the screen capture".into());
            }
            std::thread::sleep(Duration::from_millis(100));
            continue;
        }
        fails = 0;
        let (w, h, stride, fmt) = pool.as_ref().map(|p| p.3).unwrap();
        let map = &pool.as_ref().unwrap().2;
        match fmt {
            wl_shm::Format::Argb8888 | wl_shm::Format::Xrgb8888 => publish(sh, feed, clock, map, w, h, stride, false, cfg),
            wl_shm::Format::Xbgr8888 | wl_shm::Format::Abgr8888 => publish(sh, feed, clock, map, w, h, stride, true, cfg),
            // 24 bits a pixel (some compositors capture that way): widen to four bytes, the rest of the program reads those
            wl_shm::Format::Bgr888 | wl_shm::Format::Rgb888 => {
                wide.resize((w * h * 4) as usize, 255);
                for y in 0..h as usize {
                    let src = &map[y * stride as usize..y * stride as usize + w as usize * 3];
                    let dst = &mut wide[y * w as usize * 4..(y + 1) * w as usize * 4];
                    for (s, d) in src.chunks_exact(3).zip(dst.chunks_exact_mut(4)) {
                        d[0] = s[0];
                        d[1] = s[1];
                        d[2] = s[2];
                    }
                }
                // the DRM name lists the high byte first: Bgr888 is red, green, blue in memory
                publish(sh, feed, clock, &wide, w, h, w * 4, fmt == wl_shm::Format::Bgr888, cfg);
            }
            other => return Err(format!("the compositor captures in the format {other:?}, which is not supported yet")),
        }
        if let Some(rest) = period.checked_sub(t0.elapsed()) {
            std::thread::sleep(rest);
        }
    }
    Ok(())
}
