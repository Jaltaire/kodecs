use std::fmt;

/// How buffers are shared between the driver and userspace (`v4l2_memory`).
#[rustfmt::skip]
#[repr(u32)]
pub enum Memory {
    /// Driver-allocated buffers mapped into this process with `mmap`.
    Mmap        = 1,
}

impl fmt::Display for Memory {
	fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
		match *self {
			Memory::Mmap => write!(f, "memory-mapped"),
		}
	}
}
