//! The overlay: two click-through layer-shell surfaces on the overlay layer.
//!   companion  bottom-right, bobs gently
//!   cursor     the agent's own cursor, positioned by margins, never touches the real pointer
//! Both have an empty input region, so every click falls through to what is underneath.
use crate::script::{ActionDriver, Phase, Plan, Pose};
use crate::sprite::{PANEL, SPRITE_OFF, Sprite, copy_to_argb8888, cursor_frame, skia};
use crate::wayland::input::AgentInput;
use smithay_client_toolkit::{
    compositor::{CompositorHandler, CompositorState, FrameCallbackData, Region},
    delegate_registry,
    output::{OutputHandler, OutputState},
    registry::{ProvidesRegistryState, RegistryState},
    registry_handlers,
    shell::{
        WaylandSurface,
        wlr_layer::{Anchor, KeyboardInteractivity, Layer, LayerShell, LayerShellHandler, LayerSurface, LayerSurfaceConfigure},
    },
    shm::{Shm, ShmHandler, slot::SlotPool},
};
use std::time::Instant;
use wayland_client::{
    Connection, QueueHandle,
    globals::registry_queue_init,
    protocol::{wl_output, wl_shm, wl_surface},
};

pub const DEFAULT_CURSOR_SVG: &str = include_str!("../../assets/default-cursor.svg");
const COMPANION_SVG: &str = include_str!("../../../../design/companions/svg/01-drift.svg");


pub struct Options {
    pub plan: Plan,
    pub seconds: Option<f32>,
    pub cursor_svg: String,
    pub companion_svg: Option<String>,
    /// tip of the cursor inside the 64x64 sprite
    pub hotspot: (f32, f32),
    pub accent: (u8, u8, u8),
    pub input: Option<Box<dyn AgentInput>>,
    pub no_companion: bool,
}

struct Panel {
    layer: LayerSurface,
    w: u32,
    h: u32,
    configured: bool,
    last_draw: Instant,
}

struct App {
    registry_state: RegistryState,
    output_state: OutputState,
    shm: Shm,
    pool: SlotPool,
    companion: Option<Panel>,
    cursor: Panel,
    cursor_sprite: Sprite,
    companion_sprite: Sprite,
    opts_hotspot: (f32, f32),
    accent: (u8, u8, u8),
    plan: Plan,
    input: Option<Box<dyn AgentInput>>,
    driver: ActionDriver,
    start: Instant,
    end_after: f32,
    exit: bool,
    frames: u32,
    render_us: u128,
}

pub fn run(o: Options) -> Result<(), String> {
    let conn = Connection::connect_to_env().map_err(|e| format!("connect: {e}"))?;
    let (globals, mut queue) = registry_queue_init(&conn).map_err(|e| e.to_string())?;
    let qh = queue.handle();
    let compositor = CompositorState::bind(&globals, &qh).map_err(|e| format!("wl_compositor: {e}"))?;
    let layer_shell = LayerShell::bind(&globals, &qh).map_err(|e| format!("zwlr_layer_shell_v1 missing, this compositor cannot host the overlay with layer-shell: {e}"))?;
    let shm = Shm::bind(&globals, &qh).map_err(|e| format!("wl_shm: {e}"))?;

    let mk_panel = |ns: &str, w: u32, h: u32, anchor: Anchor, margin: (i32, i32, i32, i32)| -> Result<Panel, String> {
        let surface = compositor.create_surface(&qh);
        // empty input region: the surface is never hit by the pointer or by touch
        let empty = Region::new(&compositor).map_err(|e| format!("region: {e}"))?;
        surface.set_input_region(Some(empty.wl_region()));
        let layer = layer_shell.create_layer_surface(&qh, surface, Layer::Overlay, Some(ns), None);
        layer.set_anchor(anchor);
        layer.set_size(w, h);
        layer.set_exclusive_zone(-1);
        layer.set_keyboard_interactivity(KeyboardInteractivity::None);
        layer.set_margin(margin.0, margin.1, margin.2, margin.3);
        layer.commit();
        Ok(Panel { layer, w, h, configured: false, last_draw: Instant::now() })
    };

    let cursor = mk_panel("autumn-air-cursor", PANEL, PANEL, Anchor::TOP | Anchor::LEFT, (-1000, 0, 0, -1000))?;
    let companion = if o.no_companion { None } else { Some(mk_panel("autumn-air-companion", 192, 192, Anchor::BOTTOM | Anchor::RIGHT, (0, 24, 24, 0))?) };

    let cursor_sprite = Sprite::from_svg(&o.cursor_svg)?;
    let companion_sprite = Sprite::from_svg(o.companion_svg.as_deref().unwrap_or(COMPANION_SVG))?;
    let pool = SlotPool::new((PANEL * PANEL * 4 * 2) as usize, &shm).map_err(|e| format!("shm pool: {e}"))?;
    let end_after = o.seconds.unwrap_or(o.plan.duration());

    let mut app = App {
        registry_state: RegistryState::new(&globals),
        output_state: OutputState::new(&globals, &qh),
        shm,
        pool,
        companion,
        cursor,
        cursor_sprite,
        companion_sprite,
        opts_hotspot: o.hotspot,
        accent: o.accent,
        plan: o.plan,
        input: o.input,
        driver: ActionDriver::new(),
        start: Instant::now(),
        end_after,
        exit: false,
        frames: 0,
        render_us: 0,
    };

    while !app.exit {
        queue.blocking_dispatch(&mut app).map_err(|e| format!("dispatch: {e}"))?;
        if app.start.elapsed().as_secs_f32() > app.end_after {
            break;
        }
    }
    if app.frames > 0 {
        println!("OVERLAY frames={} avg_render_us={}", app.frames, app.render_us / app.frames as u128);
    }
    Ok(())
}

impl App {
    fn t(&self) -> f32 {
        self.start.elapsed().as_secs_f32()
    }

    fn act(&mut self, pose: &Pose) {
        let t = self.start.elapsed().as_secs_f32();
        if let Some(input) = self.input.as_mut() {
            self.driver.step(t, pose, input.as_mut());
        }
    }

    fn draw_cursor(&mut self, qh: &QueueHandle<Self>) {
        let t = self.t();
        let pose = self.plan.pose(t);
        let t0 = Instant::now();
        // the picture follows the plan; the real pointer is not asked to move
        let (hx, hy) = self.opts_hotspot;
        let ox = pose.x - (SPRITE_OFF as f32 + hx);
        let oy = pose.y - (SPRITE_OFF as f32 + hy);
        self.cursor.layer.set_margin(oy.round() as i32, 0, 0, ox.round() as i32);

        let pressed = matches!(pose.phase, Phase::Pressed | Phase::Dragging);
        let canvas_pix = cursor_frame(&self.cursor_sprite, pressed, pose.ripple, self.opts_hotspot, self.accent);
        self.render_us += t0.elapsed().as_micros();
        self.frames += 1;
        self.present(true, &canvas_pix, qh);
        self.act(&pose);
    }

    fn draw_companion(&mut self, qh: &QueueHandle<Self>) {
        let Some(p) = self.companion.as_ref() else { return };
        // ~30 fps is plenty for a floating companion and halves the CPU cost
        if p.last_draw.elapsed().as_millis() < 30 {
            p.layer.wl_surface().frame(qh, FrameCallbackData(p.layer.wl_surface().clone()));
            p.layer.commit();
            return;
        }
        let t = self.t();
        let bob = 7.0 * (t * 1.7).sin();
        let tilt = 2.5 * (t * 0.9).sin();
        let (w, h) = (p.w, p.h);
        let tf = skia::Transform::from_rotate_at(tilt, w as f32 / 2.0, h as f32 / 2.0).post_translate(0.0, bob);
        let t0 = Instant::now();
        let pix = self.companion_sprite.render(w, h, tf);
        self.render_us += t0.elapsed().as_micros();
        self.frames += 1;
        self.present(false, &pix, qh);
    }

    fn present(&mut self, cursor: bool, pix: &skia::Pixmap, qh: &QueueHandle<Self>) {
        let panel = if cursor { &self.cursor } else { self.companion.as_ref().unwrap() };
        let (w, h) = (panel.w, panel.h);
        let (buffer, canvas) = self.pool.create_buffer(w as i32, h as i32, (w * 4) as i32, wl_shm::Format::Argb8888).expect("buffer");
        copy_to_argb8888(pix, canvas);
        let surface = panel.layer.wl_surface();
        surface.damage_buffer(0, 0, w as i32, h as i32);
        surface.frame(qh, FrameCallbackData(surface.clone()));
        buffer.attach_to(surface).expect("attach");
        panel.layer.commit();
        if !cursor {
            self.companion.as_mut().unwrap().last_draw = Instant::now();
        }
    }
}

impl CompositorHandler for App {
    fn scale_factor_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: i32) {}
    fn transform_changed(&mut self, _: &Connection, _: &QueueHandle<Self>, _: &wl_surface::WlSurface, _: wl_output::Transform) {}
    fn frame(&mut self, _: &Connection, qh: &QueueHandle<Self>, surface: &wl_surface::WlSurface, _: u32) {
        if surface == self.cursor.layer.wl_surface() {
            self.draw_cursor(qh);
        } else {
            self.draw_companion(qh);
        }
    }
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
        self.exit = true;
    }
    fn configure(&mut self, _: &Connection, qh: &QueueHandle<Self>, layer: &LayerSurface, _: LayerSurfaceConfigure, _: u32) {
        if layer.wl_surface() == self.cursor.layer.wl_surface() {
            if !self.cursor.configured {
                self.cursor.configured = true;
                println!("OVERLAY cursor panel configured");
                self.draw_cursor(qh);
            }
        } else if let Some(c) = self.companion.as_mut() {
            if !c.configured {
                c.configured = true;
                println!("OVERLAY companion panel configured");
                self.draw_companion(qh);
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
    registry_handlers![OutputState];
}
smithay_client_toolkit::delegate_dispatch2!(App);
