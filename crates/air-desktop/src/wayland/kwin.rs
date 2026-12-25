//! KDE Plasma: the companion stays out of the pictures the agent gets.
//!
//! KWin draws a screen stream separately from the screen itself and leaves out the windows marked `excludeFromCapture` (KWin 6.6 and newer):
//! what is behind such a window is drawn in the stream, and the user's own screen does not change. No Wayland protocol lets a program mark its
//! own window, but KWin runs small scripts it is given over D-Bus, and a script can. The script stays loaded while the agent watches, because the
//! companion's surface is made anew when it moves to another monitor.
//!
//! KWin sends a picture when something was redrawn. It counts the redraws of a marked window too (6.6 to 6.8 do), so the companion keeps the pictures of a
//! still screen coming as before; `examples/companioncheck.rs` checks that together with the rest.
//!
//! The mark counts for every screenshot and recording on this PC, not only for the agent's, so it is there only while the agent watches.
use super::COMPANION_HIDDEN;
use ashpd::zbus::{self, Connection, MessageStream, export::futures_core::Stream, message::Type};
use std::pin::Pin;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tokio::sync::Mutex;

/// how many captures want the companion hidden (two for a moment when the agent changes monitors)
static USERS: Mutex<u32> = Mutex::const_new(0);

/// `ours(w)`: the companion's window. Both windows of the program are layer-shell surfaces of this process (KWin keeps those out of the taskbar, the
/// pager and the switcher), and only the stage, with the agent's cursor, text boxes and drawings, covers the whole monitor.
const OURS: &str = r#"
function ours(w) {
    if (w.pid !== PID || !w.skipTaskbar || !w.skipPager || !w.skipSwitcher || !w.output) return false;
    const o = w.output.geometry, g = w.frameGeometry;
    return g.width < o.width - 2 || g.height < o.height - 2;
}
function answer(s) { callDBus("CALLER", "/", "org.autumn_air.KWin", "Answer", s); }
"#;
const HIDE: &str = r#"
function hide(w) { if (ours(w)) w.excludeFromCapture = true; }
const all = workspace.windowList();
workspace.windowAdded.connect(hide);
all.forEach(hide);
answer(all.some(w => w.excludeFromCapture !== undefined) ? "ok " + all.filter(w => ours(w) && w.excludeFromCapture).length : "old");
"#;
const SHOW: &str = r#"
workspace.windowList().filter(ours).forEach(w => { w.excludeFromCapture = false; });
answer("ok");
"#;

/// Take the companion out of every capture of the screen until `show`. Err: why this desktop cannot (the companion then stays in the pictures).
pub async fn hide() -> Result<(), String> {
    let mut users = USERS.lock().await;
    if *users == 0 {
        match within(run("hide", HIDE, true)).await?.as_str() {
            "old" => {
                let _ = within(unload("hide")).await;
                return Err("this KWin cannot leave a window out of a capture (Plasma 6.6 and newer can)".into());
            }
            a => log::info!("the companion is left out of the agent's pictures (KWin: {a})"),
        }
        COMPANION_HIDDEN.store(true, Ordering::Relaxed);
    }
    *users += 1;
    Ok(())
}

/// The capture that called `hide` is over. The last one puts the companion back into screenshots and recordings.
pub async fn show() {
    let mut users = USERS.lock().await;
    *users = users.saturating_sub(1);
    if *users == 0 {
        COMPANION_HIDDEN.store(false, Ordering::Relaxed);
        let _ = within(unload("hide")).await;
        if let Err(e) = within(run("show", SHOW, false)).await {
            log::warn!("the companion may still be missing from screenshots and recordings: {e}");
        }
    }
}

async fn within<T>(f: impl Future<Output = Result<T, String>>) -> Result<T, String> {
    tokio::time::timeout(Duration::from_secs(4), f).await.unwrap_or_else(|_| Err("KWin did not answer".into()))
}

fn plugin(what: &str) -> String {
    format!("autumn-air-{what}-companion-{}", std::process::id())
}

async fn call<B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType>(c: &Connection, path: &str, iface: &str, method: &str, body: &B) -> Result<zbus::Message, String> {
    c.call_method(Some("org.kde.KWin"), path, Some(iface), method, body).await.map_err(|e| format!("KWin's {method}: {e}"))
}

async fn unload(what: &str) -> Result<(), String> {
    let c = Connection::session().await.map_err(|e| e.to_string())?;
    call(&c, "/Scripting", "org.kde.kwin.Scripting", "unloadScript", &(plugin(what),)).await.map(|_| ())
}

/// Run a script in KWin and wait for its answer; `keep` leaves it loaded.
async fn run(what: &str, body: &str, keep: bool) -> Result<String, String> {
    let c = Connection::session().await.map_err(|e| e.to_string())?;
    let mut inbox = MessageStream::from(&c);
    let me = c.unique_name().ok_or("no name on the session bus")?.to_string();
    let js = format!("{OURS}{body}").replace("PID", &std::process::id().to_string()).replace("CALLER", &me);
    // KWin reads a script from a file
    let dir = std::env::var_os("XDG_RUNTIME_DIR").map(Into::into).unwrap_or_else(std::env::temp_dir);
    let file = dir.join(format!("{}.js", plugin(what)));
    std::fs::write(&file, js).map_err(|e| format!("{}: {e}", file.display()))?;
    let answer = async {
        let msg = call(&c, "/Scripting", "org.kde.kwin.Scripting", "loadScript", &(file.to_string_lossy(), plugin(what))).await?;
        let id: i32 = msg.body().deserialize().map_err(|e| e.to_string())?;
        if id < 0 {
            return Err("KWin did not load the script".to_string());
        }
        // KWin numbers scripts by how many there are, so a number can be taken twice when other programs load and unload theirs; the call then reaches
        // the other script (which already runs, so nothing happens). `start` runs every loaded script that does not run yet.
        let _ = call(&c, &format!("/Scripting/Script{id}"), "org.kde.kwin.Script", "run", &()).await;
        if let Ok(a) = tokio::time::timeout(Duration::from_millis(700), next_answer(&mut inbox)).await {
            return a;
        }
        call(&c, "/Scripting", "org.kde.kwin.Scripting", "start", &()).await?;
        tokio::time::timeout(Duration::from_secs(2), next_answer(&mut inbox)).await.unwrap_or_else(|_| Err("KWin did not run the script".into()))
    }
    .await;
    let _ = std::fs::remove_file(&file);
    if !keep || answer.is_err() {
        let _ = call(&c, "/Scripting", "org.kde.kwin.Scripting", "unloadScript", &(plugin(what),)).await;
    }
    answer
}

/// what the script said with `answer`
async fn next_answer(inbox: &mut MessageStream) -> Result<String, String> {
    loop {
        let msg = std::future::poll_fn(|cx| Pin::new(&mut *inbox).poll_next(cx)).await.ok_or("the session bus went away")?.map_err(|e| e.to_string())?;
        let h = msg.header();
        if msg.message_type() == Type::MethodCall && h.interface().is_some_and(|i| i.as_str() == "org.autumn_air.KWin") {
            return msg.body().deserialize::<String>().map_err(|e| e.to_string());
        }
    }
}
