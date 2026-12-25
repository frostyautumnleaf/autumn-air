//! Windows: a layered, click-through, always-on-top overlay and touch injection.
//!
//! Touch injection (`InjectTouchInput`) is a synthetic touch device, not the mouse, so the visible
//! cursor should stay with the user. Microsoft's notes say touch input can still update the
//! logical cursor position, so check on real hardware that the user's cursor does not jump.
//! Limits: needs Windows 8+; windows of elevated processes probably need UIAccess (not confirmed);
//! touch drags pan/scroll in many apps instead of selecting text.
//! Compile-checked from Linux only. Never run on Windows: treat it as a starting point.
use crate::input::AgentInput;
use crate::sprite::{PANEL, SPRITE_OFF, Sprite, copy_to_argb8888, cursor_frame, skia};
use crate::script::{ActionDriver, Phase, Plan};
use std::{ffi::c_void, time::Instant};
use windows::{
    Win32::{
        Foundation::{COLORREF, HINSTANCE, HWND, LPARAM, LRESULT, POINT, RECT, SIZE, WPARAM},
        Graphics::Gdi::*,
        System::LibraryLoader::GetModuleHandleW,
        UI::{
            HiDpi::{DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2, SetProcessDpiAwarenessContext},
            Input::Pointer::*,
            WindowsAndMessaging::*,
        },
    },
    core::w,
};

/// Make coordinates physical pixels, the same space SendInput and touch injection use.
pub fn set_dpi_aware() {
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
    }
}

pub struct TouchInput;

impl TouchInput {
    pub fn new() -> Result<Self, String> {
        unsafe { InitializeTouchInjection(1, TOUCH_FEEDBACK_NONE) }.map_err(|e| format!("InitializeTouchInjection: {e}"))?;
        Ok(Self)
    }

    fn send(&mut self, x: f32, y: f32, flags: POINTER_FLAGS) {
        let (px, py) = (x.round() as i32, y.round() as i32);
        let mut c = POINTER_TOUCH_INFO::default();
        c.pointerInfo.pointerType = PT_TOUCH;
        c.pointerInfo.pointerId = 0;
        c.pointerInfo.ptPixelLocation = POINT { x: px, y: py };
        c.pointerInfo.pointerFlags = flags;
        c.touchFlags = TOUCH_FLAG_NONE;
        c.touchMask = TOUCH_MASK_CONTACTAREA | TOUCH_MASK_ORIENTATION | TOUCH_MASK_PRESSURE;
        c.rcContact = RECT { left: px - 2, top: py - 2, right: px + 2, bottom: py + 2 };
        c.orientation = 90;
        c.pressure = 32000;
        if let Err(e) = unsafe { InjectTouchInput(&[c]) } {
            eprintln!("InjectTouchInput: {e}");
        }
    }
}

impl AgentInput for TouchInput {
    fn name(&self) -> &'static str {
        "windows-touch"
    }
    fn down(&mut self, x: f32, y: f32) {
        self.send(x, y, POINTER_FLAG_DOWN | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT);
    }
    fn motion(&mut self, x: f32, y: f32) {
        self.send(x, y, POINTER_FLAG_UPDATE | POINTER_FLAG_INRANGE | POINTER_FLAG_INCONTACT);
    }
    fn up(&mut self, x: f32, y: f32) {
        self.send(x, y, POINTER_FLAG_UP);
    }
}

unsafe extern "system" fn wndproc(hwnd: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
    match msg {
        // belt and braces on top of WS_EX_TRANSPARENT: never claim a hit
        WM_NCHITTEST => LRESULT(HTTRANSPARENT as isize),
        WM_MOUSEACTIVATE => LRESULT(MA_NOACTIVATE as isize),
        _ => unsafe { DefWindowProcW(hwnd, msg, wp, lp) },
    }
}

/// One click-through layered window with per-pixel alpha.
pub struct Overlay {
    hwnd: HWND,
    screen_dc: HDC,
    mem_dc: HDC,
    bits: *mut u8,
    w: i32,
    h: i32,
}

impl Overlay {
    /// `hide_from_capture`: keep this window out of screenshots and screen recordings (WDA_EXCLUDEFROMCAPTURE, Windows 10 2004 and newer; the
    /// capture shows what is behind it). Only for a window of its own for the companion: the model has to see its cursor, text boxes and
    /// drawings. An older Windows would paint the window black in the capture, so leave the companion in the pictures there.
    pub fn new(w: u32, h: u32, hide_from_capture: bool) -> Result<Self, String> {
        let (w, h) = (w as i32, h as i32);
        unsafe {
            let hinst: HINSTANCE = GetModuleHandleW(None).map_err(|e| e.to_string())?.into();
            let class = w!("AutumnAirOverlay");
            let wc = WNDCLASSW { lpfnWndProc: Some(wndproc), hInstance: hinst, lpszClassName: class, ..Default::default() };
            RegisterClassW(&wc);
            let ex = WS_EX_LAYERED | WS_EX_TRANSPARENT | WS_EX_TOPMOST | WS_EX_TOOLWINDOW | WS_EX_NOACTIVATE;
            let hwnd = CreateWindowExW(ex, class, w!("Autumn Air"), WS_POPUP, 0, 0, w, h, None, None, Some(hinst), None).map_err(|e| format!("CreateWindowExW: {e}"))?;
            if hide_from_capture {
                let _ = SetWindowDisplayAffinity(hwnd, WDA_EXCLUDEFROMCAPTURE);
            }
            let screen_dc = GetDC(None);
            let mem_dc = CreateCompatibleDC(Some(screen_dc));
            let bmi = BITMAPINFO {
                bmiHeader: BITMAPINFOHEADER { biSize: std::mem::size_of::<BITMAPINFOHEADER>() as u32, biWidth: w, biHeight: -h, biPlanes: 1, biBitCount: 32, biCompression: BI_RGB.0, ..Default::default() },
                ..Default::default()
            };
            let mut bits: *mut c_void = std::ptr::null_mut();
            let bmp = CreateDIBSection(Some(mem_dc), &bmi, DIB_RGB_COLORS, &mut bits, None, 0).map_err(|e| format!("CreateDIBSection: {e}"))?;
            SelectObject(mem_dc, bmp.into());
            let _ = ShowWindow(hwnd, SW_SHOWNOACTIVATE);
            Ok(Self { hwnd, screen_dc, mem_dc, bits: bits as *mut u8, w, h })
        }
    }

    /// Draw `pix` (premultiplied) with the window's top-left at screen (x, y).
    pub fn show(&mut self, x: i32, y: i32, pix: &skia::Pixmap) {
        // a 32bpp DIB is premultiplied BGRA, exactly what copy_to_argb8888 writes
        let dst = unsafe { std::slice::from_raw_parts_mut(self.bits, (self.w * self.h * 4) as usize) };
        copy_to_argb8888(pix, dst);
        let pos = POINT { x, y };
        let size = SIZE { cx: self.w, cy: self.h };
        let src = POINT { x: 0, y: 0 };
        let blend = BLENDFUNCTION { BlendOp: AC_SRC_OVER as u8, BlendFlags: 0, SourceConstantAlpha: 255, AlphaFormat: AC_SRC_ALPHA as u8 };
        let _ = unsafe { UpdateLayeredWindow(self.hwnd, Some(self.screen_dc), Some(&pos), Some(&size), Some(self.mem_dc), Some(&src), COLORREF(0), Some(&blend), ULW_ALPHA) };
    }

    /// Drain window messages. Returns false once the window was closed.
    pub fn pump(&self) -> bool {
        unsafe {
            let mut msg = MSG::default();
            while PeekMessageW(&mut msg, None, 0, 0, PM_REMOVE).as_bool() {
                if msg.message == WM_QUIT {
                    return false;
                }
                let _ = TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        true
    }
}

/// Play one scripted action: the picture glides and clicks, the touch device does the real thing.
pub fn run_demo(plan: Plan, seconds: Option<f32>, cursor_svg: &str, hotspot: (f32, f32), accent: (u8, u8, u8), mut input: Option<Box<dyn AgentInput>>) -> Result<(), String> {
    set_dpi_aware();
    let art = Sprite::from_svg(cursor_svg)?;
    let mut overlay = Overlay::new(PANEL, PANEL, false)?;
    let mut driver = ActionDriver::new();
    let (start, end) = (Instant::now(), seconds.unwrap_or(plan.duration()));
    while overlay.pump() {
        let t = start.elapsed().as_secs_f32();
        if t > end {
            break;
        }
        let pose = plan.pose(t);
        let frame = cursor_frame(&art, matches!(pose.phase, Phase::Pressed | Phase::Dragging), pose.ripple, hotspot, accent);
        overlay.show((pose.x - (SPRITE_OFF as f32 + hotspot.0)).round() as i32, (pose.y - (SPRITE_OFF as f32 + hotspot.1)).round() as i32, &frame);
        if let Some(i) = input.as_mut() {
            driver.step(t, &pose, i.as_mut());
        }
        std::thread::sleep(std::time::Duration::from_millis(8));
    }
    Ok(())
}
