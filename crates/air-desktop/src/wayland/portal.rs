//! Seeing the screen on KDE Plasma and GNOME: the xdg-desktop-portal ScreenCast interface and PipeWire.
//!
//! These compositors offer no direct screen capture to a normal program (and rightly so). The portal
//! shows the user a dialog once ("share this screen?"); its answer is remembered in a token kept in the
//! Autumn Air folder, so the next start asks nothing. The picture then comes as a PipeWire stream.
use crate::frames::{CaptureHandle, CaptureShared, EncodeCfg, publish};
use air_core::feed::{Clock, Feed};
use ashpd::desktop::{
    PersistMode,
    screencast::{CursorMode, Screencast, SelectSourcesOptions, SourceType},
};
use pipewire as pw;
use pw::{properties::properties, spa};
use spa::pod::Pod;
use std::os::fd::OwnedFd;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

/// `expect`: the name and the top-left corner of the screen that was meant, to tell the user when the dialog was answered with another one
pub fn start(fps: u32, cfg: EncodeCfg, clock: Clock, feed: Arc<Feed>, token_file: PathBuf, expect: Option<(String, (i32, i32))>) -> CaptureHandle {
    let shared = Arc::new(CaptureShared::default());
    let sh = shared.clone();
    let t = std::thread::Builder::new()
        .name("portal".into())
        .spawn(move || {
            if let Err(e) = run(fps, cfg, clock, feed, token_file, expect, &sh) {
                log::error!("screen capture: {e}");
                *sh.error.lock().unwrap() = e;
            }
        })
        .expect("thread");
    CaptureHandle::new(shared, t)
}

struct Got {
    node: u32,
    fd: OwnedFd,
}

fn run(fps: u32, cfg: EncodeCfg, clock: Clock, feed: Arc<Feed>, token_file: PathBuf, expect: Option<(String, (i32, i32))>, sh: &Arc<CaptureShared>) -> Result<(), String> {
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let token = std::fs::read_to_string(&token_file).ok().map(|t| t.trim().to_string()).filter(|t| !t.is_empty());
    *sh.note.lock().unwrap() = if token.is_some() { "asking the desktop for the screen".into() } else { "waiting for you to allow screen sharing in the system dialog".into() };

    let (got, session, proxy) = rt.block_on(async {
        // A connection of this capture's own: `Screencast::new` keeps one for the whole program, and that one dies with the thread of the first
        // capture. The next capture (Start after Stop, another monitor) then got no answer from the portal, and the agent no picture.
        let bus = ashpd::zbus::Connection::session().await.map_err(|e| format!("no session bus: {e}"))?;
        let proxy = Screencast::with_connection(bus).await.map_err(|e| format!("the screen sharing portal is not available: {e}"))?;
        let session = proxy.create_session(Default::default()).await.map_err(|e| e.to_string())?;
        proxy
            .select_sources(
                &session,
                SelectSourcesOptions::default()
                    .set_cursor_mode(CursorMode::HIDDEN)
                    .set_sources(SourceType::MONITOR)
                    .set_multiple(false)
                    .set_persist_mode(PersistMode::ExplicitlyRevoked)
                    .set_restore_token(token.as_deref()),
            )
            .await
            .map_err(|e| e.to_string())?;
        let started = tokio::time::timeout(Duration::from_secs(300), proxy.start(&session, None, Default::default()));
        let response = started
            .await
            .map_err(|_| "nobody answered the screen sharing dialog in five minutes".to_string())?
            .map_err(|e| e.to_string())?
            .response()
            .map_err(|_| "screen sharing was declined; Autumn Air cannot see the screen without it".to_string())?;
        if let Some(t) = response.restore_token() {
            let _ = std::fs::write(&token_file, t);
        }
        let stream = response.streams().first().ok_or("the desktop shared no screen")?.clone();
        if let (Some(pos), Some(size)) = (stream.position(), stream.size()) {
            log::info!("sharing the screen at {},{} size {}x{}", pos.0, pos.1, size.0, size.1);
            if let Some((name, at)) = &expect {
                if pos != *at {
                    // not fatal (the picture still flows), but the agent would work on one screen and watch another
                    let why = format!("the screen you shared is not {name}: pick {name} in the sharing dialog (delete the saved answer in the state folder to be asked again)");
                    log::warn!("{why}");
                    *sh.error.lock().unwrap() = why;
                }
            }
        }
        let fd = proxy.open_pipe_wire_remote(&session, Default::default()).await.map_err(|e| e.to_string())?;
        Ok::<_, String>((Got { node: stream.pipe_wire_node_id(), fd }, session, proxy))
    })?;
    *sh.note.lock().unwrap() = String::new();
    // before the first picture: the user keeps seeing the companion, the agent does not
    let hidden = rt.block_on(super::kwin::hide());
    if let Err(e) = &hidden {
        log::warn!("the companion stays in the agent's pictures: {e}");
    }

    // PipeWire runs on its own thread; this one keeps the portal session (and its D-Bus connection) alive
    let (sh2, node, fd) = (sh.clone(), got.node, got.fd);
    let pw_thread = std::thread::Builder::new()
        .name("pipewire".into())
        .spawn(move || {
            if let Err(e) = stream(fd, node, fps, cfg, clock, feed, &sh2) {
                log::error!("pipewire: {e}");
                *sh2.error.lock().unwrap() = e;
            }
        })
        .map_err(|e| e.to_string());
    rt.block_on(async {
        while !sh.stop.load(Ordering::Relaxed) && pw_thread.as_ref().is_ok_and(|t| !t.is_finished()) {
            tokio::time::sleep(Duration::from_millis(150)).await;
        }
        let _ = session.close().await;
        drop(proxy);
    });
    let ended = pw_thread.map(|t| {
        let _ = t.join();
    });
    if hidden.is_ok() {
        rt.block_on(super::kwin::show());
    }
    ended
}

struct Fmt {
    info: spa::param::video::VideoInfoRaw,
    last: Instant,
    min_gap: Duration,
}

fn stream(fd: OwnedFd, node: u32, fps: u32, cfg: EncodeCfg, clock: Clock, feed: Arc<Feed>, sh: &Arc<CaptureShared>) -> Result<(), String> {
    pw::init();
    let mainloop = pw::main_loop::MainLoopRc::new(None).map_err(|e| e.to_string())?;
    let context = pw::context::ContextRc::new(&mainloop, None).map_err(|e| e.to_string())?;
    let core = context.connect_fd_rc(fd, None).map_err(|e| format!("cannot reach the screen stream: {e}"))?;
    let stream = pw::stream::StreamBox::new(
        &core,
        "autumn-air",
        properties! { *pw::keys::MEDIA_TYPE => "Video", *pw::keys::MEDIA_CATEGORY => "Capture", *pw::keys::MEDIA_ROLE => "Screen" },
    )
    .map_err(|e| e.to_string())?;
    let data = Fmt { info: Default::default(), last: Instant::now() - Duration::from_secs(5), min_gap: Duration::from_secs_f32(0.9 / fps.max(1) as f32) };
    let sh_p = sh.clone();
    let _listener = stream
        .add_local_listener_with_user_data(data)
        .param_changed(|_, d, id, param| {
            let Some(param) = param else { return };
            if id != spa::param::ParamType::Format.as_raw() {
                return;
            }
            let Ok((mt, st)) = spa::param::format_utils::parse_format(param) else { return };
            if mt != spa::param::format::MediaType::Video || st != spa::param::format::MediaSubtype::Raw {
                return;
            }
            let _ = d.info.parse(param);
            log::info!("screen stream: {:?} {}x{}", d.info.format(), d.info.size().width, d.info.size().height);
        })
        .process(move |stream, d| {
            let Some(mut buffer) = stream.dequeue_buffer() else { return };
            if d.last.elapsed() < d.min_gap {
                return;
            }
            let datas = buffer.datas_mut();
            let Some(first) = datas.first_mut() else { return };
            let stride = first.chunk().stride().max(0) as u32;
            let size = d.info.size();
            let Some(bytes) = first.data() else { return };
            let (w, h) = (size.width, size.height);
            let stride = if stride == 0 { w * 4 } else { stride };
            if w == 0 || h == 0 || bytes.len() < (stride * h) as usize {
                return;
            }
            use spa::param::video::VideoFormat as F;
            let rgb_order = match d.info.format() {
                F::RGBx | F::RGBA => true,
                F::BGRx | F::BGRA => false,
                _ => return,
            };
            d.last = Instant::now();
            publish(&sh_p, &feed, &clock, bytes, w, h, stride, rgb_order, cfg);
        })
        .register()
        .map_err(|e| e.to_string())?;

    let formats = [spa::param::video::VideoFormat::BGRx, spa::param::video::VideoFormat::BGRx, spa::param::video::VideoFormat::BGRA, spa::param::video::VideoFormat::RGBx, spa::param::video::VideoFormat::RGBA];
    let obj = spa::pod::object!(
        spa::utils::SpaTypes::ObjectParamFormat,
        spa::param::ParamType::EnumFormat,
        spa::pod::property!(spa::param::format::FormatProperties::MediaType, Id, spa::param::format::MediaType::Video),
        spa::pod::property!(spa::param::format::FormatProperties::MediaSubtype, Id, spa::param::format::MediaSubtype::Raw),
        spa::pod::property!(spa::param::format::FormatProperties::VideoFormat, Choice, Enum, Id, formats[0], formats[1], formats[2], formats[3], formats[4]),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoSize,
            Choice,
            Range,
            Rectangle,
            spa::utils::Rectangle { width: 1920, height: 1080 },
            spa::utils::Rectangle { width: 1, height: 1 },
            spa::utils::Rectangle { width: 16384, height: 16384 }
        ),
        spa::pod::property!(
            spa::param::format::FormatProperties::VideoFramerate,
            Choice,
            Range,
            Fraction,
            spa::utils::Fraction { num: 30, denom: 1 },
            spa::utils::Fraction { num: 0, denom: 1 },
            spa::utils::Fraction { num: 240, denom: 1 }
        ),
    );
    let values: Vec<u8> = spa::pod::serialize::PodSerializer::serialize(std::io::Cursor::new(Vec::new()), &spa::pod::Value::Object(obj)).map_err(|e| format!("{e:?}"))?.0.into_inner();
    let mut params = [Pod::from_bytes(&values).ok_or("could not build the stream format")?];
    stream
        .connect(spa::utils::Direction::Input, Some(node), pw::stream::StreamFlags::AUTOCONNECT | pw::stream::StreamFlags::MAP_BUFFERS, &mut params)
        .map_err(|e| format!("cannot connect to the screen stream: {e}"))?;

    // stop when asked
    let ml = mainloop.clone();
    let stop = sh.clone();
    let timer = mainloop.loop_().add_timer(move |_| {
        if stop.stop.load(Ordering::Relaxed) {
            ml.quit();
        }
    });
    let _ = timer.update_timer(Some(Duration::from_millis(150)), Some(Duration::from_millis(150)));
    mainloop.run();
    Ok(())
}
