# Captures

Real SRT sessions over loopback, both directions, recorded by a UDP relay between the
two ends. `fuzz::seeds()` embeds them as seeds for every target, so the fuzzer starts
from handshakes that open a connection and from the data, ACKs, ACK2s, NAKs, and
shutdown that follow.

| File | Caller | Listener |
| --- | --- | --- |
| `plain.bin` | `ffmpeg -f mpegts srt://…?mode=caller&streamid=live` | `srt-live-transmit srt://:…?mode=listener file://con` |
| `encrypted.bin` | the same, with `passphrase=a passphrase` | the same, with `passphrase=a passphrase` |

Each file is a sequence of records as `fuzz::records` reads them, with port 0 for the
caller's datagrams and 1 for the listener's. The relay dropped every transmission of
data packets whose sequence number is 5 mod 17, and the first of those 3 mod 11, so
the listener NAKs and the caller retransmits. It cut each data payload to 32 bytes.
libsrt sent no drop request in either session, so the seeds add them.

Recorded with ffmpeg 9.0.2 (2.5 seconds of a 64x48 test pattern as MPEG-2 at 100 kb/s,
`latency=40000`) and srt-live-transmit from libsrt 1.5.7 (`latency=40`). To re-record,
check that `fuzz::test::seeds_are_accepted` still opens a connection with each, and
`fuzz::test::caller_connects_to_libsrt` with the plain listener's side.
