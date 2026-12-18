//! Test helper: holds a virtual pointer and keyboard open so a headless compositor's seat has input
//! capabilities (sway with no devices offers none, and clients then get no pointer at all).
fn main() {
    #[cfg(target_os = "linux")]
    {
        let _inj = air_desktop::wayland::inject::WlrPointer::connect((1280, 720), (0.0, 0.0)).expect("virtual devices");
        eprintln!("seatkeeper: virtual pointer and keyboard are up");
        loop {
            std::thread::sleep(std::time::Duration::from_secs(3600));
        }
    }
}
