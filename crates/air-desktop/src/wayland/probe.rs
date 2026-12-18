//! A tiny test window. It stands in for "any app on the desktop" and reports, as plain text,
//! which kind of input arrived: pointer events or touch events. If the agent's click arrives as
//! touch and no pointer event ever shows up, the user's own pointer was left alone.
use crate::sprite::{copy_to_argb8888, skia};
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState},
    delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    seat::{
        Capability, SeatHandler, SeatState,
        pointer::{PointerEvent, PointerEventKind, PointerHandler},
        touch::TouchHandler,
    },
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
        xdg::{
            XdgShell,
            window::{Window, WindowConfigure, WindowDecorations, WindowHandler},
        },
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use std::{collections::HashMap, time::Instant};
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_pointer, wl_seat, wl_shm, wl_surface, wl_touch},
};

const BUTTON: (f32, f32, f32, f32) = (100.0, 100.0, 240.0, 120.0);

enum Surf {
    Window(Window),
    Layer(LayerSurface),
}
impl Surf {
    fn wl(&self) -> &wl_surface::WlSurface {
        match self {
            Surf::Window(w) => w.wl_surface(),
            Surf::Layer(l) => l.wl_surface(),
        }
    }
    fn commit(&self) {
        match self {
            Surf::Window(w) => w.commit(),
            Surf::Layer(l) => l.commit(),
        }
    }
}

struct Probe {
    registry_state: RegistryState,
    seat_state: SeatState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    surf: Surf,
    is_layer: bool,
    size: (u32, u32),
    configured: bool,
    pointer: Option<wl_pointer::WlPointer>,
    touch: Option<wl_touch::WlTouch>,
    pointer_pos: Option<(f64, f64)>,
    touches: HashMap<i32, (f64, f64)>,
    trail_ptr: Vec<(f64, f64)>,
    trail_touch: Vec<(f64, f64)>,
    hit: Option<&'static str>,
    pointer_events: u32,
    touch_events: u32,
    start: Instant,
    exit: bool,
}

/// `layer` = Some((x, y, w, h)) shows the probe as a small overlay-layer surface at a known global
/// position instead of a window, so it can be tested safely on a real desktop session.
pub fn run(seconds: f32, fullscreen: bool, layer: Option<(i32, i32, u32, u32)>) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("connect: {e}"))?;
    let (globals, mut queue) = registry_queue_init(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| e.to_string())?;
    let surface = compositor.create_surface(&qh);
    let surf = if let Some((x, y, w, h)) = layer {
        let ls = LayerShell::bind(&globals, &qh).map_err(|e| format!("zwlr_layer_shell_v1: {e}"))?;
        let l = ls.create_layer_surface(&qh, surface, Layer::Overlay, Some("air-probe"), None);
        l.set_anchor(Anchor::TOP | Anchor::LEFT);
        l.set_size(w, h);
        l.set_margin(y, 0, 0, x);
        l.set_exclusive_zone(-1);
        l.set_keyboard_interactivity(KeyboardInteractivity::None);
        l.commit();
        Surf::Layer(l)
    } else {
        let xdg = XdgShell::bind(&globals, &qh).map_err(|e| format!("xdg_wm_base: {e}"))?;
        let window = xdg.create_window(surface, WindowDecorations::None, &qh);
        window.set_title("air-probe");
        window.set_app_id("air-probe");
        if fullscreen {
            window.set_fullscreen(None);
        }
        window.commit();
        Surf::Window(window)
    };
    let pool = SlotPool::new(1280 * 720 * 4, &shm).map_err(|e| e.to_string())?;
    let mut p = Probe {
        registry_state: RegistryState::new(&globals),
        seat_state: SeatState::new(&globals, &qh),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        surf,
        is_layer: layer.is_some(),
        size: layer.map_or((800, 500), |l| (l.2, l.3)),
        configured: false,
        pointer: None,
        touch: None,
        pointer_pos: None,
        touches: HashMap::new(),
        trail_ptr: vec![],
        trail_touch: vec![],
        hit: None,
        pointer_events: 0,
        touch_events: 0,
        start: Instant::now(),
        exit: false,
    };
    while !p.exit && p.start.elapsed().as_secs_f32() < seconds {
        // wake at least every 100ms so the timeout is honoured
        queue.flush().ok();
        if let Some(g) = queue.prepare_read() {
            let _ = g.read();
        }
        queue.dispatch_pending(&mut p).map_err(|e| e.to_string())?;
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
    println!("PROBE summary pointer_events={} touch_events={}", p.pointer_events, p.touch_events);
    Ok(())
}

impl Probe {
    fn button(&self) -> (f32, f32, f32, f32) {
        if self.is_layer { (20.0, 20.0, self.size.0 as f32 - 40.0, self.size.1 as f32 - 40.0) } else { BUTTON }
    }

    fn inside_button(&self, x: f64, y: f64) -> bool {
        let (bx, by, bw, bh) = self.button();
        x >= bx as f64 && x <= (bx + bw) as f64 && y >= by as f64 && y <= (by + bh) as f64
    }

    fn draw(&mut self) {
        if !self.configured {
            return;
        }
        let (w, h) = self.size;
        let mut pix = skia::Pixmap::new(w, h).unwrap();
        pix.fill(skia::Color::from_rgba8(0x22, 0x26, 0x2e, 0xff));
        let rect = |pix: &mut skia::Pixmap, r: (f32, f32, f32, f32), c: (u8, u8, u8)| {
            let mut paint = skia::Paint::default();
            paint.set_color_rgba8(c.0, c.1, c.2, 255);
            if let Some(rr) = skia::Rect::from_xywh(r.0, r.1, r.2, r.3) {
                pix.fill_rect(rr, &paint, skia::Transform::identity(), None);
            }
        };
        let col = match self.hit {
            Some("pointer") => (0xd9, 0x4f, 0x4f),
            Some("touch") => (0x4f, 0xa8, 0x6a),
            _ => (0x55, 0x5b, 0x66),
        };
        rect(&mut pix, self.button(), col);
        let dot = |pix: &mut skia::Pixmap, p: (f64, f64), r: f32, c: (u8, u8, u8)| {
            let mut pb = skia::PathBuilder::new();
            pb.push_circle(p.0 as f32, p.1 as f32, r);
            if let Some(path) = pb.finish() {
                let mut paint = skia::Paint::default();
                paint.set_color_rgba8(c.0, c.1, c.2, 255);
                paint.anti_alias = true;
                pix.fill_path(&path, &paint, skia::FillRule::Winding, skia::Transform::identity(), None);
            }
        };
        for p in &self.trail_ptr {
            dot(&mut pix, *p, 3.0, (0xff, 0x90, 0x90));
        }
        for p in &self.trail_touch {
            dot(&mut pix, *p, 3.0, (0x80, 0xb8, 0xff));
        }
        if let Some(p) = self.pointer_pos {
            dot(&mut pix, p, 7.0, (0xff, 0x40, 0x40));
        }
        for p in self.touches.values() {
            dot(&mut pix, *p, 9.0, (0x40, 0x90, 0xff));
        }
        let (buffer, canvas) = self.pool.create_buffer(w as i32, h as i32, (w * 4) as i32, wl_shm::Format::Argb8888).expect("buffer");
        copy_to_argb8888(&pix, canvas);
        self.surf.wl().damage_buffer(0, 0, w as i32, h as i32);
        buffer.attach_to(self.surf.wl()).expect("attach");
        self.surf.commit();
    }
}

impl CompositorHandler for Probe {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: u32) {}
    fn surface_enter(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
    fn surface_leave(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: &wl_output::WlOutput) {}
}
impl OutputHandler for Probe {
    fn output_state(&mut self) -> &mut OutputState {
        &mut self.output_state
    }
    fn new_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn update_output(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
    fn output_destroyed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_output::WlOutput) {}
}
impl WindowHandler for Probe {
    fn request_close(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window) {
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &Window, c: WindowConfigure, _: u32) {
        let (w, h) = c.new_size;
        self.size = (w.map_or(800, |v| v.get()), h.map_or(500, |v| v.get()));
        println!("PROBE configured {}x{}", self.size.0, self.size.1);
        self.configured = true;
        self.draw();
    }
}
impl LayerShellHandler for Probe {
    fn closed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface) {
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &LayerSurface, c: LayerSurfaceConfigure, _: u32) {
        if c.new_size.0 > 0 && c.new_size.1 > 0 {
            self.size = c.new_size;
        }
        println!("PROBE layer configured {}x{}", self.size.0, self.size.1);
        self.configured = true;
        self.draw();
    }
}
impl SeatHandler for Probe {
    fn seat_state(&mut self) -> &mut SeatState {
        &mut self.seat_state
    }
    fn new_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
    fn new_capability(&mut self, _: &Connection, qh: &QueueHandle<Self>, seat: wl_seat::WlSeat, cap: Capability) {
        println!("PROBE seat capability {cap}");
        if cap == Capability::Pointer && self.pointer.is_none() {
            self.pointer = self.seat_state.get_pointer(qh, &seat).ok();
        }
        if cap == Capability::Touch && self.touch.is_none() {
            self.touch = self.seat_state.get_touch(qh, &seat).ok();
        }
    }
    fn remove_capability(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat, _: Capability) {}
    fn remove_seat(&mut self, _: &Connection, _: &QueueHandle<Self>, _: wl_seat::WlSeat) {}
}
impl PointerHandler for Probe {
    fn pointer_frame(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_pointer::WlPointer, events: &[PointerEvent]) {
        for e in events {
            self.pointer_events += 1;
            let (x, y) = e.position;
            match e.kind {
                PointerEventKind::Enter { .. } => {
                    println!("EVT pointer enter {x:.0} {y:.0}");
                    self.pointer_pos = Some(e.position);
                }
                PointerEventKind::Leave { .. } => {
                    println!("EVT pointer leave");
                    self.pointer_pos = None;
                }
                PointerEventKind::Motion { .. } => {
                    println!("EVT pointer motion {x:.0} {y:.0}");
                    self.pointer_pos = Some(e.position);
                    self.trail_ptr.push(e.position);
                }
                PointerEventKind::Press { button, .. } => {
                    println!("EVT pointer press {button:#x} {x:.0} {y:.0}");
                    if self.inside_button(x, y) {
                        println!("EVT button hit via pointer");
                        self.hit = Some("pointer");
                    }
                }
                PointerEventKind::Release { .. } => println!("EVT pointer release {x:.0} {y:.0}"),
                PointerEventKind::Axis { .. } => println!("EVT pointer axis"),
            }
        }
        self.draw();
    }
}
impl TouchHandler for Probe {
    fn down(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, _: wl_surface::WlSurface, id: i32, p: (f64, f64)) {
        self.touch_events += 1;
        println!("EVT touch down id={id} {:.0} {:.0}", p.0, p.1);
        self.touches.insert(id, p);
        self.trail_touch.push(p);
        if self.inside_button(p.0, p.1) {
            println!("EVT button hit via touch");
            self.hit = Some("touch");
        }
        self.draw();
    }
    fn up(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, _: u32, id: i32) {
        self.touch_events += 1;
        println!("EVT touch up id={id}");
        self.touches.remove(&id);
        self.draw();
    }
    fn motion(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: u32, id: i32, p: (f64, f64)) {
        self.touch_events += 1;
        println!("EVT touch motion id={id} {:.0} {:.0}", p.0, p.1);
        self.touches.insert(id, p);
        self.trail_touch.push(p);
        self.draw();
    }
    fn shape(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64, _: f64) {}
    fn orientation(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch, _: i32, _: f64) {}
    fn cancel(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_touch::WlTouch) {
        println!("EVT touch cancel");
        self.touches.clear();
    }
}
impl ShmHandler for Probe {
    fn shm_state(&mut self) -> &mut Shm {
        &mut self.shm
    }
}
delegate_registry!(Probe);
impl ProvidesRegistryState for Probe {
    fn registry(&mut self) -> &mut RegistryState {
        &mut self.registry_state
    }
    registry_handlers![OutputState, SeatState];
}
smithay_client_toolkit::delegate_dispatch2!(Probe);
