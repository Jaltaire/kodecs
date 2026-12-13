# [S] Finish kodecs-rtmp playback on onPlayStatus completion

## Goal

A playing `kodecs-rtmp` client that receives `NetStream.Play.Complete` as an
`onPlayStatus` AMF0 data message on its stream raises `PlaybackFinished`,
deletes the stream, and returns to `Connected`, exactly as for the `onStatus`
command form. FMS, AMS, and Wowza send completion this way. Today the client
raises `UnhandleableAmf0Data` and stays `Playing`, so playback from those
servers never ends cleanly.

## Plan

- In `ClientSessionAny::handle_amf0_data`, match `onPlayStatus` with a status
  object whose `code` is `NetStream.Play.Complete` on the playing stream, and
  end the stream through the same `end_stream` path as the `onStatus` form.
  Other `onPlayStatus` codes, such as `NetStream.Play.Switch`, keep raising
  `UnhandleableAmf0Data`.
- Drop the note about the data form from `PlaybackFinished`'s docs, and add a
  unit test for both forms.

## Related

- [kodecs-rtmp lifecycle gaps PR](https://github.com/moq-dev/kodecs/pull/315) - added `PlaybackFinished` for the `onStatus` form, where review found this
