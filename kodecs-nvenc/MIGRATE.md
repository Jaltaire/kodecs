# Migrating kodecs-nvenc

How to update your code for each breaking change, newest first.

## kodecs-nvenc 0.4 -> 0.5

`Session::encode_picture` returns `Result<Option<Submission<I>>, Rejected<I>>`.
`Ok(None)` means the driver accepted the picture but needs more input before
it produces output. That output is lost, the session refuses every later
picture with `ErrorKind::InvalidCall`, and keeps both buffers until end of
stream, so restart the stream in a new session. Sessions refuse lookahead and
B-frames, so a low-latency session should never see it.

A `MappedResource<T>` is an encoder input only when `T: 'static`, because a
session holding it for more input keeps a type-erased share of its
registration, releasing the owner itself if the `RegisteredResource` drops
first. Markers that own their allocation already are; a borrowing marker must
own (or `Rc`/`Arc`) what it borrowed instead.

```rust
let Some(submission) = session.encode_picture(input, output, params)? else {
    return Err("the driver held a frame".into());
};
```

`BufferLock::write_rows` is safe and returns `Result<(), EncodeError>`. Drop the
`unsafe` block and handle `ErrorKind::InvalidParam`, which it returns, writing
nothing, when the rows would end past the locked picture or `src` is shorter
than `rows * row_bytes`.

Every `sys::nvEncodeAPI` enum, such as `NVENCSTATUS`, `NV_ENC_BUFFER_FORMAT`,
`NV_ENC_TUNING_INFO`, `NV_ENC_PIC_TYPE`, and `NV_ENC_PARAMS_RC_MODE`, is a newtype
over `u32` with an associated constant per value, not a Rust enum. Paths such as
`NVENCSTATUS::NV_ENC_SUCCESS` still work, but `use` cannot import the
constants; replace `value as u32` with `value.0`, and add a wildcard arm to
exhaustive matches.

## kodecs-nvenc 0.3 -> 0.4

`Session` is `Session<S>`, where `S` is `Active` (the default, so `Session` still
names it) or `Ended`. Import `Active`, `Ended`, and `SessionState` from `safe` if
you name a state.

`Session::end_of_stream` consumes the session. It returns `Session<Ended>` once
the end-of-stream picture is sent, or `(EncodeError, Session<Active>)` to retry
or drop. Keep the `Session<Ended>` until you have finished every `Submission`
and dropped every buffer, then drop it. Calls that the old session rejected with
`ErrorKind::InvalidCall` after end of stream, `encode_picture` and a second
`end_of_stream` among them, no longer compile.

```rust
let ended = session.end_of_stream().map_err(|(error, _session)| error)?;
```

Dropping an active session still sends end of stream.

## kodecs-nvenc 0.2 -> 0.3

`Session::register_generic_resource` takes the allocation's luma row count as a
fifth argument, `allocation_height`. Pass the height the allocation was made
with, not the encoded height: a CUDA decoder may allocate 1088 rows for a
1080-row picture, and NVENC finds the NV12 chroma plane from this value. Pass
the encoded height the session was started with when the allocation matches
the picture. Heights below the encoded height return `ErrorKind::InvalidParam`.

## kodecs-nvenc 0.1 -> 0.2

The function pointers in `cuvid::Api` return `cuvid::Status`. Convert each
return value with `CUresult::try_from(status)?` before using cudarc's `.result()`
or matching on CUDA status variants. Handle `cuvid::UnknownStatus` as an error.
Its `0` field holds the driver code.

```rust
let status = unsafe { (api.parse_video_data)(parser, &mut packet) };
let result = cudarc::driver::sys::CUresult::try_from(status)?;
result.result()?;
```

- Destructure `submission.finish()?` as `(bytes, picture_type, input, output)`.
  Use `NV_ENC_PIC_TYPE_IDR` to identify an IDR frame. The bitstream lock no
  longer exposes the picture type, frame index, timestamp, or duration.
- Use blocking `lock()` on input and output buffers. Write input planes with
  `BufferLock::write_rows` using the stride from `pitch()`.
- Register CUDA device pointers with `Session::register_generic_resource`,
  passing the allocation owner, `NV_ENC_INPUT_RESOURCE_TYPE_CUDADEVICEPTR`,
  the device address, and the row stride in bytes. Keep CUDA writes synchronized
  with mapping and encoding.
- Query preset configuration before calling `start_session`. The safe wrapper
  no longer exposes `Session::get_encoder`, codec/preset/profile GUID and
  input-format enumeration, or the display aspect ratio setter.
- `EncoderInput::encoder` now borrows an `Rc<Encoder>`. Create and use the
  session on one thread.
- Handle `LoadError` from `cuvid::Api::get`. Raw NVENC callers should match
  `NVENCSTATUS` themselves. Its result helpers and conversion to `ErrorKind`
  have been removed from the public API.
- For raw resource registration or EOS pictures, initialize the SDK struct
  fields directly, including the struct version and the EOS flag where applicable.

## moq-nvenc 0.1 -> kodecs-nvenc 0.1

`moq-nvenc` 0.1.2 is now `kodecs-nvenc` 0.1.0. Replace the dependency
(`moq-nvenc = "0.1"` becomes `kodecs-nvenc = "0.1"`) and the paths (`moq_nvenc::`
becomes `kodecs_nvenc::`), then:

- Create a `Session` on the thread that uses it: `Buffer`, `Bitstream`, and
  `RegisteredResource` are no longer `Send`.
- Call `Session::register_cuda_resource` in an `unsafe` block. Supply the row
  stride in bytes as `pitch`, a multiple of four, and verify that the
  allocation covers all planes of the session's format. Keep writes to the
  allocation outside the lifetime of each mapping.
- Call `Session::encode_picture` and `Session::end_of_stream` through
  `&mut Session`. On failure, `encode_picture` returns `Rejected`, which hands
  back the input and output buffers.
- After synchronizing writes to the input on any non-default CUDA stream, call
  `RegisteredResource::map` for each encode. Pass the returned `MappedResource`
  to `Session::encode_picture`. On success, `Submission::finish` returns the
  bitstream bytes and the input and output handles. Unmap the returned input
  before writing to the allocation again.
