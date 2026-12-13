# [S] Simplify VA-API surface descriptors

## Goal

Make the DMA-BUF import path pass a DRM PRIME 2 descriptor directly to
libva. Preserve the public `Surface<D>` and `Display::create_surfaces` APIs,
driver-allocated surfaces and descriptor lifetimes.

## Plan

The [code audit](https://github.com/moq-dev/kodecs/pull/302) found that the
private `surface` module supports four memory types and two external descriptor
layouts, but its only `ExternalBufferDescriptor` implementation is `DmaBuf`.
The mock in `src/mock.rs` reads every external descriptor as
`VADRMPRIMESurfaceDescriptor`. Make the type passed to the driver enforce
that assumption. A scratch build with this simplification passed the offline
tests, including the mock import.

- Keep `SurfaceMemoryDescriptor` for `()` and implement it directly for
  `DmaBuf`. Delete `MemoryType`, `ExternalBufferDescriptor`,
  `SurfaceExternalDescriptor` and its sealing machinery. Have the attribute
  constructors take the concrete descriptor and set the DRM PRIME 2 constant.
- Keep the stack descriptor in place through the `create_with` callback and
  the DMA-BUF file descriptor owned by the surface until destruction. Keep the
  [MoQ renderer](https://github.com/moq-dev/moq/blob/9c1e46abb11c8c1ac6c40163d1cebd7c65a318ed/rs/moq-video/src/frame/vaapi.rs)
  working with driver-allocated surfaces.
- Check both paths with the existing `surface/test.rs` mock tests and Miri.
  Verify the memory type as well as the descriptor contents in the import test.
