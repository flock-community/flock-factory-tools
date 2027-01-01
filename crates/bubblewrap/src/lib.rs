//! Bubblewrap as a file to write and start, on Linux. See the README beside this crate.

/// The program; `None` on a system it isn't for.
#[cfg(target_os = "linux")]
pub const PROGRAM: Option<&[u8]> = Some(include_bytes!(concat!(env!("OUT_DIR"), "/bwrap")));
/// The program; `None` on a system it isn't for.
#[cfg(not(target_os = "linux"))]
pub const PROGRAM: Option<&[u8]> = None;
