//! Test helper: carries out the commands of its standard input with the program's own input code, in the session it is started in.
//!
//!     move X Y | click X Y [left|right] [TIMES] | drag X Y X Y | scroll X Y STEPS_RIGHT STEPS_DOWN | key ctrl+t [TIMES] | type TEXT
//!
//! X and Y are pixels of the desktop. It answers every line with `ok` or `error: ...`. The first argument picks the way in
//! (`kwin-pointer`, `kwin-touch`, `wlr-pointer`), as `[agent] input` does in the settings.
fn main() {
    #[cfg(target_os = "linux")]
    {
        use air_core::tools::Chord;
        use air_desktop::wayland::inject::{Injector, connect};
        use std::io::BufRead;
        let nap = |ms: u64| std::thread::sleep(std::time::Duration::from_millis(ms));
        let size: Vec<u32> = std::env::args().skip(2).filter_map(|a| a.parse().ok()).collect();
        let extent = (size.first().copied().unwrap_or(1920), size.get(1).copied().unwrap_or(1080));
        let mut inj: Box<dyn Injector> = connect(std::env::args().nth(1).as_deref(), extent, (0.0, 0.0)).expect("no way to send input");
        println!("ready: {}", inj.name());
        for line in std::io::stdin().lock().lines().map_while(Result::ok) {
            let (cmd, rest) = line.split_once(' ').unwrap_or((&line, ""));
            let words: Vec<&str> = rest.split(' ').collect();
            let n = |i: usize| words.get(i).and_then(|w| w.parse::<f32>().ok()).unwrap_or(0.0);
            let mut result = Ok(());
            match cmd {
                "move" => inj.motion(n(0), n(1)),
                "click" => {
                    let right = words.contains(&"right");
                    for i in 0..words.last().and_then(|w| w.parse::<u32>().ok()).filter(|_| words.len() > 3).unwrap_or(1) {
                        if i > 0 {
                            nap(70);
                        }
                        inj.down(n(0), n(1), right);
                        nap(70);
                        inj.up(n(0), n(1), right);
                    }
                }
                "drag" => {
                    inj.down(n(0), n(1), false);
                    nap(90);
                    for i in 1..=20 {
                        let t = i as f32 / 20.0;
                        inj.motion(n(0) + (n(2) - n(0)) * t, n(1) + (n(3) - n(1)) * t);
                        nap(15);
                    }
                    nap(90);
                    inj.up(n(2), n(3), false);
                }
                "scroll" => {
                    let (dx, dy) = (n(2) as i32, n(3) as i32);
                    for _ in 0..dx.abs().max(dy.abs()) {
                        inj.scroll(n(0), n(1), dx.signum(), dy.signum());
                        nap(35);
                    }
                }
                "key" => match Chord::parse(words[0]) {
                    Ok(c) => {
                        for _ in 0..(n(1) as u32).max(1) {
                            result = inj.press(&c);
                            nap(30);
                        }
                    }
                    Err(e) => result = Err(e),
                },
                "type" => {
                    for c in rest.chars() {
                        if let Err(e) = inj.type_char(c) {
                            result = Err(e);
                        }
                        nap(12);
                    }
                }
                other => result = Err(format!("no such command: {other}")),
            }
            nap(20);
            match result {
                Ok(()) => println!("ok"),
                Err(e) => println!("error: {e}"),
            }
        }
    }
}
