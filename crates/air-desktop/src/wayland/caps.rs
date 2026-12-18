//! `air-desktop caps`: what can this compositor do for Autumn Air, and which path will be used.
use wayland_client::{
    Connection, Dispatch, QueueHandle,
    globals::{GlobalListContents, registry_queue_init},
    protocol::wl_registry,
};

struct S;
impl Dispatch<wl_registry::WlRegistry, GlobalListContents> for S {
    fn event(_: &mut Self, _: &wl_registry::WlRegistry, _: wl_registry::Event, _: &GlobalListContents, _: &Connection, _: &QueueHandle<Self>) {}
}

pub struct Caps {
    pub desktop: String,
    pub globals: Vec<(String, u32)>,
}

impl Caps {
    pub fn probe() -> Result<Self, String> {
        let conn = Connection::connect_to_env().map_err(|e| format!("no Wayland compositor: {e}"))?;
        let (globals, _q) = registry_queue_init::<S>(&conn).map_err(|e| e.to_string())?;
        let mut g: Vec<(String, u32)> = globals.contents().with_list(|l| l.iter().map(|g| (g.interface.clone(), g.version)).collect());
        g.sort();
        let desktop = std::env::var("XDG_CURRENT_DESKTOP").unwrap_or_default();
        Ok(Self { desktop, globals: g })
    }
    pub fn has(&self, name: &str) -> Option<u32> {
        self.globals.iter().find(|(n, _)| n == name).map(|(_, v)| *v)
    }
}

pub fn report() -> Result<(), String> {
    let c = Caps::probe()?;
    let row = |label: &str, iface: &str| match c.has(iface) {
        Some(v) => println!("  [yes] {label:<34} {iface} v{v}"),
        None => println!("  [ no] {label:<34} {iface}"),
    };
    println!("desktop: {}", if c.desktop.is_empty() { "(unset)" } else { &c.desktop });
    println!("overlay");
    row("always-on-top overlay surface", "zwlr_layer_shell_v1");
    row("fractional scale (sharp on HiDPI)", "wp_fractional_scale_manager_v1");
    row("viewporter", "wp_viewporter");
    println!("input without hijacking the user's pointer");
    row("KDE fake input (touch since v2)", "org_kde_kwin_fake_input");
    row("wlroots virtual pointer", "zwlr_virtual_pointer_manager_v1");
    row("wlroots virtual keyboard", "zwp_virtual_keyboard_manager_v1");
    println!("watching the user");
    row("idle / input activity", "ext_idle_notifier_v1");
    row("screen copy (wlroots)", "zwlr_screencopy_manager_v1");
    row("screen copy (ext)", "ext_image_copy_capture_manager_v1");
    println!("plan");
    let overlay = if c.has("zwlr_layer_shell_v1").is_some() {
        "layer-shell overlay layer, empty input region"
    } else if c.desktop.to_lowercase().contains("gnome") {
        "no layer-shell: GNOME Shell extension, or an XWayland override-redirect window"
    } else {
        "no layer-shell: XWayland override-redirect window if Xwayland is running"
    };
    let input = if c.has("org_kde_kwin_fake_input").is_some() {
        "touch through fake_input (pointer stays the user's), portal RemoteDesktop as the portable path"
    } else if c.has("zwlr_virtual_pointer_manager_v1").is_some() {
        "wlroots offers a virtual pointer but no virtual touch: prefer AT-SPI actions, else lend the pointer and give it back"
    } else {
        "portal RemoteDesktop (touch), else AT-SPI actions"
    };
    println!("  overlay: {overlay}");
    println!("  input:   {input}");
    Ok(())
}
