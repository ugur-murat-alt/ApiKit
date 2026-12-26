//! The bounded buffer that replies, events and queued messages are written into.
#[cfg(any(feature = "websocket", feature = "sse"))]
use crate::realtime::{Charge, Growth};
use std::io::{self, Write};

pub(crate) struct Buffer {
    bytes: Vec<u8>,
    /// How long it may get before `more` is asked.
    room: usize,
    more: More,
    #[cfg(any(feature = "websocket", feature = "sse"))]
    wants_memory: bool,
}

enum More {
    Nothing,
    /// Only measure, up to this many bytes.
    #[cfg(any(feature = "websocket", feature = "sse"))]
    Counted {
        length: usize,
        limit: usize,
    },
    #[cfg(any(feature = "websocket", feature = "sse"))]
    Charged(Growth),
    #[cfg(any(feature = "websocket", feature = "sse"))]
    Held(Charge),
}

impl Buffer {
    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub(crate) fn unbounded() -> Self {
        Self::bounded(usize::MAX)
    }

    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub(crate) fn bounded(limit: usize) -> Self {
        Self::new(Vec::with_capacity(128), limit, More::Nothing)
    }

    fn new(bytes: Vec<u8>, room: usize, more: More) -> Self {
        Self {
            bytes,
            room,
            more,
            #[cfg(any(feature = "websocket", feature = "sse"))]
            wants_memory: false,
        }
    }

    #[cfg(any(feature = "websocket", feature = "sse"))]
    pub(crate) fn len(&self) -> usize {
        match self.more {
            #[cfg(any(feature = "websocket", feature = "sse"))]
            More::Counted { length, .. } => length,
            _ => self.bytes.len(),
        }
    }

    #[cold]
    fn make_room(&mut self, needed: usize) -> io::Result<bool> {
        match &mut self.more {
            #[cfg(any(feature = "websocket", feature = "sse"))]
            More::Counted { length, limit } if needed <= *limit - *length => {
                *length += needed;
                return Ok(false);
            }
            #[cfg(any(feature = "websocket", feature = "sse"))]
            More::Charged(growth) => match growth.grow(&mut self.bytes, needed) {
                Ok(room) => {
                    self.room = room;
                    return Ok(true);
                }
                Err(wants_memory) => self.wants_memory = wants_memory,
            },
            _ => {}
        }
        #[cfg(not(any(feature = "websocket", feature = "sse")))]
        let _ = needed;
        Err(io::ErrorKind::FileTooLarge.into())
    }

    #[cfg_attr(not(feature = "operations"), allow(dead_code))]
    pub(crate) fn into_bytes(self) -> Vec<u8> {
        self.bytes
    }
}

#[cfg(any(feature = "websocket", feature = "sse"))]
impl Buffer {
    /// Up to `free` bytes are paid for already; every step beyond is charged
    /// before it is allocated.
    pub(crate) fn charged(growth: Growth, free: usize) -> Self {
        Self::new(
            Vec::with_capacity(free.min(128)),
            free,
            More::Charged(growth),
        )
    }

    /// Keeps nothing and finds out how long the content is.
    pub(crate) fn counting(limit: usize) -> Self {
        Self::new(Vec::new(), 0, More::Counted { length: 0, limit })
    }

    pub(crate) fn held(length: usize, charge: Charge) -> Self {
        Self::new(Vec::with_capacity(length), length, More::Held(charge))
    }

    /// Writing failed only because the memory is in use now: measure, wait for
    /// as much, then write again.
    pub(crate) fn wants_memory(&self) -> bool {
        self.wants_memory
    }

    pub(crate) fn into_parts(self) -> (Vec<u8>, Option<Charge>) {
        let charge = match self.more {
            More::Charged(growth) => growth.into_charge(),
            More::Held(charge) => Some(charge),
            _ => None,
        };
        (self.bytes, charge)
    }
}

impl Write for Buffer {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.write_all(bytes)?;
        Ok(bytes.len())
    }

    #[inline]
    fn write_all(&mut self, bytes: &[u8]) -> io::Result<()> {
        if bytes.len() > self.room - self.bytes.len() && !self.make_room(bytes.len())? {
            return Ok(());
        }
        self.bytes.extend_from_slice(bytes);
        Ok(())
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
