//! A scripted agent action, played the same way on every platform:
//! the cursor picture glides to the target, presses, releases (a click), and can drag.
//! The overlay draws it; an input driver (optional) performs the matching real action.

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Phase {
    Idle,
    Gliding,
    Pressed,
    Dragging,
    Released,
}

#[derive(Clone, Copy, Debug)]
pub struct Pose {
    pub x: f32,
    pub y: f32,
    pub phase: Phase,
    /// 0..1 progress of the click ripple, None when no ripple is showing
    pub ripple: Option<f32>,
}

#[derive(Clone, Copy, Debug)]
pub struct Plan {
    pub start: (f32, f32),
    pub target: (f32, f32),
    pub drag_to: Option<(f32, f32)>,
}

fn ease(t: f32) -> f32 {
    let t = t.clamp(0.0, 1.0);
    t * t * (3.0 - 2.0 * t)
}
fn lerp(a: (f32, f32), b: (f32, f32), t: f32) -> (f32, f32) {
    (a.0 + (b.0 - a.0) * t, a.1 + (b.1 - a.1) * t)
}

const GLIDE_END: f32 = 1.2;
const PRESS_END: f32 = 1.45; // a tap: held for 0.25s
const CLICK_END: f32 = 2.2; // ripple fades
const DRAG_START: f32 = 2.6;
const DRAG_END: f32 = 4.0;

impl Plan {
    pub fn pose(&self, t: f32) -> Pose {
        if t < GLIDE_END {
            let p = lerp(self.start, self.target, ease(t / GLIDE_END));
            return Pose { x: p.0, y: p.1, phase: Phase::Gliding, ripple: None };
        }
        if t < PRESS_END {
            return Pose { x: self.target.0, y: self.target.1, phase: Phase::Pressed, ripple: Some(0.0) };
        }
        let at_target = |phase, ripple| Pose { x: self.target.0, y: self.target.1, phase, ripple };
        let Some(to) = self.drag_to else {
            let r = ((t - PRESS_END) / (CLICK_END - PRESS_END)).min(1.0);
            return at_target(if r < 1.0 { Phase::Released } else { Phase::Idle }, (r < 1.0).then_some(r));
        };
        if t < DRAG_START {
            let r = ((t - PRESS_END) / (CLICK_END - PRESS_END)).min(1.0);
            return at_target(if r < 1.0 { Phase::Released } else { Phase::Idle }, (r < 1.0).then_some(r));
        }
        if t < DRAG_START + 0.25 {
            return at_target(Phase::Pressed, Some(0.0));
        }
        if t < DRAG_END {
            let p = lerp(self.target, to, ease((t - DRAG_START - 0.25) / (DRAG_END - DRAG_START - 0.25)));
            return Pose { x: p.0, y: p.1, phase: Phase::Dragging, ripple: None };
        }
        Pose { x: to.0, y: to.1, phase: if t < DRAG_END + 0.4 { Phase::Released } else { Phase::Idle }, ripple: None }
    }

    pub fn duration(&self) -> f32 {
        if self.drag_to.is_some() { DRAG_END + 1.0 } else { CLICK_END + 0.8 }
    }
}

/// Turns the cursor's phase changes into real input, identically on every platform:
/// entering Pressed sends "down", leaving it sends "up", and Dragging sends "motion" each frame.
pub struct ActionDriver {
    prev: Phase,
}

impl ActionDriver {
    pub fn new() -> Self {
        Self { prev: Phase::Idle }
    }

    pub fn step(&mut self, t: f32, pose: &Pose, input: &mut dyn crate::input::AgentInput) {
        let (x, y) = (pose.x, pose.y);
        match (self.prev, pose.phase) {
            (Phase::Gliding | Phase::Released | Phase::Idle, Phase::Pressed) => {
                println!("ACT t={t:.2} {} down {x:.0} {y:.0}", input.name());
                input.down(x, y);
            }
            (Phase::Pressed | Phase::Dragging, Phase::Released | Phase::Idle) => {
                println!("ACT t={t:.2} {} up {x:.0} {y:.0}", input.name());
                input.up(x, y);
            }
            (_, Phase::Dragging) => input.motion(x, y),
            _ => {}
        }
        self.prev = pose.phase;
    }
}

impl Default for ActionDriver {
    fn default() -> Self {
        Self::new()
    }
}
