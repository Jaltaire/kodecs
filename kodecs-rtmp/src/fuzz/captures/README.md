# Captures

One direction of real RTMP connections over loopback, handshake included, recorded by a
TCP proxy between the two ends. `fuzz::seeds()` embeds them as `session` seeds so the
fuzzer starts from connections that reach publishing and playing.

| File | Sender | Receiver | Fed to |
| --- | --- | --- | --- |
| `ffmpeg-publisher.bin` | `ffmpeg -f flv rtmp://…` publishing H.264 and AAC | `ffmpeg -listen 1 -i rtmp://…` | `ServerSession` |
| `ffmpeg-player.bin` | `ffmpeg -i rtmp://…` playing | `ffmpeg -listen 1 -f flv rtmp://…` serving H.264 and AAC | `ServerSession` |
| `ffmpeg-server-play.bin` | that serving ffmpeg | the playing ffmpeg | `ClientSession` playing |
| `ffmpeg-server-publish.bin` | `ffmpeg -listen 1 -i rtmp://…` | a `ClientSession` publishing | `ClientSession` publishing |

The last one has a `ClientSession` as its client because ffmpeg's publisher sends
`releaseStream` and `FCPublish` before `createStream`, so the transaction IDs in the
server's replies would not match a `ClientSession`'s.

Recorded with ffmpeg 9.0.2. To re-record, keep each capture short (half a second of a
64x48 test pattern is enough) and check that `fuzz::test::seeds_are_accepted` still
reaches publishing or playing with it.
