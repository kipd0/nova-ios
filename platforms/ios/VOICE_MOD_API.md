# Nova WASM voice I/O (vc)
 
This is a host API, not a Simple Voice Chat implementation. No voice packets
are encoded or transmitted unless a mod invokes the API. The original mod
is native; a later WASM port must replace its native mixins and threads.

## Porting
- Use the matching vc revision of horizon-mod-api, then rebuild the IPA and
  compile the .hmod against that revision. Do not reuse an older IPA.
- Enable Allow voice networking in Nova settings; enable microphone separately
  if transmitting. Both settings default off. Only grant access to trusted mods.
- Use client_tick_post or a client frame hook to poll the nonblocking APIs.
  Use bounded work per invocation. Do not spin while DNS/permission is pending.
- client_packet already exposes play custom payload channel/bytes, and
  ClientHost::send_packet sends validated play custom payloads. Use those for
  the SVC handshake, state/group messages, and minecraft:register if needed.
- client_session().client_server() provides the joined server address.
  nova_voice_players() gives tracked remote player UUIDs and feet positions,
  even if they are unlisted. Use the existing local player/camera reads for
  the listener. Apply the mod's eye-height and attenuation calculations.
- nova_voice_udp_open(host, voice_port, game_port) returns Ok(false) while
  resolving, Ok(true) when ready. Supply Some(game_port) only for the fallback
  game hostname that needs Minecraft SRV resolution; None for an explicit voice
  host. Close before changing targets. Receive at most a bounded number of
  datagrams per hook; None means no packet or a dropped oversized datagram.
- nova_voice_audio_open(capture) returns Ok(false) while permission is pending.
  Read mono 48 kHz i16 PCM with nova_voice_audio_read, accumulate 960 samples
  per 20 ms Opus frame; write already mixed stereo interleaved 48 kHz i16 PCM
  with nova_voice_audio_write. Backpressure returns Ok(false). Never block.
  Read/write/open renew the lease, which expires after three seconds of disuse.
  Explicitly close audio and UDP on disconnect, disable or endpoint changes.
- nova_voice_random(count) supplies OS entropy for AES-GCM nonces. Use a
  WASM-compatible AES-128-GCM implementation in the mod; the host does not
  implement SVC encryption, framing, state machines or group UI.
- Opus is not dynamically loadable in a WASM guest. A compatible statically
  compiled WASM encoder/decoder (including PLC/FEC) or a future native codec
  bridge is still needed. Do not replace Opus with raw PCM on the wire.
- No arbitrary filesystem access, raw OS handles, guest threads or unbounded
  audio queues are introduced. The socket is mod-owned, connected to a single
  endpoint and revoked on session changes, permission changes or inactivity.
  Audio is foreground-only, permission-gated and not recorded to disk.

## Validation
The Rust UDP loopback unit test covers nonblocking receive, datagram bounds and
a round trip. Build the iOS IPA and the WASM guest API before treating the
interfaces as released; test permission denial, revocation, interruptions,
disconnect/reconfiguration, backgrounding, audio routes and live SVC servers
on an actual device. No device or build verification has been performed here.
