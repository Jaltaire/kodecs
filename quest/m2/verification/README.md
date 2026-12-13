# Verification, fuzzing, and benchmarking groundwork

## Goal

Give `kodecs`'s codecs, protocols, and Linux FFI crates the fuzz targets,
`klaw` model checks, Miri/sanitizer jobs, live-peer interop tests, cross-kernel
conformance, and decoder/Opus microbenchmarks needed to optimize aggressively
without weakening correctness or slowing the merge queue (`just ci`).
