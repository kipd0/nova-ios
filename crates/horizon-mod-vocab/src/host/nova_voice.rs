//! Nova's optional client-only voice I/O. No Minecraft voice protocol is implemented here.
#![allow(unused_variables)]

/// Client-side voice primitives available through the generated native and WASM host boundary.
#[horizon_mod_api_macros::host_area]
pub trait NovaVoiceClientHost {
    /// Side: client.
    /// UUID and feet position of each tracked remote player in the current play session.
    /// Includes unlisted players; empty outside a joined external server. No network request.
    #[access(ClientSetup)]
    fn nova_voice_players(&self) -> Vec<(u128, [f64; 3])>;
    /// Side: client.
    /// Begin or poll a connected UDP socket for this mod. Returns false while DNS is pending.
    /// The optional game port requests Minecraft SRV resolution of host before connecting
    /// to the supplied voice port. The launcher must explicitly allow voice networking.
    /// Only one socket per window; close before changing endpoint. No blocking network I/O.
    #[access(ClientSetup)]
    fn nova_voice_udp_open(&mut self, host: &str, port: u16, game_port: Option<u16>) -> Result<bool, String>;
    /// Side: client.
    /// Send a single datagram (1..=4096 bytes); false if the socket would block.
    #[access(ClientSetup)]
    fn nova_voice_udp_send(&mut self, data: &[u8]) -> Result<bool, String>;
    /// Side: client.
    /// Receive one datagram, or None when no datagram is ready. Oversize packets are discarded.
    #[access(ClientSetup)]
    fn nova_voice_udp_recv(&mut self) -> Result<Option<Vec<u8>>, String>;
    /// Side: client.
    /// Release this mod's socket and any pending resolution.
    #[access(ClientSetup)]
    fn nova_voice_udp_close(&mut self) -> Result<(), String>;
    /// Side: client.
    /// Open/poll foreground iOS voice audio, with optional microphone capture.
    /// False means the OS permission request is pending; an error means unavailable.
    /// Capture also requires the launcher microphone switch and OS permission.
    /// Call periodically while using voice audio. Other mods cannot use this lease.
    #[access(ClientSetup)]
    fn nova_voice_audio_open(&mut self, capture: bool) -> Result<bool, String>;
    /// Side: client.
    /// Read at most max_samples (1..=5760) mono signed PCM samples at 48000 Hz.
    /// Empty means no samples are ready. Never starts the microphone implicitly.
    #[access(ClientSetup)]
    fn nova_voice_audio_read(&mut self, max_samples: u32) -> Result<Vec<i16>, String>;
    /// Side: client.
    /// Queue interleaved stereo signed PCM at 48000 Hz, 1..=5760 frames.
    /// False means the bounded playback queue is full; do not block the game thread.
    #[access(ClientSetup)]
    fn nova_voice_audio_write(&mut self, samples: &[i16]) -> Result<bool, String>;
    /// Side: client.
    /// Release the calling mod's audio lease, dropping queued PCM.
    #[access(ClientSetup)]
    fn nova_voice_audio_close(&mut self) -> Result<(), String>;
    /// Side: client.
    /// OS-generated cryptographic randomness for voice protocol nonces, 1..=64 bytes.
    #[access(ClientSetup)]
    fn nova_voice_random(&self, count: u32) -> Result<Vec<u8>, String>;
}
