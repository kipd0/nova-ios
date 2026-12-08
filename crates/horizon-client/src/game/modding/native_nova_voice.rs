//! Nova voice I/O: bounded, owner-scoped, and separate from Minecraft gameplay.
use super::Game;
use std::io::ErrorKind;
use std::net::{ToSocketAddrs, UdpSocket};
use std::sync::{
    atomic::{AtomicBool, Ordering},
    mpsc::{self, Receiver, TryRecvError},
};
use std::time::{Duration, Instant};

const MAX_DATAGRAM: usize = 4096;
const LEASE: Duration = Duration::from_secs(3);
static RESOLVING: AtomicBool = AtomicBool::new(false);

struct ResolveGuard;
impl Drop for ResolveGuard {
    fn drop(&mut self) {
        RESOLVING.store(false, Ordering::Release);
    }
}

enum Socket {
    Pending(Receiver<Result<UdpSocket, String>>),
    Ready(UdpSocket),
}

struct UdpLease {
    owner: &'static str,
    endpoint: (String, u16, Option<u16>),
    socket: Socket,
    used: Instant,
}

#[derive(Default)]
pub(super) struct VoiceIo {
    udp: Option<UdpLease>,
    audio: Option<(&'static str, Instant)>,
    session: Option<u64>,
}

impl VoiceIo {
    pub(super) fn clear(&mut self) {
        self.udp = None;
        if self.audio.take().is_some() {
            platform::stop();
        }
        self.session = None;
    }
}
impl Drop for VoiceIo {
    fn drop(&mut self) {
        self.clear();
    }
}

fn owner() -> Result<&'static str, String> {
    mod_api::content::crash::current_native_mod().ok_or_else(|| "no calling mod".into())
}

fn connect_udp(host: &str, port: u16, game_port: Option<u16>) -> Result<UdpSocket, String> {
    let target = match game_port {
        Some(game_port) => horizon_protocol::server_redirect(host, game_port).0,
        None => host.to_owned(),
    };
    let mut addrs: Vec<_> = (target.as_str(), port)
        .to_socket_addrs().map_err(|e| e.to_string())?.collect();
    addrs.sort_by_key(|addr| !addr.is_ipv4());
    for addr in addrs {
        let bind = if addr.is_ipv4() { "0.0.0.0:0" } else { "[::]:0" };
        if let Ok(socket) = UdpSocket::bind(bind) {
            if socket.connect(addr).is_ok() && socket.set_nonblocking(true).is_ok() {
                return Ok(socket);
            }
        }
    }
    Err("could not connect voice UDP socket".into())
}

fn send(socket: &UdpSocket, data: &[u8]) -> Result<bool, String> {
    if data.is_empty() || data.len() > MAX_DATAGRAM {
        return Err("voice datagram must be 1..=4096 bytes".into());
    }
    match socket.send(data) {
        Ok(n) if n == data.len() => Ok(true),
        Ok(_) => Err("partial UDP datagram".into()),
        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}
fn recv(socket: &UdpSocket) -> Result<Option<Vec<u8>>, String> {
    let mut buffer = [0u8; MAX_DATAGRAM + 1];
    match socket.recv(&mut buffer) {
        Ok(n) if n <= MAX_DATAGRAM => Ok(Some(buffer[..n].to_vec())),
        Ok(_) => Ok(None),
        Err(e) if e.kind() == ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

impl Game<'_> {
    fn nova_voice_session(&self) -> Option<u64> {
        let remote = self.remote.as_ref()?;
        (remote.external_server && remote.joined && remote.reconfiguring.is_none())
            .then(|| remote.session.serial())
    }

    pub(super) fn nova_voice_maintenance(&mut self) {
        let session = self.nova_voice_session();
        let io = &mut self.native_net.voice;
        if session.is_none() || io.session != session {
            io.clear();
            io.session = session;
        }
        if io.udp.as_ref().is_some_and(|lease| lease.used.elapsed() > LEASE)
            || !platform::network_allowed() {
            io.udp = None;
        }
        if io.audio.is_some_and(|(_, used)| used.elapsed() > LEASE) {
            io.audio = None;
            platform::stop();
        }
    }

    fn nova_voice_access(&mut self) -> Result<&'static str, String> {
        self.nova_voice_maintenance();
        if self.native_net.voice.session.is_none() {
            return Err("not in a joined external server".into());
        }
        owner()
    }

    pub(super) fn nova_voice_players(&self) -> Vec<(u128, [f64; 3])> {
        if self.nova_voice_session().is_none() {
            return Vec::new();
        }
        let Some(remote) = self.remote.as_ref() else { return Vec::new() };
        let mut result: Vec<_> = remote.level_players.iter().filter_map(|(&id, &uuid)| {
            let entity = self.entity(u32::try_from(id).ok()?)?;
            let pos = self.entity_position(entity)?;
            pos.iter().all(|n| n.is_finite()).then_some((uuid, pos))
        }).collect();
        result.sort_unstable_by_key(|(uuid, _)| *uuid);
        result.truncate(4096);
        result
    }

    pub(super) fn nova_voice_udp_open(&mut self, host: &str, port: u16, game_port: Option<u16>) -> Result<bool, String> {
        let owner = self.nova_voice_access()?;
        if !platform::network_allowed() { return Err("enable voice networking in Nova settings".into()); }
        if host.is_empty() || host.len() > 253 || host.chars().any(|c| c.is_control() || c.is_whitespace())
            || port == 0 || game_port == Some(0) {
            return Err("invalid voice endpoint".into());
        }
        let io = &mut self.native_net.voice;
        let endpoint = (host.to_owned(), port, game_port);
        if let Some(lease) = &mut io.udp {
            if lease.owner != owner { return Err("voice socket belongs to another mod".into()); }
            if lease.endpoint != endpoint { return Err("close the old voice endpoint first".into()); }
            lease.used = Instant::now();
            let result = match &lease.socket {
                Socket::Ready(_) => return Ok(true),
                Socket::Pending(rx) => match rx.try_recv() {
                    Ok(result) => result,
                    Err(TryRecvError::Empty) => return Ok(false),
                    Err(TryRecvError::Disconnected) => Err("voice resolver stopped".into()),
                },
            };
            match result {
                Ok(socket) => { lease.socket = Socket::Ready(socket); return Ok(true); }
                Err(error) => { io.udp = None; return Err(error); }
            }
        }
        if RESOLVING.compare_exchange(false, true, Ordering::AcqRel, Ordering::Acquire).is_err() {
            return Err("voice resolver busy; retry later".into());
        }
        let guard = ResolveGuard;
        let (tx, rx) = mpsc::sync_channel(1);
        let requested = endpoint.clone();
        std::thread::Builder::new().name("nova-voice-dns".into()).spawn(move || {
            let _guard = guard;
            let _ = tx.send(connect_udp(&requested.0, requested.1, requested.2));
        }).map_err(|e| e.to_string())?;
        io.udp = Some(UdpLease { owner, endpoint, socket: Socket::Pending(rx), used: Instant::now() });
        Ok(false)
    }

    fn nova_voice_socket(&mut self) -> Result<&UdpSocket, String> {
        let owner = self.nova_voice_access()?;
        let lease = self.native_net.voice.udp.as_mut().ok_or("voice socket not open")?;
        if lease.owner != owner { return Err("voice socket belongs to another mod".into()); }
        lease.used = Instant::now();
        match &lease.socket {
            Socket::Ready(socket) => Ok(socket),
            Socket::Pending(_) => Err("voice socket is resolving".into()),
        }
    }
    pub(super) fn nova_voice_udp_send(&mut self, data: &[u8]) -> Result<bool, String> {
        send(self.nova_voice_socket()?, data)
    }
    pub(super) fn nova_voice_udp_recv(&mut self) -> Result<Option<Vec<u8>>, String> {
        recv(self.nova_voice_socket()?)
    }
    pub(super) fn nova_voice_udp_close(&mut self) -> Result<(), String> {
        let owner = owner()?;
        if let Some(lease) = &self.native_net.voice.udp {
            if lease.owner != owner { return Err("voice socket belongs to another mod".into()); }
        }
        self.native_net.voice.udp = None;
        Ok(())
    }

    pub(super) fn nova_voice_audio_open(&mut self, capture: bool) -> Result<bool, String> {
        let owner = self.nova_voice_access()?;
        let io = &mut self.native_net.voice;
        if io.audio.is_some_and(|(other, _)| other != owner) {
            return Err("voice audio belongs to another mod".into());
        }
        match platform::open(capture) {
            Ok(ready) => { io.audio = Some((owner, Instant::now())); Ok(ready) }
            Err(error) => { io.audio = None; platform::stop(); Err(error) }
        }
    }
    fn nova_voice_audio_access(&mut self) -> Result<(), String> {
        let owner = self.nova_voice_access()?;
        let (other, used) = self.native_net.voice.audio.as_mut().ok_or("voice audio not open")?;
        if *other != owner { return Err("voice audio belongs to another mod".into()); }
        *used = Instant::now();
        Ok(())
    }
    pub(super) fn nova_voice_audio_read(&mut self, max_samples: u32) -> Result<Vec<i16>, String> {
        self.nova_voice_audio_access()?;
        if !(1..=5760).contains(&max_samples) { return Err("invalid PCM read size".into()); }
        platform::read(max_samples as usize)
    }
    pub(super) fn nova_voice_audio_write(&mut self, samples: &[i16]) -> Result<bool, String> {
        self.nova_voice_audio_access()?;
        if samples.is_empty() || samples.len() > 11520 || samples.len() % 2 != 0 {
            return Err("invalid stereo PCM size".into());
        }
        platform::write(samples)
    }
    pub(super) fn nova_voice_audio_close(&mut self) -> Result<(), String> {
        let owner = owner()?;
        if self.native_net.voice.audio.is_some_and(|(other, _)| other != owner) {
            return Err("voice audio belongs to another mod".into());
        }
        if self.native_net.voice.audio.take().is_some() { platform::stop(); }
        Ok(())
    }
    pub(super) fn nova_voice_random(&self, count: u32) -> Result<Vec<u8>, String> {
        owner()?;
        if !(1..=64).contains(&count) { return Err("invalid random byte count".into()); }
        let mut result = vec![0; count as usize];
        getrandom::fill(&mut result).map_err(|e| e.to_string())?;
        Ok(result)
    }
}

#[cfg(target_os = "ios")]
#[allow(unsafe_code)] // Native Swift FFI only; keep the rest of the client linted.
mod platform {
    unsafe extern "C" {
        fn nova_ios_voice_network_allowed() -> i32;
        fn nova_ios_voice_open(capture: i32) -> i32;
        fn nova_ios_voice_read(out: *mut i16, count: i32) -> i32;
        fn nova_ios_voice_write(data: *const i16, count: i32) -> i32;
        fn nova_ios_voice_stop();
    }
    pub(super) fn network_allowed() -> bool { unsafe { nova_ios_voice_network_allowed() != 0 } }
    pub(super) fn open(capture: bool) -> Result<bool, String> {
        status(unsafe { nova_ios_voice_open(i32::from(capture)) })
    }
    pub(super) fn read(count: usize) -> Result<Vec<i16>, String> {
        let mut out = vec![0; count];
        // The Swift bridge copies synchronously into the supplied bounded slice.
        let n = unsafe { nova_ios_voice_read(out.as_mut_ptr(), count as i32) };
        if n < 0 || n as usize > count { return Err("microphone unavailable".into()); }
        out.truncate(n as usize);
        Ok(out)
    }
    pub(super) fn write(data: &[i16]) -> Result<bool, String> {
        status(unsafe { nova_ios_voice_write(data.as_ptr(), data.len() as i32) })
    }
    pub(super) fn stop() { unsafe { nova_ios_voice_stop() } }
    fn status(code: i32) -> Result<bool, String> {
        match code {
            0 => Ok(false),
            1 => Ok(true),
            -2 => Err("enable microphone in Nova and grant iOS permission".into()),
            -3 => Err("voice audio unavailable while Nova is inactive or testing audio".into()),
            _ => Err("iOS voice audio unavailable".into()),
        }
    }
}
#[cfg(not(target_os = "ios"))]
mod platform {
    pub(super) fn network_allowed() -> bool { false }
    pub(super) fn open(_: bool) -> Result<bool, String> { Err("Nova voice audio is iOS-only".into()) }
    pub(super) fn read(_: usize) -> Result<Vec<i16>, String> { Err("Nova voice audio is iOS-only".into()) }
    pub(super) fn write(_: &[i16]) -> Result<bool, String> { Err("Nova voice audio is iOS-only".into()) }
    pub(super) fn stop() {}
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn udp_preserves_datagrams_and_refuses_oversize() {
        let peer = UdpSocket::bind("127.0.0.1:0").unwrap();
        peer.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let socket = connect_udp("127.0.0.1", peer.local_addr().unwrap().port(), None).unwrap();
        assert!(recv(&socket).unwrap().is_none());
        assert!(send(&socket, &[]).is_err());
        assert!(send(&socket, &[0; MAX_DATAGRAM + 1]).is_err());
        assert!(send(&socket, b"test").unwrap());
        let mut data = [0; 16];
        let (n, from) = peer.recv_from(&mut data).unwrap();
        assert_eq!(&data[..n], b"test");
        peer.send_to(b"reply", from).unwrap();
        let deadline = Instant::now() + Duration::from_secs(1);
        loop {
            if let Some(data) = recv(&socket).unwrap() {
                assert_eq!(data, b"reply");
                break;
            }
            assert!(Instant::now() < deadline);
            std::thread::yield_now();
        }
    }
}
