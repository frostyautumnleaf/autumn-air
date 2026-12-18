//! Input drivers: how the agent acts without taking over the user's pointer.
//!
//! `KwinTouch`   KDE: org_kde_kwin_fake_input touch. Touch is a separate device: no pointer motion.
//! `KwinPointer` KDE: fake absolute pointer. Control experiment: this one DOES move the real pointer.
//! `WlrPointer`  wlroots: zwlr_virtual_pointer_v1. Moves the pointer of the seat it is attached to.
//!
//! The portal (RemoteDesktop) and GNOME paths need a user dialog and live in docs only.
use std::time::Instant;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_pointer::ButtonState, wl_registry, wl_seat},
};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use wayland_protocols_wlr::virtual_pointer::v1::client::{
    zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1,
    zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1,
};

const BTN_LEFT: u32 = 0x110;

pub use crate::input::AgentInput;

struct Conn {
    conn: Connection,
    queue: EventQueue<Dummy>,
    qh: QueueHandle<Dummy>,
    globals: GlobalList,
    t0: Instant,
}

struct Dummy;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Dummy {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<OrgKdeKwinFakeInput, ()> for Dummy {
    fn event(_: &mut Self, _: &OrgKdeKwinFakeInput, _: <OrgKdeKwinFakeInput as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrVirtualPointerManagerV1, ()> for Dummy {
    fn event(_: &mut Self, _: &ZwlrVirtualPointerManagerV1, _: <ZwlrVirtualPointerManagerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<ZwlrVirtualPointerV1, ()> for Dummy {
    fn event(_: &mut Self, _: &ZwlrVirtualPointerV1, _: <ZwlrVirtualPointerV1 as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}
impl Dispatch<wl_seat::WlSeat, ()> for Dummy {
    fn event(_: &mut Self, _: &wl_seat::WlSeat, _: wl_seat::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
}

impl Conn {
    fn new() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("connect: {e}"))?;
        let (globals, queue) = registry_queue_init::<Dummy>(&conn).map_err(|e| format!("registry: {e}"))?;
        let qh = queue.handle();
        Ok(Self { conn, queue, qh, globals, t0: Instant::now() })
    }
    fn ms(&self) -> u32 {
        self.t0.elapsed().as_millis() as u32
    }
    fn flush(&mut self) {
        let _ = self.conn.flush();
        let _ = self.queue.dispatch_pending(&mut Dummy);
    }
}

pub struct KwinTouch {
    c: Conn,
    fake: OrgKdeKwinFakeInput,
}

impl KwinTouch {
    pub fn connect() -> Result<Self, String> {
        let mut c = Conn::new()?;
        let fake: OrgKdeKwinFakeInput = c.globals.bind(&c.qh, 2..=5, ()).map_err(|e| format!("org_kde_kwin_fake_input not offered: {e}"))?;
        fake.authenticate("Autumn Air".into(), "show and test the agent cursor".into());
        c.flush();
        // KWin creates the virtual touch device now, and the seat announces the new touch capability
        // a moment later. Keep this connection for the whole session: dropping it removes the device
        // again, and apps see the touch capability come and go. A touch sent before apps have bound
        // wl_touch is lost, so wait here once instead of per action.
        std::thread::sleep(std::time::Duration::from_millis(400));
        Ok(Self { c, fake })
    }
}

impl AgentInput for KwinTouch {
    fn name(&self) -> &'static str { "kwin-touch" }
    fn down(&mut self, x: f32, y: f32) {
        self.fake.touch_down(0, x as f64, y as f64);
        self.fake.touch_frame();
        self.c.flush();
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.fake.touch_motion(0, x as f64, y as f64);
        self.fake.touch_frame();
        self.c.flush();
    }
    fn up(&mut self, _x: f32, _y: f32) {
        self.fake.touch_up(0);
        self.fake.touch_frame();
        self.c.flush();
    }
}

pub struct KwinPointer {
    c: Conn,
    fake: OrgKdeKwinFakeInput,
}

impl KwinPointer {
    pub fn connect() -> Result<Self, String> {
        let mut c = Conn::new()?;
        let fake: OrgKdeKwinFakeInput = c.globals.bind(&c.qh, 3..=5, ()).map_err(|e| format!("org_kde_kwin_fake_input not offered: {e}"))?;
        fake.authenticate("Autumn Air".into(), "control experiment: pointer".into());
        c.flush();
        Ok(Self { c, fake })
    }
}

impl AgentInput for KwinPointer {
    fn name(&self) -> &'static str { "kwin-pointer" }
    fn down(&mut self, x: f32, y: f32) {
        self.fake.pointer_motion_absolute(x as f64, y as f64);
        self.fake.button(BTN_LEFT, 1);
        self.c.flush();
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.fake.pointer_motion_absolute(x as f64, y as f64);
        self.c.flush();
    }
    fn up(&mut self, _x: f32, _y: f32) {
        self.fake.button(BTN_LEFT, 0);
        self.c.flush();
    }
}

pub struct WlrPointer {
    c: Conn,
    vp: ZwlrVirtualPointerV1,
    extent: (u32, u32),
}

impl WlrPointer {
    /// `extent` is the size of the output space that x/y are given in.
    pub fn connect(extent: (u32, u32)) -> Result<Self, String> {
        let mut c = Conn::new()?;
        let mgr: ZwlrVirtualPointerManagerV1 = c.globals.bind(&c.qh, 1..=2, ()).map_err(|e| format!("zwlr_virtual_pointer_manager_v1 not offered: {e}"))?;
        let seat: wl_seat::WlSeat = c.globals.bind(&c.qh, 1..=1, ()).map_err(|e| format!("wl_seat: {e}"))?;
        let vp = mgr.create_virtual_pointer(Some(&seat), &c.qh, ());
        c.flush();
        Ok(Self { c, vp, extent })
    }
    fn at(&mut self, x: f32, y: f32) {
        let t = self.c.ms();
        self.vp.motion_absolute(t, x.max(0.0) as u32, y.max(0.0) as u32, self.extent.0, self.extent.1);
        self.vp.frame();
    }
}

impl AgentInput for WlrPointer {
    fn name(&self) -> &'static str { "wlr-virtual-pointer" }
    fn down(&mut self, x: f32, y: f32) {
        self.at(x, y);
        let t = self.c.ms();
        self.vp.button(t, BTN_LEFT, ButtonState::Pressed);
        self.vp.frame();
        self.c.flush();
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.at(x, y);
        self.c.flush();
    }
    fn up(&mut self, _x: f32, _y: f32) {
        let t = self.c.ms();
        self.vp.button(t, BTN_LEFT, ButtonState::Released);
        self.vp.frame();
        self.c.flush();
    }
}

pub fn connect(kind: &str, extent: (u32, u32)) -> Result<Box<dyn AgentInput>, String> {
    Ok(match kind {
        "kwin-touch" => Box::new(KwinTouch::connect()?),
        "kwin-pointer" => Box::new(KwinPointer::connect()?),
        "wlr-pointer" => Box::new(WlrPointer::connect(extent)?),
        other => return Err(format!("unknown input driver '{other}' (kwin-touch | kwin-pointer | wlr-pointer)")),
    })
}
