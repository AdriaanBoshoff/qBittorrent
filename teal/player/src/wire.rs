//! The messages between Teal and the player. Both directions use the same header.
//!
//! From the player:
//! * `READ`: a is the position in the file, b is how many bytes.
//! * `FRAME`: a is the width and height, b is the pixel shape, the body is an I420 picture.
//! * `TIME`: a is the position and b the length in milliseconds, the body is one state byte.
//! * `TRACKS`: a and b are the current sound and subtitle track, the body has one track per line.
//!
//! To the player: `DATA` with the bytes, and the controls with their value in a.

use std::io::{self, Read, Write};

pub const READ: u8 = b'R';
pub const FRAME: u8 = b'F';
pub const TIME: u8 = b'T';
pub const TRACKS: u8 = b'N';

pub const DATA: u8 = b'D';
pub const SEEK: u8 = b'K';
pub const PAUSE: u8 = b'P';
pub const VOLUME: u8 = b'V';
pub const SOUND: u8 = b'A';
pub const SUBTITLE: u8 = b'S';

/// The most bytes the player may ask for at once.
pub const MAX_READ: u64 = 1 << 20;
/// The widest and highest picture.
pub const MAX_SIDE: u32 = 8192;
pub const MAX_TRACKS: usize = 64 * 1024;

pub struct Header {
    pub tag: u8,
    pub a: u64,
    pub b: u64,
    pub len: usize,
}

pub fn read_header(from: &mut impl Read) -> io::Result<Header> {
    let mut h = [0; 21];
    from.read_exact(&mut h)?;
    let number = |at: usize| u64::from_le_bytes(h[at..at + 8].try_into().unwrap());
    Ok(Header {
        tag: h[0],
        a: number(1),
        b: number(9),
        len: u32::from_le_bytes(h[17..].try_into().unwrap()) as usize,
    })
}

pub fn write(to: &mut impl Write, tag: u8, a: u64, b: u64, body: &[u8]) -> io::Result<()> {
    let mut h = [0; 21];
    h[0] = tag;
    h[1..9].copy_from_slice(&a.to_le_bytes());
    h[9..17].copy_from_slice(&b.to_le_bytes());
    h[17..].copy_from_slice(&(body.len() as u32).to_le_bytes());
    to.write_all(&h)?;
    to.write_all(body)?;
    to.flush()
}

pub fn pack(high: u32, low: u32) -> u64 {
    (high as u64) << 32 | low as u64
}

pub fn unpack(both: u64) -> (u32, u32) {
    ((both >> 32) as u32, both as u32)
}
