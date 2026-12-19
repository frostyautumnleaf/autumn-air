//! The local network: what counts as "local", this PC's local addresses, and the few words a
//! server (`autumn-air --server`) and a client (the Connect button) say to each other.
//!
//! A server shares its model with other PCs of the same network, and only with them: it listens on
//! its local addresses and refuses every peer that is not one. A client likewise refuses to send
//! its screen to an address that is not local.
use serde::{Deserialize, Serialize};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, ToSocketAddrs};

/// the port a server listens on unless told otherwise (Strata itself uses 18765 on 127.0.0.1)
pub const DEFAULT_PORT: u16 = 18766;

/// the protocol the server and the client speak; the client refuses a server that speaks another
pub const PROTOCOL: u32 = 1;

/// Is this a local network address: 10.x, 172.16-31.x, 192.168.x, link-local, loopback, or the
/// IPv6 kinds of those (fc00::/7, fe80::/10)?
pub fn is_lan(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(a) => a.is_private() || a.is_loopback() || a.is_link_local(),
        IpAddr::V6(a) => {
            if let Some(v4) = a.to_ipv4_mapped() {
                return is_lan(IpAddr::V4(v4));
            }
            let s = a.segments()[0];
            a.is_loopback() || (s & 0xfe00) == 0xfc00 || (s & 0xffc0) == 0xfe80
        }
    }
}

/// The IPv4 addresses of this PC that are local network addresses (loopback included).
#[cfg(unix)]
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    let mut out = vec![];
    unsafe {
        let mut list: *mut libc::ifaddrs = std::ptr::null_mut();
        if libc::getifaddrs(&mut list) != 0 {
            return out;
        }
        let mut cur = list;
        while !cur.is_null() {
            let ifa = &*cur;
            let name = std::ffi::CStr::from_ptr(ifa.ifa_name).to_string_lossy().to_string();
            if !ifa.ifa_addr.is_null() && (*ifa.ifa_addr).sa_family as i32 == libc::AF_INET && ifa.ifa_flags & libc::IFF_UP as u32 != 0 && !is_virtual(&name) {
                let sin = &*(ifa.ifa_addr as *const libc::sockaddr_in);
                let ip = Ipv4Addr::from(u32::from_be(sin.sin_addr.s_addr));
                if is_lan(IpAddr::V4(ip)) {
                    out.push(ip);
                }
            }
            cur = ifa.ifa_next;
        }
        libc::freeifaddrs(list);
    }
    out.sort();
    out.dedup();
    out
}

/// The networks of containers and virtual machines on this PC (Docker, libvirt, ...) are not the local network
/// other PCs are on; the server leaves them alone.
pub fn is_virtual(interface: &str) -> bool {
    ["docker", "br-", "veth", "virbr", "vmnet", "vboxnet", "lxc", "lxd", "podman", "cni", "flannel", "cali", "pterodactyl", "tun", "tap", "wg", "zt"].iter().any(|p| interface.starts_with(p))
}

#[cfg(not(unix))]
pub fn lan_addresses() -> Vec<Ipv4Addr> {
    vec![Ipv4Addr::LOCALHOST]
}

/// What the user typed for a server ("192.168.1.20", "192.168.1.20:18766", "http://pc.local") as
/// the address to connect to. Only a local address is accepted.
pub fn parse_server(text: &str) -> Result<SocketAddr, String> {
    let t = text.trim().trim_start_matches("http://").trim_start_matches("https://").trim_end_matches('/');
    if t.is_empty() {
        return Err("Type the address of the PC that runs the server, for example 192.168.1.20.".into());
    }
    let with_port = if t.parse::<SocketAddr>().is_ok() {
        t.to_string()
    } else if let Ok(ip) = t.parse::<IpAddr>() {
        SocketAddr::new(ip, DEFAULT_PORT).to_string()
    } else if t.matches(':').count() == 1 && t.rsplit(':').next().is_some_and(|p| p.parse::<u16>().is_ok()) {
        t.to_string()
    } else {
        format!("{t}:{DEFAULT_PORT}")
    };
    let addrs: Vec<SocketAddr> = with_port.to_socket_addrs().map_err(|_| format!("\"{t}\" is not an address I can find. Use the local IP of the server PC, like 192.168.1.20."))?.collect();
    if addrs.is_empty() {
        return Err(format!("\"{t}\" is not an address I can find."));
    }
    // an IPv4 address first: that is what the server listens on
    let pick = addrs.iter().find(|a| a.is_ipv4()).or(addrs.first()).copied().unwrap();
    if !addrs.iter().all(|a| is_lan(a.ip())) {
        return Err(format!("{} is not on your local network. Autumn Air only connects to PCs on the local network (addresses like 192.168.x.x or 10.x.x.x), because it sends them your screen.", pick.ip()));
    }
    Ok(pick)
}

/// the answer of `GET /autumn/info`: who is there and what it offers
#[derive(Clone, Debug, Serialize, Deserialize, PartialEq)]
pub struct Info {
    pub program: String,
    pub protocol: u32,
    pub version: String,
    /// the model's name as the backend knows it (what requests ask for)
    pub model: String,
    /// the model's file name, for people
    pub label: String,
    /// tokens of context the backend keeps: the client trims its history to this
    pub context: u32,
    pub kv: String,
    /// another PC is using the server now
    pub busy: bool,
    /// the caller is the PC that is using it
    pub you: bool,
    /// the model is a Gemma 4: it reads each frame as a picture, so the client sends a few frames a step, not a dozen (an older server says false)
    #[serde(default)]
    pub gemma: bool,
    /// the model is Muse-Glimmer (it too reads each frame as a picture, of 28-pixel cells); `gemma` is true then as well, for an older client
    #[serde(default)]
    pub muse: bool,
    /// frames the client may send in one step (0: its own default)
    #[serde(default)]
    pub frames: u32,
}

/// The settings of a server that a client may change (`GET` and `POST /autumn/settings`). They are the server's own: its model,
/// its adapter, how much it keeps in mind and which cards it uses. The client's screen, video and voice settings stay on the client.
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerSettings {
    /// the GGUF the server runs (a path on the server PC)
    pub model: String,
    /// the LoRA adapter loaded with it; empty = none
    pub lora: String,
    pub context: u32,
    /// KV cache type: fp8, fp16, fp4
    pub kv: String,
    /// the cards: `auto`, `all`, `1` or `0,1,2`
    pub gpus: String,
    /// prompt tokens read at a time: `auto` or a number
    pub prefill: String,
    /// Qwen4: words guessed ahead (Gemma 4 uses its own drafter when one is next to the model)
    pub draft: u32,
    /// how the model is cut over several cards: `auto` or `17,34`
    pub layer_split: String,
    /// frames the client sends per step, an even number; 0 = automatic. A slow server answers faster with fewer
    pub frames: u32,
}

/// something the server can be told to use: a model or an adapter on its disk
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ServerChoice {
    pub path: String,
    pub label: String,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
pub struct ServerCard {
    pub index: u32,
    pub name: String,
    pub mib: u32,
}

/// the answer of `GET /autumn/settings`: the saved settings, what they can be set to, and what the server is doing
#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
pub struct ServerView {
    /// the saved settings (they apply when the server restarts)
    pub settings: ServerSettings,
    /// the settings the running model was started with
    pub running: ServerSettings,
    pub models: Vec<ServerChoice>,
    pub loras: Vec<ServerChoice>,
    pub cards: Vec<ServerCard>,
    /// `ready`, `restarting` (loading the model) or `failed` (the last start did not work: `detail` says why)
    pub status: String,
    pub detail: String,
    /// seconds since the restart began
    pub secs: u32,
}

impl ServerSettings {
    /// the words `--gpus` takes, checked
    pub fn check(&self) -> Result<(), String> {
        crate::config::Gpus::parse(&self.gpus)?;
        if !["fp4", "fp8", "fp16"].contains(&self.kv.as_str()) {
            return Err(format!("KV cache type \"{}\": use fp4, fp8 or fp16", self.kv));
        }
        if !(2048..=1_048_576).contains(&self.context) {
            return Err(format!("context size {}: use 2048 to 1048576 tokens", self.context));
        }
        if self.prefill != "auto" && self.prefill.parse::<u32>().map(|n| !(64..=65536).contains(&n)).unwrap_or(true) {
            return Err(format!("prompt chunk \"{}\": use auto or a number from 64 to 65536", self.prefill));
        }
        if self.draft > 16 {
            return Err("draft words: use 0 to 16".into());
        }
        if self.frames > 64 || self.frames % 2 == 1 {
            return Err(format!("frames per step {}: use 0 (automatic) or an even number up to 64", self.frames));
        }
        let split = self.layer_split.trim();
        if split != "auto" && (split.is_empty() || !split.split(',').all(|n| n.trim().parse::<u32>().is_ok())) {
            return Err(format!("layer split \"{split}\": use auto or the first layer of each later card, like 17,34"));
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_and_not() {
        for ok in ["192.168.1.20", "10.0.0.5", "172.16.3.4", "172.31.255.1", "169.254.1.1", "127.0.0.1", "::1", "fd00::1", "fe80::1", "::ffff:192.168.0.2"] {
            assert!(is_lan(ok.parse().unwrap()), "{ok}");
        }
        for no in ["8.8.8.8", "172.32.0.1", "100.64.0.1", "1.1.1.1", "2001:4860:4860::8888", "::ffff:8.8.8.8"] {
            assert!(!is_lan(no.parse().unwrap()), "{no}");
        }
    }

    #[test]
    fn an_older_server_does_not_say_what_model_it_has() {
        let old = r#"{"program":"autumn-air","protocol":1,"version":"0.1.0","model":"m","label":"m","context":1,"kv":"fp8","busy":false,"you":false}"#;
        assert!(!serde_json::from_str::<Info>(old).unwrap().gemma);
        let new = old.replace("\"you\":false", "\"you\":false,\"gemma\":true");
        assert!(serde_json::from_str::<Info>(&new).unwrap().gemma);
    }

    #[test]
    fn server_settings_are_checked() {
        let ok = ServerSettings { model: "m.gguf".into(), context: 32768, kv: "fp16".into(), gpus: "0,1".into(), prefill: "2048".into(), draft: 3, layer_split: "17,34".into(), ..Default::default() };
        assert!(ok.check().is_ok());
        assert!(ServerSettings { kv: "fp32".into(), ..ok.clone() }.check().is_err());
        assert!(ServerSettings { gpus: "x".into(), ..ok.clone() }.check().is_err());
        assert!(ServerSettings { context: 10, ..ok.clone() }.check().is_err());
        assert!(ServerSettings { prefill: "huge".into(), ..ok.clone() }.check().is_err());
        assert!(ServerSettings { layer_split: "a".into(), ..ok.clone() }.check().is_err());
        assert!(ServerSettings { frames: 3, ..ok.clone() }.check().is_err());
        assert!(ServerSettings { frames: 4, ..ok.clone() }.check().is_ok());
        assert!(ServerSettings { prefill: "auto".into(), layer_split: "auto".into(), ..ok }.check().is_ok());
    }

    #[test]
    fn typed_addresses() {
        assert_eq!(parse_server("192.168.1.20").unwrap(), "192.168.1.20:18766".parse().unwrap());
        assert_eq!(parse_server(" http://192.168.1.20:9000/ ").unwrap(), "192.168.1.20:9000".parse().unwrap());
        assert_eq!(parse_server("10.1.2.3:1").unwrap().port(), 1);
        assert_eq!(parse_server("127.0.0.1").unwrap().port(), DEFAULT_PORT);
        assert!(parse_server("8.8.8.8").unwrap_err().contains("local network"));
        assert!(parse_server("8.8.8.8:18766").unwrap_err().contains("local network"));
        assert!(parse_server("").is_err());
        assert!(parse_server("   ").is_err());
    }

    #[test]
    fn container_networks_are_not_the_lan() {
        for v in ["docker0", "br-1a2b3c", "veth12ab", "virbr0", "podman1"] {
            assert!(is_virtual(v), "{v}");
        }
        for r in ["lo", "enp5s0", "eth0", "wlan0", "wlp3s0", "eno1"] {
            assert!(!is_virtual(r), "{r}");
        }
    }

    #[test]
    fn this_pc_has_loopback() {
        #[cfg(unix)]
        assert!(lan_addresses().contains(&Ipv4Addr::LOCALHOST));
    }
}
