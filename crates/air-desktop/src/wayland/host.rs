//! The Wayland host of Autumn Air: two layer-shell surfaces on the agent's monitor.
//!
//!   stage  full-screen, above everything, empty input region (every click falls through to the real
//!          windows): the agent's cursor and trail, drawings, text and the screenshot rectangle
//!   ui     the companion and its menus, a small window the user can click
//!
//! The host only knows surfaces, buffers and input. What is drawn and what the clicks mean is the
//! `Frontend`'s business.
use air_stage::render::{IRect, merge_rects};
use air_stage::ui::{Key, UiInput};
use resvg::tiny_skia::Pixmap;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    reexports::{calloop::EventLoop, calloop_wayland_source::WaylandSource},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        keyboard::{KeyEvent, KeyboardHandler, Keysym, Modifiers, RawModifiers},
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
    },
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
    shm::{Shm, ShmHandler, slot::{Buffer, SlotPool}},
};
use std::time::{Duration, Instant};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_keyboard, wl_output, wl_pointer, wl_seat, wl_shm, wl_surface},
};

pub struct UiLayout {
    pub size: (u32, u32),
    /// top-left corner on the monitor, logical pixels
    pub pos: (f32, f32),
    pub keyboard: bool,
    /// clicks go to what is behind the companion: the agent, whose pictures do not show the companion, is about to click there
    pub click_through: bool,
}

pub struct Tick {
    pub stage_damage: Vec<IRect>,
    pub ui: UiLayout,
    pub quit: bool,
    /// Move the overlay and the companion to this monitor (by name). The host answers with `output` for the new one
    /// (or `switch_failed`); the rest of this tick is ignored.
    pub switch: Option<String>,
}

pub trait Frontend {
    /// the monitor the agent works on (once, before the first tick)
    /// `layout`: (x, y, w, h) of all monitors together, the coordinate space of input injection
    fn output(&mut self, name: &str, origin: (f32, f32), size: (f32, f32), scale: i32, all: &[String], layout: (f32, f32, f32, f32));
    /// the monitor named in `Tick::switch` cannot be used
    fn switch_failed(&mut self, _why: &str) {}
    fn tick(&mut self, dt: f32) -> Tick;
    /// draw `rect` (logical pixels) of the stage at `scale` into `out`
    fn stage_render(&mut self, rect: IRect, scale: f32, out: &mut Pixmap);
    /// draw the companion window (the size of the layout of the last tick, times `scale`)
    fn ui_render(&mut self, dt: f32, input: &UiInput, scale: f32) -> Pixmap;
}

struct Slot {
    buf: Buffer,
    stale: Vec<IRect>,
}

struct Surf {
    layer: LayerSurface,
    pool: SlotPool,
    bufs: Vec<Slot>,
    dims: (i32, i32),
    /// logical size the compositor confirmed
    size: (u32, u32),
    configured: bool,
}

impl Surf {
    fn full(&self) -> IRect {
        IRect::new(0, 0, self.dims.0, self.dims.1)
    }

    /// Present: draw `dirty` (physical pixels) and whatever the chosen buffer missed. False when every buffer is busy.
    fn present(&mut self, shm: &Shm, scale: i32, dirty: &[IRect], paint: &mut dyn FnMut(IRect, &mut Pixmap)) -> bool {
        let dims = (self.size.0 as i32 * scale, self.size.1 as i32 * scale);
        if dims.0 <= 0 || dims.1 <= 0 {
            return false;
        }
        if dims != self.dims {
            self.bufs.clear();
            self.dims = dims;
            match SlotPool::new((dims.0 * dims.1 * 4 * 3) as usize, shm) {
                Ok(p) => self.pool = p,
                Err(_) => return false,
            }
        }
        let full = self.full();
        let mut pick = None;
        for (i, b) in self.bufs.iter().enumerate() {
            if b.buf.canvas(&mut self.pool).is_some() {
                pick = Some(i);
                break;
            }
        }
        if pick.is_none() && self.bufs.len() < 3 {
            if let Ok((buf, _)) = self.pool.create_buffer(dims.0, dims.1, dims.0 * 4, wl_shm::Format::Argb8888) {
                self.bufs.push(Slot { buf, stale: vec![full] });
                pick = Some(self.bufs.len() - 1);
            }
        }
        let Some(i) = pick else { return false };
        let mut regions: Vec<IRect> = dirty.to_vec();
        regions.append(&mut self.bufs[i].stale);
        for (j, b) in self.bufs.iter_mut().enumerate() {
            if j != i {
                b.stale.extend_from_slice(dirty);
            }
        }
        let regions = merge_rects(regions.into_iter().filter_map(|r| r.intersect(&full)).collect());
        let surface = self.layer.wl_surface().clone();
        let slot = &self.bufs[i];
        let Some(canvas) = slot.buf.canvas(&mut self.pool) else { return false };
        for r in &regions {
            let mut pm = Pixmap::new(r.w as u32, r.h as u32).unwrap();
            paint(*r, &mut pm);
            let src = pm.data();
            for row in 0..r.h as usize {
                let s = &src[row * r.w as usize * 4..][..r.w as usize * 4];
                let o = ((r.y as usize + row) * dims.0 as usize + r.x as usize) * 4;
                let d = &mut canvas[o..o + r.w as usize * 4];
                for (sp, dp) in s.chunks_exact(4).zip(d.chunks_exact_mut(4)) {
                    dp[0] = sp[2];
                    dp[1] = sp[1];
                    dp[2] = sp[0];
                    dp[3] = sp[3];
                }
            }
            surface.damage_buffer(r.x, r.y, r.w, r.h);
        }
        let _ = slot.buf.attach_to(&surface);
        self.layer.commit();
        true
    }
}

struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    seat_state: SeatState,
    shm: Shm,
    compositor: CompositorState,
    layer_shell: LayerShell,
    qh: QueueHandle<App>,
    /// the monitor the surfaces are on
    output: Option<wl_output::WlOutput>,
    /// the stage was drawn on while it had no size yet: paint all of it as soon as it has
    stage_lost: bool,
    front: Box<dyn Frontend>,
    stage: Option<Surf>,
    ui: Option<Surf>,
    scale: i32,
    out_size: (f32, f32),
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    input: UiInput,
    layout_applied: Option<(u32, u32, i32, i32, bool, bool)>,
    desired_ui: (u32, u32),
    last: Instant,
    ui_accum: f32,
    quit: bool,
}

/// Run until the frontend quits. `monitor` is the output's name ("" = the first one).
pub fn run(front: Box<dyn Frontend>, monitor: &str) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland session: {e}"))?;
    let (globals, queue) = registry_queue_init(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| format!("this compositor has no zwlr_layer_shell_v1: Autumn Air cannot float above the desktop here ({e})"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;
    let mut event_loop: EventLoop<App> = EventLoop::try_new().map_err(|e| e.to_string())?;
    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        seat_state: SeatState::new(&globals, &qh),
        shm,
        compositor,
        layer_shell,
        qh: qh.clone(),
        output: None,
        stage_lost: false,
        front,
        stage: None,
        ui: None,
        scale: 1,
        out_size: (0.0, 0.0),
        pointer: None,
        keyboard: None,
        input: UiInput::default(),
        layout_applied: None,
        desired_ui: (0, 0),
        last: Instant::now(),
        ui_accum: 0.0,
        quit: false,
    };
    let mut queue = queue;
    queue.roundtrip(&mut app).map_err(|e| e.to_string())?;
    queue.roundtrip(&mut app).map_err(|e| e.to_string())?;

    app.bind_output(monitor, false)?;

    WaylandSource::new(conn.clone(), queue).insert(event_loop.handle()).map_err(|e| e.to_string())?;
    while !app.quit {
        event_loop.dispatch(Some(Duration::from_millis(8)), &mut app).map_err(|e| format!("event loop: {e}"))?;
        app.frame(&qh);
    }
    Ok(())
}

impl App {
    /// Put the overlay on the monitor called `want` ("" = the leftmost; when it is not found: the leftmost, unless
    /// `strict`). The old surfaces are destroyed, new ones made, and the frontend is told about the monitor.
    fn bind_output(&mut self, want: &str, strict: bool) -> Result<(), String> {
        let mut list: Vec<(wl_output::WlOutput, String, smithay_client_toolkit::output::OutputInfo)> = vec![];
        for o in self.output_state.outputs() {
            if let Some(info) = self.output_state.info(&o) {
                let name = info.name.clone().unwrap_or_else(|| format!("output-{}", info.id));
                list.push((o, name, info));
            }
        }
        // left to right, so "the second monitor" is the one on the right of the first
        list.sort_by_key(|(_, n, i)| {
            let p = i.logical_position.unwrap_or(i.location);
            (p.0, p.1, n.clone())
        });
        let names: Vec<String> = list.iter().map(|x| x.1.clone()).collect();
        let found = if want.is_empty() { None } else { list.iter().position(|(_, n, _)| n == want) };
        let idx = match found {
            Some(i) => i,
            None if strict => return Err(format!("there is no monitor called {want} now (the monitors are {})", names.join(", "))),
            None => 0,
        };
        let (output, name, info) = list.get(idx).cloned().ok_or("no monitor found")?;
        let origin = info.logical_position.unwrap_or(info.location);
        let size = info.logical_size.or_else(|| info.modes.iter().find(|m| m.current).map(|m| m.dimensions)).unwrap_or((1920, 1080));
        self.scale = info.scale_factor.max(1);
        self.out_size = (size.0 as f32, size.1 as f32);
        let (mut x0, mut y0, mut x1, mut y1) = (i32::MAX, i32::MAX, i32::MIN, i32::MIN);
        for (_, _, i) in &list {
            if let (Some(p), Some(s)) = (i.logical_position, i.logical_size) {
                x0 = x0.min(p.0);
                y0 = y0.min(p.1);
                x1 = x1.max(p.0 + s.0);
                y1 = y1.max(p.1 + s.1);
            }
        }
        if x0 > x1 {
            (x0, y0, x1, y1) = (origin.0, origin.1, origin.0 + size.0, origin.1 + size.1);
        }
        // the old surfaces go first: they are on the monitor that is left
        self.stage = None;
        self.ui = None;
        self.output = Some(output);
        self.input = UiInput::default();
        self.layout_applied = None;
        self.stage_lost = false;
        self.front.output(&name, (origin.0 as f32, origin.1 as f32), (size.0 as f32, size.1 as f32), self.scale, &names, (x0 as f32, y0 as f32, (x1 - x0) as f32, (y1 - y0) as f32));
        log::info!("overlay on {name}: {}x{} at {},{} scale {}", size.0, size.1, origin.0, origin.1, self.scale);
        // the stage: full screen, click-through; the companion: a small window the user can click
        self.stage = Some(self.make_surface("autumn-air-stage", Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT, (0, 0), KeyboardInteractivity::None, true)?);
        self.ui = Some(self.make_surface("autumn-air-companion", Anchor::TOP | Anchor::LEFT, (64, 64), KeyboardInteractivity::None, false)?);
        Ok(())
    }

    fn make_surface(&self, ns: &str, anchor: Anchor, sz: (u32, u32), kb: KeyboardInteractivity, empty: bool) -> Result<Surf, String> {
        let surface = self.compositor.create_surface(&self.qh);
        if empty {
            let r = Region::new(&self.compositor).map_err(|e| e.to_string())?;
            surface.set_input_region(Some(r.wl_region()));
        }
        surface.set_buffer_scale(self.scale);
        let layer = self.layer_shell.create_layer_surface(&self.qh, surface, Layer::Overlay, Some(ns), self.output.as_ref());
        layer.set_anchor(anchor);
        layer.set_size(sz.0, sz.1);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(kb);
        layer.commit();
        let pool = SlotPool::new(4096, &self.shm).map_err(|e| e.to_string())?;
        Ok(Surf { layer, pool, bufs: vec![], dims: (0, 0), size: (0, 0), configured: false })
    }

    fn frame(&mut self, _qh: &QueueHandle<App>) {
        let now = Instant::now();
        let dt = now.duration_since(self.last).as_secs_f32();
        if dt < 0.0155 {
            return;
        }
        self.last = now;
        let tick = self.front.tick(dt);
        if tick.quit {
            self.quit = true;
            return;
        }
        if let Some(name) = tick.switch {
            if let Err(e) = self.bind_output(&name, true) {
                log::warn!("cannot move to {name}: {e}");
                self.front.switch_failed(&e);
            }
            return;
        }
        let scale = self.scale;
        // the companion window: size, place, keyboard
        let (w, h) = tick.ui.size;
        self.desired_ui = (w, h);
        let key = (w, h, tick.ui.pos.0.round() as i32, tick.ui.pos.1.round() as i32, tick.ui.keyboard, tick.ui.click_through);
        if let Some(ui) = self.ui.as_ref() {
            if self.layout_applied != Some(key) {
                ui.layer.set_size(w, h);
                ui.layer.set_margin(key.3, 0, 0, key.2);
                ui.layer.set_keyboard_interactivity(if key.4 { KeyboardInteractivity::Exclusive } else { KeyboardInteractivity::None });
                let nothing = if key.5 { Region::new(&self.compositor).ok() } else { None };
                ui.layer.wl_surface().set_input_region(nothing.as_ref().map(|r| r.wl_region()));
                ui.layer.commit();
                self.layout_applied = Some(key);
            }
        }
        self.ui_accum += dt;
        let mut presented_ui = false;
        let want_ui = self.ui_accum >= 1.0 / 30.0 || !self.input.clicks.is_empty() || !self.input.keys.is_empty() || !self.input.typed.is_empty();
        if want_ui {
            if let Some(ui) = self.ui.as_mut() {
                if ui.configured && ui.size == (w, h) {
                    let input = std::mem::take(&mut self.input);
                    let pointer = input.pointer;
                    let pm = self.front.ui_render(self.ui_accum, &input, scale as f32);
                    self.input.pointer = pointer;
                    let full = IRect::new(0, 0, (w as i32) * scale, (h as i32) * scale);
                    let mut paint = |r: IRect, out: &mut Pixmap| copy_rect(&pm, r, out);
                    ui.present(&self.shm, scale, &[full], &mut paint);
                    self.ui_accum = 0.0;
                    presented_ui = true;
                }
            }
        }
        let _ = presented_ui;
        if let Some(st) = self.stage.as_mut() {
            // what was damaged before the compositor gave the stage its size is painted with everything else once it has
            let mut damage = tick.stage_damage;
            if !st.configured && !damage.is_empty() {
                self.stage_lost = true;
            }
            if st.configured && self.stage_lost {
                self.stage_lost = false;
                damage = vec![IRect::new(0, 0, st.size.0 as i32, st.size.1 as i32)];
            }
            if st.configured && !damage.is_empty() {
                let phys: Vec<IRect> = damage.iter().map(|r| IRect::new(r.x * scale, r.y * scale, r.w * scale, r.h * scale)).collect();
                let front = &mut self.front;
                let mut paint = |r: IRect, out: &mut Pixmap| {
                    // a physical rectangle is a whole logical one when the scale is an integer
                    let logical = IRect::new(r.x / scale, r.y / scale, (r.w + scale - 1) / scale, (r.h + scale - 1) / scale);
                    if logical.x * scale == r.x && logical.y * scale == r.y && logical.w * scale == r.w && logical.h * scale == r.h {
                        front.stage_render(logical, scale as f32, out);
                    } else {
                        let l2 = IRect::new(r.x / scale, r.y / scale, r.w / scale + 2, r.h / scale + 2);
                        let mut big = Pixmap::new((l2.w * scale) as u32, (l2.h * scale) as u32).unwrap();
                        front.stage_render(l2, scale as f32, &mut big);
                        let off = (r.x - l2.x * scale, r.y - l2.y * scale);
                        copy_rect_off(&big, off, out);
                    }
                };
                st.present(&self.shm, scale, &phys, &mut paint);
            }
        }
    }
}

fn copy_rect(src: &Pixmap, r: IRect, out: &mut Pixmap) {
    copy_rect_off(src, (r.x, r.y), out)
}

fn copy_rect_off(src: &Pixmap, off: (i32, i32), out: &mut Pixmap) {
    let (sw, sh) = (src.width() as i32, src.height() as i32);
    let (w, h) = (out.width() as i32, out.height() as i32);
    let sd = src.data();
    let od = out.data_mut();
    for row in 0..h {
        let sy = off.1 + row;
        if sy < 0 || sy >= sh {
            continue;
        }
        let x0 = off.0.max(0);
        let x1 = (off.0 + w).min(sw);
        if x1 <= x0 {
            continue;
        }
        let s = &sd[((sy * sw + x0) * 4) as usize..((sy * sw + x1) * 4) as usize];
        let o = ((row * w + (x0 - off.0)) * 4) as usize;
        od[o..o + s.len()].copy_from_slice(s);
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}

impl OutputHandler for App {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}

impl LayerShellHandler for App {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.quit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, layer: &LayerSurface, cfg: LayerSurfaceConfigure, _: u32) {
        let (w, h) = cfg.new_size;
        if self.stage.as_ref().is_some_and(|s| s.layer.wl_surface() == layer.wl_surface()) {
            let st = self.stage.as_mut().unwrap();
            st.size = if w == 0 || h == 0 { (self.out_size.0 as u32, self.out_size.1 as u32) } else { (w, h) };
            st.configured = true;
        } else if let Some(ui) = self.ui.as_mut() {
            ui.size = if w == 0 || h == 0 { self.desired_ui } else { (w, h) };
            ui.configured = true;
        }
    }
}

impl SeatHandler for App {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Keyboard && self.keyboard.is_none() {
            self.keyboard = self.seat_state.get_keyboard(qh, &seat, None).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, cap: Capability) {
        if cap == Capability::Pointer {
            if let Some(p) = self.pointer.take() {
                p.release();
            }
        }
        if cap == Capability::Keyboard {
            if let Some(k) = self.keyboard.take() {
                k.release();
            }
        }
    }
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}

impl PointerHandler for App {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        let Some(ui) = self.ui.as_ref() else { return };
        for e in events {
            if &e.surface != ui.layer.wl_surface() {
                continue;
            }
            let pos = (e.position.0 as f32, e.position.1 as f32);
            match e.kind {
                PointerEventKind::Enter { .. } | PointerEventKind::Motion { .. } => self.input.pointer = Some(pos),
                PointerEventKind::Leave { .. } => self.input.pointer = None,
                PointerEventKind::Press { button, .. } => {
                    self.input.pointer = Some(pos);
                    self.input.clicks.push((pos.0, pos.1, if button == 0x110 { 0 } else { 1 }));
                }
                _ => {}
            }
        }
    }
}

impl KeyboardHandler for App {
    fn enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32, _: &[u32], _: &[Keysym]) {}
    fn leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: &wl_surface::WlSurface, _: u32) {}
    fn press_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e);
    }
    fn repeat_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, e: KeyEvent) {
        self.key(e);
    }
    fn release_key(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: KeyEvent) {}
    fn update_modifiers(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_keyboard::WlKeyboard, _: u32, _: Modifiers, _: RawModifiers, _: u32) {}
}

impl App {
    fn key(&mut self, e: KeyEvent) {
        let k = match e.keysym {
            Keysym::BackSpace => Some(Key::Backspace),
            Keysym::Delete => Some(Key::Delete),
            Keysym::Left => Some(Key::Left),
            Keysym::Right => Some(Key::Right),
            Keysym::Home => Some(Key::Home),
            Keysym::End => Some(Key::End),
            Keysym::Return | Keysym::KP_Enter => Some(Key::Enter),
            Keysym::Escape => Some(Key::Escape),
            _ => None,
        };
        match k {
            Some(k) => self.input.keys.push(k),
            None => {
                if let Some(t) = e.utf8 {
                    self.input.typed.push_str(&t);
                }
            }
        }
    }
}

impl ShmHandler for App {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}

delegate_registry!(App);
impl ProvidesRegistryState for App {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}
smithay_client_toolkit::delegate_dispatch2!(App);
