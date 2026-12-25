//! Acting on the real desktop without taking the user's pointer, for the agent loop.
//!
//! `KwinTouch`  KDE: org_kde_kwin_fake_input touch (a separate device: the user's pointer stays where it is);
//!              keys through the same interface. A right click is a long press.
//! `WlrPointer` wlroots (sway, Hyprland, ...): zwlr_virtual_pointer_v1 and zwp_virtual_keyboard_v1. This one
//!              does move the pointer of the seat it is attached to.
//! `KwinPointer` KDE fake pointer (moves the user's pointer: only chosen on request).
use air_core::tools::Chord;
use std::os::fd::AsFd;
use std::time::Instant;
use wayland_client::{
    Connection, Dispatch, EventQueue, QueueHandle,
    globals::{GlobalList, GlobalListContents, registry_queue_init},
    protocol::{wl_pointer::{Axis, AxisSource, ButtonState}, wl_registry, wl_seat},
};
use wayland_protocols_misc::zwp_virtual_keyboard_v1::client::{
    zwp_virtual_keyboard_manager_v1::ZwpVirtualKeyboardManagerV1, zwp_virtual_keyboard_v1::ZwpVirtualKeyboardV1,
};
use wayland_protocols_plasma::fake_input::client::org_kde_kwin_fake_input::OrgKdeKwinFakeInput;
use wayland_protocols_wlr::virtual_pointer::v1::client::{zwlr_virtual_pointer_manager_v1::ZwlrVirtualPointerManagerV1, zwlr_virtual_pointer_v1::ZwlrVirtualPointerV1};
use xkbcommon::xkb;

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const KEY_ENTER: u32 = 28;
const KEY_TAB: u32 = 15;
const KEY_LEFTSHIFT: u32 = 42;
const KEY_LEFTCTRL: u32 = 29;
const KEY_LEFTALT: u32 = 56;
const KEY_LEFTMETA: u32 = 125;
/// how far one notch of a wheel scrolls, in the units of wl_pointer.axis
const NOTCH: f64 = 15.0;

/// the evdev code of a key with a name (`air_core::tools::NAMED_KEYS`)
pub fn named_key(name: &str) -> Option<u32> {
    Some(match name {
        "enter" => KEY_ENTER,
        "escape" => 1,
        "tab" => KEY_TAB,
        "backspace" => 14,
        "delete" => 111,
        "insert" => 110,
        "home" => 102,
        "end" => 107,
        "pageup" => 104,
        "pagedown" => 109,
        "up" => 103,
        "down" => 108,
        "left" => 105,
        "right" => 106,
        "space" => 57,
        "print" => 99,
        "menu" => 127,
        "super" => KEY_LEFTMETA,
        "f11" => 87,
        "f12" => 88,
        f => match f.strip_prefix('f').and_then(|n| n.parse::<u32>().ok()) {
            Some(n @ 1..=10) => 58 + n,
            _ => return None,
        },
    })
}

pub trait Injector {
    fn name(&self) -> &'static str;
    /// false: only a left press exists (touch); the director makes a long press of a right click
    fn right_native(&self) -> bool;
    fn down(&mut self, x: f32, y: f32, right: bool);
    fn motion(&mut self, x: f32, y: f32);
    fn up(&mut self, x: f32, y: f32, right: bool);
    /// an evdev key code
    fn key(&mut self, code: u32, down: bool);
    /// the shift state around a character typed with the shift level of its key
    fn shift(&mut self, on: bool);
    fn keys(&self) -> Option<&KeyMap>;
    /// Turn the wheel at a place, `dx` notches to the right and `dy` down. The wheel belongs to the pointer, so the user's pointer goes there.
    fn scroll(&mut self, x: f32, y: f32, dx: i32, dy: i32);
    /// hold (true) or let go the modifiers of a chord
    fn modifiers(&mut self, chord: &Chord, on: bool) {
        for (held, code) in [(chord.ctrl, KEY_LEFTCTRL), (chord.alt, KEY_LEFTALT), (chord.meta, KEY_LEFTMETA), (chord.shift, KEY_LEFTSHIFT)] {
            if held {
                self.key(code, on);
            }
        }
    }
    fn press(&mut self, chord: &Chord) -> Result<(), String> {
        let Some(km) = self.keys() else { return Err("this input driver has no keyboard".into()) };
        let mut chord = chord.clone();
        let mut chars = chord.key.chars();
        let code = match (named_key(&chord.key), chars.next(), chars.next()) {
            (Some(code), ..) => code,
            (None, Some(ch), None) => {
                let (code, shifted) = km.find(ch).ok_or_else(|| format!("the character {ch:?} is not on the keyboard layout"))?;
                chord.shift |= shifted;
                code
            }
            _ => return Err(format!("there is no key \"{}\"", chord.key)),
        };
        self.modifiers(&chord, true);
        self.key(code, true);
        self.key(code, false);
        self.modifiers(&chord, false);
        Ok(())
    }
    fn type_char(&mut self, ch: char) -> Result<(), String> {
        let Some(km) = self.keys() else { return Err("this input driver has no keyboard".into()) };
        match ch {
            '\n' => {
                self.key(KEY_ENTER, true);
                self.key(KEY_ENTER, false);
                return Ok(());
            }
            '\t' => {
                self.key(KEY_TAB, true);
                self.key(KEY_TAB, false);
                return Ok(());
            }
            _ => {}
        }
        let (code, shifted) = km.find(ch).ok_or_else(|| format!("the character {ch:?} is not on the keyboard layout"))?;
        if shifted {
            self.shift(true);
        }
        self.key(code, true);
        self.key(code, false);
        if shifted {
            self.shift(false);
        }
        Ok(())
    }
}

/// characters to evdev key codes of a layout (level 0 plain, level 1 with Shift)
pub struct KeyMap {
    map: std::collections::HashMap<char, (u32, bool)>,
    pub keymap_text: String,
    pub shift_mask: u32,
    masks: Vec<(&'static str, u32)>,
}

impl KeyMap {
    pub fn new(layout: &str) -> Result<KeyMap, String> {
        let ctx = xkb::Context::new(xkb::CONTEXT_NO_FLAGS);
        let km = xkb::Keymap::new_from_names(&ctx, "evdev", "pc105", layout, "", None, xkb::KEYMAP_COMPILE_NO_FLAGS)
            .ok_or_else(|| format!("no keyboard layout \"{layout}\""))?;
        let mut map = std::collections::HashMap::new();
        let min: u32 = km.min_keycode().raw();
        let max: u32 = km.max_keycode().raw();
        for kc in min..=max {
            let key = xkb::Keycode::new(kc);
            for level in 0..2u32 {
                if km.num_levels_for_key(key, 0) <= level {
                    continue;
                }
                for sym in km.key_get_syms_by_level(key, 0, level) {
                    let u = xkb::keysym_to_utf32(*sym);
                    if let Some(c) = char::from_u32(u).filter(|c| !c.is_control() && *c != '\0') {
                        // the first key that makes a character wins, a plain one before a shifted one
                        map.entry(c).and_modify(|e: &mut (u32, bool)| {
                            if e.1 && level == 0 {
                                *e = (kc - 8, false)
                            }
                        }).or_insert((kc - 8, level == 1));
                    }
                }
            }
        }
        let mask = |name: &str| match km.mod_get_index(name) {
            i if i < 32 => 1u32 << i,
            _ => 0,
        };
        let masks = [xkb::MOD_NAME_SHIFT, xkb::MOD_NAME_CTRL, xkb::MOD_NAME_ALT, xkb::MOD_NAME_LOGO].map(|n| (n, mask(n))).to_vec();
        Ok(KeyMap { map, keymap_text: km.get_as_string(xkb::KEYMAP_FORMAT_TEXT_V1), shift_mask: mask(xkb::MOD_NAME_SHIFT), masks })
    }
    /// the bit of a modifier in this layout
    pub fn mask(&self, name: &str) -> u32 {
        self.masks.iter().find(|(n, _)| *n == name).map_or(0, |(_, m)| *m)
    }
    pub fn find(&self, c: char) -> Option<(u32, bool)> {
        self.map.get(&c).copied()
    }
}

/// the layout the desktop's keyboard most likely has (first of the user's list)
pub fn guess_layout() -> String {
    if let Ok(l) = std::env::var("AUTUMN_AIR_LAYOUT").or_else(|_| std::env::var("XKB_DEFAULT_LAYOUT")) {
        if let Some(f) = l.split(',').next().filter(|f| !f.is_empty()) {
            return f.to_string();
        }
    }
    // KDE keeps it in kxkbrc
    if let Some(home) = std::env::var_os("HOME") {
        if let Ok(t) = std::fs::read_to_string(std::path::Path::new(&home).join(".config/kxkbrc")) {
            for line in t.lines() {
                if let Some(v) = line.strip_prefix("LayoutList=") {
                    if let Some(f) = v.split(',').next().filter(|f| !f.is_empty()) {
                        return f.to_string();
                    }
                }
            }
        }
    }
    "us".into()
}

struct Dummy;
macro_rules! nop {
    ($($t:ty),*) => { $(impl Dispatch<$t, ()> for Dummy {
        fn event(_: &mut Self, _: &$t, _: <$t as wayland_client::Proxy>::Event, _: &(), _: &Connection, _: &QueueHandle<Self>) {}
    })* };
}
nop!(OrgKdeKwinFakeInput, ZwlrVirtualPointerManagerV1, ZwlrVirtualPointerV1, wl_seat::WlSeat, ZwpVirtualKeyboardManagerV1, ZwpVirtualKeyboardV1);
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for Dummy {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

struct Conn {
    conn: Connection,
    queue: EventQueue<Dummy>,
    qh: QueueHandle<Dummy>,
    globals: GlobalList,
    t0: Instant,
}
impl Conn {
    fn new() -> Result<Conn, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("connect: {e}"))?;
        let (globals, queue) = registry_queue_init::<Dummy>(&conn).map_err(|e| format!("registry: {e}"))?;
        let qh = queue.handle();
        Ok(Conn { conn, queue, qh, globals, t0: Instant::now() })
    }
    fn ms(&self) -> u32 {
        self.t0.elapsed().as_millis() as u32
    }
    fn flush(&mut self) {
        let _ = self.conn.flush();
        let _ = self.queue.dispatch_pending(&mut Dummy);
    }
    fn has(&self, name: &str) -> bool {
        self.globals.contents().with_list(|l| l.iter().any(|g| g.interface == name))
    }
}

pub struct KwinTouch {
    c: Conn,
    fake: OrgKdeKwinFakeInput,
    keys: KeyMap,
}
impl KwinTouch {
    pub fn connect() -> Result<KwinTouch, String> {
        let mut c = Conn::new()?;
        let fake: OrgKdeKwinFakeInput = c.globals.bind(&c.qh, 4..=5, ()).map_err(|e| format!("org_kde_kwin_fake_input (v4+) not offered: {e}"))?;
        fake.authenticate("Autumn Air".into(), "the agent clicks and types for the user".into());
        c.flush();
        // KWin makes the virtual touch device now; apps bind wl_touch a moment later. Keep this connection for the whole session.
        std::thread::sleep(std::time::Duration::from_millis(400));
        Ok(KwinTouch { c, fake, keys: KeyMap::new(&guess_layout())? })
    }
}
impl Injector for KwinTouch {
    fn name(&self) -> &'static str { "kwin-touch" }
    fn right_native(&self) -> bool { false }
    fn down(&mut self, x: f32, y: f32, _right: bool) {
        self.fake.touch_down(0, x as f64, y as f64);
        self.fake.touch_frame();
        self.c.flush();
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.fake.touch_motion(0, x as f64, y as f64);
        self.fake.touch_frame();
        self.c.flush();
    }
    fn up(&mut self, _x: f32, _y: f32, _right: bool) {
        self.fake.touch_up(0);
        self.fake.touch_frame();
        self.c.flush();
    }
    fn key(&mut self, code: u32, down: bool) {
        self.fake.keyboard_key(code, down as u32);
        self.c.flush();
    }
    fn shift(&mut self, on: bool) {
        self.key(KEY_LEFTSHIFT, on);
    }
    fn keys(&self) -> Option<&KeyMap> { Some(&self.keys) }
    fn scroll(&mut self, x: f32, y: f32, dx: i32, dy: i32) {
        self.fake.pointer_motion_absolute(x as f64, y as f64);
        for (axis, n) in [(Axis::VerticalScroll, dy), (Axis::HorizontalScroll, dx)] {
            if n != 0 {
                self.fake.axis(axis as u32, n as f64 * NOTCH);
            }
        }
        self.c.flush();
    }
}

pub struct KwinPointer {
    c: Conn,
    fake: OrgKdeKwinFakeInput,
    keys: KeyMap,
}
impl KwinPointer {
    pub fn connect() -> Result<KwinPointer, String> {
        let mut c = Conn::new()?;
        let fake: OrgKdeKwinFakeInput = c.globals.bind(&c.qh, 4..=5, ()).map_err(|e| format!("org_kde_kwin_fake_input not offered: {e}"))?;
        fake.authenticate("Autumn Air".into(), "the agent clicks and types for the user".into());
        c.flush();
        Ok(KwinPointer { c, fake, keys: KeyMap::new(&guess_layout())? })
    }
}
impl Injector for KwinPointer {
    fn name(&self) -> &'static str { "kwin-pointer" }
    fn right_native(&self) -> bool { true }
    fn down(&mut self, x: f32, y: f32, right: bool) {
        self.fake.pointer_motion_absolute(x as f64, y as f64);
        self.fake.button(if right { BTN_RIGHT } else { BTN_LEFT }, 1);
        self.c.flush();
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.fake.pointer_motion_absolute(x as f64, y as f64);
        self.c.flush();
    }
    fn up(&mut self, _x: f32, _y: f32, right: bool) {
        self.fake.button(if right { BTN_RIGHT } else { BTN_LEFT }, 0);
        self.c.flush();
    }
    fn key(&mut self, code: u32, down: bool) {
        self.fake.keyboard_key(code, down as u32);
        self.c.flush();
    }
    fn shift(&mut self, on: bool) {
        self.key(KEY_LEFTSHIFT, on);
    }
    fn keys(&self) -> Option<&KeyMap> { Some(&self.keys) }
    fn scroll(&mut self, x: f32, y: f32, dx: i32, dy: i32) {
        self.fake.pointer_motion_absolute(x as f64, y as f64);
        for (axis, n) in [(Axis::VerticalScroll, dy), (Axis::HorizontalScroll, dx)] {
            if n != 0 {
                self.fake.axis(axis as u32, n as f64 * NOTCH);
            }
        }
        self.c.flush();
    }
}

pub struct WlrPointer {
    c: Conn,
    vp: ZwlrVirtualPointerV1,
    vk: Option<ZwpVirtualKeyboardV1>,
    keys: KeyMap,
    extent: (u32, u32),
    origin: (f32, f32),
    _keymap_file: Option<std::fs::File>,
    last_key: Option<Instant>,
}
impl WlrPointer {
    /// `extent`: the size of the whole desktop (all outputs) the coordinates are given in; `origin` where it starts
    pub fn connect(extent: (u32, u32), origin: (f32, f32)) -> Result<WlrPointer, String> {
        let mut c = Conn::new()?;
        let mgr: ZwlrVirtualPointerManagerV1 = c.globals.bind(&c.qh, 1..=2, ()).map_err(|e| format!("zwlr_virtual_pointer_manager_v1 not offered: {e}"))?;
        let seat: wl_seat::WlSeat = c.globals.bind(&c.qh, 1..=1, ()).map_err(|e| format!("wl_seat: {e}"))?;
        let vp = mgr.create_virtual_pointer(Some(&seat), &c.qh, ());
        let keys = KeyMap::new(&guess_layout())?;
        let (mut vk, mut file) = (None, None);
        if c.has("zwp_virtual_keyboard_manager_v1") {
            let kmgr: ZwpVirtualKeyboardManagerV1 = c.globals.bind(&c.qh, 1..=1, ()).map_err(|e| e.to_string())?;
            let k = kmgr.create_virtual_keyboard(&seat, &c.qh, ());
            let name = format!("autumn-air-keymap-{}", std::process::id());
            let fd = rustix::fs::memfd_create(&name, rustix::fs::MemfdFlags::CLOEXEC).map_err(|e| e.to_string())?;
            let f = std::fs::File::from(fd);
            let text = format!("{}\0", keys.keymap_text);
            std::io::Write::write_all(&mut &f, text.as_bytes()).map_err(|e| e.to_string())?;
            k.keymap(1, f.as_fd(), text.len() as u32);
            vk = Some(k);
            file = Some(f);
        }
        c.flush();
        Ok(WlrPointer { c, vp, vk, keys, extent, origin, _keymap_file: file, last_key: None })
    }
    /// A compositor makes the keyboard that sent the latest key the active one and tells the focused app
    /// its keymap again; the first key after a switch can be lost. Do the switch early, with a harmless
    /// modifier event, whenever the keyboard has been quiet for a while.
    fn prime(&mut self) {
        if self.last_key.is_none_or(|t| t.elapsed().as_millis() > 800) {
            if let Some(vk) = &self.vk {
                vk.modifiers(0, 0, 0, 0);
                self.c.flush();
                std::thread::sleep(std::time::Duration::from_millis(60));
            }
        }
        self.last_key = Some(Instant::now());
    }
    fn at(&mut self, x: f32, y: f32) {
        let t = self.c.ms();
        self.vp.motion_absolute(t, (x - self.origin.0).max(0.0) as u32, (y - self.origin.1).max(0.0) as u32, self.extent.0, self.extent.1);
        self.vp.frame();
    }
}
impl Injector for WlrPointer {
    fn name(&self) -> &'static str { "wlr-virtual-pointer" }
    fn right_native(&self) -> bool { true }
    fn down(&mut self, x: f32, y: f32, right: bool) {
        self.at(x, y);
        let t = self.c.ms();
        self.vp.button(t, if right { BTN_RIGHT } else { BTN_LEFT }, ButtonState::Pressed);
        self.vp.frame();
        self.c.flush();
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.at(x, y);
        self.c.flush();
    }
    fn up(&mut self, _x: f32, _y: f32, right: bool) {
        let t = self.c.ms();
        self.vp.button(t, if right { BTN_RIGHT } else { BTN_LEFT }, ButtonState::Released);
        self.vp.frame();
        self.c.flush();
    }
    fn key(&mut self, code: u32, down: bool) {
        self.prime();
        if let Some(vk) = &self.vk {
            let t = self.c.ms();
            vk.key(t, code, if down { 1 } else { 0 });
            self.c.flush();
        }
    }
    fn shift(&mut self, on: bool) {
        self.prime();
        if let Some(vk) = &self.vk {
            vk.modifiers(if on { self.keys.shift_mask } else { 0 }, 0, 0, 0);
            self.c.flush();
        }
    }
    fn keys(&self) -> Option<&KeyMap> {
        self.vk.as_ref().map(|_| &self.keys)
    }
    fn scroll(&mut self, x: f32, y: f32, dx: i32, dy: i32) {
        self.at(x, y);
        let t = self.c.ms();
        for (axis, n) in [(Axis::VerticalScroll, dy), (Axis::HorizontalScroll, dx)] {
            if n != 0 {
                self.vp.axis_source(AxisSource::Wheel);
                self.vp.axis_discrete(t, axis, n as f64 * NOTCH, n);
            }
        }
        self.vp.frame();
        self.c.flush();
    }
    /// a virtual keyboard says which modifiers are held in a message of its own; the compositor does not work it out from the keys
    fn modifiers(&mut self, chord: &Chord, on: bool) {
        self.prime();
        let mask = [(chord.shift, xkb::MOD_NAME_SHIFT), (chord.ctrl, xkb::MOD_NAME_CTRL), (chord.alt, xkb::MOD_NAME_ALT), (chord.meta, xkb::MOD_NAME_LOGO)]
            .iter()
            .filter(|(held, _)| on && *held)
            .fold(0, |m, (_, name)| m | self.keys.mask(name));
        if let Some(vk) = &self.vk {
            vk.modifiers(mask, 0, 0, 0);
            self.c.flush();
        }
    }
}

/// Choose the driver this desktop offers. `want` forces one ("kwin-touch", "kwin-pointer", "wlr-pointer").
pub fn connect(want: Option<&str>, desktop_extent: (u32, u32), origin: (f32, f32)) -> Result<Box<dyn Injector>, String> {
    let c = Conn::new()?;
    let kde = c.has("org_kde_kwin_fake_input");
    let wlr = c.has("zwlr_virtual_pointer_manager_v1");
    drop(c);
    match want {
        Some("kwin-touch") => Ok(Box::new(KwinTouch::connect()?)),
        Some("kwin-pointer") => Ok(Box::new(KwinPointer::connect()?)),
        Some("wlr-pointer") => Ok(Box::new(WlrPointer::connect(desktop_extent, origin)?)),
        Some(other) => Err(format!("unknown input driver \"{other}\"")),
        None if kde => Ok(Box::new(KwinTouch::connect()?)),
        None if wlr => Ok(Box::new(WlrPointer::connect(desktop_extent, origin)?)),
        None => Err("this compositor offers no way to act as a separate pointer (org_kde_kwin_fake_input or zwlr_virtual_pointer_v1); the agent can still draw and write".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_named_key_has_a_code() {
        let mut codes: Vec<u32> = air_core::tools::NAMED_KEYS.iter().map(|n| named_key(n).unwrap_or_else(|| panic!("{n}"))).collect();
        assert_eq!((named_key("f1"), named_key("f10"), named_key("f11")), (Some(59), Some(68), Some(87)));
        codes.sort();
        codes.dedup();
        assert_eq!(codes.len(), air_core::tools::NAMED_KEYS.len(), "two names share a key");
        assert!(named_key("f13").is_none() && named_key("t").is_none());
    }
}
