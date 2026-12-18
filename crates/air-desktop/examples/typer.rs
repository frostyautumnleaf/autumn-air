//! Test helper: types its arguments through a wlroots virtual keyboard ("--enter" presses Enter at the end).
fn main() {
    #[cfg(target_os = "linux")]
    {
        use air_desktop::wayland::inject::Injector;
        let mut inj = air_desktop::wayland::inject::WlrPointer::connect((1280, 720), (0.0, 0.0)).expect("virtual devices");
        std::thread::sleep(std::time::Duration::from_millis(500));
        let args: Vec<String> = std::env::args().skip(1).collect();
        let enter = args.iter().any(|a| a == "--enter");
        let text: Vec<&String> = args.iter().filter(|a| *a != "--enter").collect();
        let text = text.iter().map(|s| s.as_str()).collect::<Vec<_>>().join(" ");
        for c in text.chars() {
            inj.type_char(c).unwrap();
            std::thread::sleep(std::time::Duration::from_millis(15));
        }
        if enter {
            inj.type_char('\n').unwrap();
        }
        std::thread::sleep(std::time::Duration::from_millis(300));
    }
}
