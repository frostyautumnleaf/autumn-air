//! Speech to text, or its absence: `air-speech` (the microphone and Whisper) is a build feature, on by default.
//! A build for a server with no desktop (`--no-default-features`) leaves it out, and with it the need for the
//! sound system's development files (ALSA) on that PC.
#[cfg(feature = "speech")]
pub use air_speech::{Input, SpeechHandle, microphones, start};

#[cfg(not(feature = "speech"))]
pub use stub::*;

#[cfg(not(feature = "speech"))]
mod stub {
    use air_core::config::SpeechCfg;
    use air_core::paths::Paths;
    use std::path::PathBuf;
    use std::sync::{Arc, Mutex};

    #[allow(dead_code)]
    pub enum Input {
        Wav(PathBuf),
        Microphone(String),
    }

    pub struct SpeechStatus {
        pub text: Mutex<String>,
    }

    pub struct SpeechHandle {
        pub status: Arc<SpeechStatus>,
    }

    impl SpeechHandle {
        pub fn stop(&mut self) {}
    }

    pub fn microphones() -> Vec<String> {
        vec![]
    }

    pub fn start<C, I>(_cfg: &SpeechCfg, _paths: &Paths, _clock: C, _inbox: I, _input: Input) -> SpeechHandle {
        log::warn!("this build has no speech support (it was built without the speech feature)");
        SpeechHandle { status: Arc::new(SpeechStatus { text: Mutex::new("this build cannot listen".into()) }) }
    }
}
