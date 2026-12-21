# AirPlay receiver components

CC Flash bundles the independently executed AirPlay receiver and video bridge
from the Arcflow connector component set:

- `arcflow-airplay-receiver` 1.0.3, GPL-3.0-or-later
- `arcflow-video-bridge` 1.0.3

The receiver adapter source, build recipe, GPL text, and pinned dependency
manifest are included under `source/`.

The receiver is built from UxPlay 1.73.6 at commit
`21eef8df25d91e12635c36d8176ad192725baca2`, libplist 2.7.0, and
OpenSSL 3.5.9. Exact upstream source URLs and SHA-256 digests are recorded in
`source/native-inputs.json`.

The receiver is launched as a separate process. It advertises the AirPlay and
RAOP Bonjour services, accepts H.264 mirroring, and emits an H.264 pipe stream.
It does not provide touch input, audio playback, screen recording, or access to
the iPhone file system.

The complete corresponding source for the GPL receiver can be reconstructed
from the included adapter source, build files, and the pinned upstream archives.
Arcflow terms do not restrict rights granted by the GPL or other applicable
licenses.
