//! Safe wrapper around the raw bindings; drop to [`sys`](crate::sys) for what it doesn't cover.

mod api;
mod buffer;

mod encoder;
#[cfg(test)]
mod mock;
mod result;
mod session;

pub use crate::loader::LoadError;
pub use buffer::{Bitstream, BitstreamLock, Buffer, BufferLock, EncoderInput, MappedResource, RegisteredResource};
pub use encoder::{Encoder, EncoderInitParams};
pub use result::{EncodeError, ErrorKind};
pub use session::{Active, EncodePictureParams, Ended, Rejected, Session, SessionState, Submission};
