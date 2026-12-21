# AirPlay receiver source boundary

The C++ headless adapter (`receiver.cpp`, `admission.hpp`, its tests and
`CMakeLists.txt`) is distributed under GPL-3.0-or-later with the complete pinned
UxPlay, libplist and OpenSSL sources and the build recipe. The full GPL text is
in `COPYING`; third-party files retain their original licenses and notices.

This source scope is the independently executed native receiver. It does not
include the separately executed Rust supervisor or the Swift video conversion
utility, which do not link the receiver or its libraries. The source archive
contains everything needed to rebuild and modify the receiver without those
proprietary executables or an Arcflow signing key.
