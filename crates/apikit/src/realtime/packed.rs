//! Text that is compressed once for all who get it.
//!
//! It is compressed in pieces, each when the first connection is about to send
//! it, and the others find it beside the text. A piece begins with a fresh
//! compressor that knows the text before it, so it depends on nothing but the
//! text: whoever comes first makes the same bytes, and nobody has to finish what
//! somebody else began. One after another the pieces are one DEFLATE stream.
use super::{capacity::PIECE_BYTES, wire::Utf8Bytes};
use axum::body::Bytes;
use flate2::{Compress, FlushCompress};
#[cfg(feature = "live")]
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

/// Which messages of an operation socket are compressed, for clients that
/// support it; see `OperationSocket::compression`.
#[derive(Clone, Debug)]
pub struct Compression {
    min_bytes: usize,
}

impl Default for Compression {
    fn default() -> Self {
        Self { min_bytes: 1024 }
    }
}

impl Compression {
    /// Send shorter messages as they are, 1024 bytes unless set. A short message
    /// shrinks little on its own: one of 200 bytes to about two thirds.
    pub fn min_bytes(mut self, bytes: usize) -> Self {
        self.min_bytes = bytes;
        self
    }
}

/// Level 3 makes long messages up to 4 % longer for hardly less time, level 6
/// takes a third more time for messages up to 4 % shorter.
const LEVEL: u32 = 4;
/// How far a compressor looks back.
const WINDOW_BYTES: usize = 32 * 1024;
/// The end of a flushed stream. The last piece goes without it, and the
/// receiver adds it again.
const END: [u8; 4] = [0, 0, 0xff, 0xff];

struct Compressor {
    state: Compress,
    output: Vec<u8>,
}

/// The compressors of one socket route. One has about 400 KB, so at most as many
/// as there are processors are kept, for all connections.
pub(crate) struct Packer {
    min_bytes: usize,
    idle: Mutex<Vec<Compressor>>,
    most: usize,
}

impl Packer {
    pub(crate) fn new(compression: &Compression) -> Self {
        Self {
            min_bytes: compression.min_bytes.max(1),
            idle: Mutex::default(),
            most: std::thread::available_parallelism().map_or(1, |it| it.get()),
        }
    }

    pub(crate) fn min_bytes(&self) -> usize {
        self.min_bytes
    }

    fn idle(&self) -> MutexGuard<'_, Vec<Compressor>> {
        self.idle.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// The piece of `text` with this number. `None` for the first one when it
    /// would not get shorter: then the whole text is sent as it is.
    fn piece(&self, text: &[u8], number: usize) -> Option<Bytes> {
        let start = number * PIECE_BYTES;
        let end = text.len().min(start + PIECE_BYTES);
        let idle = self.idle().pop();
        let mut compressor = idle.unwrap_or_else(|| Compressor {
            state: Compress::new(flate2::Compression::new(LEVEL), false),
            // More than incompressible text takes.
            output: Vec::with_capacity(PIECE_BYTES + PIECE_BYTES / 8 + 64),
        });
        let Compressor { state, output } = &mut compressor;
        state.reset();
        output.clear();
        if start > 0 {
            state
                .set_dictionary(&text[start.saturating_sub(WINDOW_BYTES)..start])
                .expect("a compressor that has not begun");
        }
        let mut read = start;
        while read < end || output.len() == output.capacity() {
            output.reserve(64);
            state
                .compress_vec(&text[read..end], output, FlushCompress::Sync)
                .expect("a compressor in order");
            read = start + state.total_in() as usize;
        }
        debug_assert!(output.ends_with(&END));
        if end == text.len() {
            output.truncate(output.len() - END.len());
        }
        let shorter = start > 0 || output.len() < end;
        let piece = shorter.then(|| Bytes::copy_from_slice(output));
        let mut idle = self.idle();
        if idle.len() < self.most {
            idle.push(compressor);
        }
        piece
    }
}

/// The compressed form of one text, as far as somebody needed it.
pub(crate) struct Packed {
    pieces: Box<[OnceLock<Option<Bytes>>]>,
    /// Its feed has charged it.
    #[cfg(feature = "live")]
    counted: AtomicBool,
}

#[derive(Clone)]
pub(crate) enum Form {
    Plain,
    /// May be compressed; only one client gets it.
    Own,
    /// May be compressed, once for all.
    Shared(Arc<Packed>),
}

/// A text and how it may be sent. Clones share both.
#[derive(Clone)]
pub(crate) struct Text {
    pub(crate) plain: Utf8Bytes,
    form: Form,
}

impl From<Utf8Bytes> for Text {
    fn from(plain: Utf8Bytes) -> Self {
        Self {
            plain,
            form: Form::Plain,
        }
    }
}

impl Text {
    /// Compress it for its one receiver.
    pub(crate) fn own(mut self, allowed: bool) -> Self {
        if allowed && matches!(self.form, Form::Plain) {
            self.form = Form::Own;
        }
        self
    }

    /// Compress it once for all receivers of its clones.
    pub(crate) fn shared(mut self, allowed: bool) -> Self {
        if allowed && !matches!(self.form, Form::Shared(_)) {
            let count = self.plain.len().div_ceil(PIECE_BYTES);
            self.form = Form::Shared(Arc::new(Packed {
                pieces: (0..count).map(|_| OnceLock::new()).collect(),
                #[cfg(feature = "live")]
                counted: AtomicBool::new(false),
            }));
        }
        self
    }

    pub(crate) fn may_be_packed(&self) -> bool {
        !matches!(self.form, Form::Plain)
    }

    /// What the shared form may take, the first time somebody is going to need
    /// it. `min_bytes` is that of the connection, if it compresses.
    #[cfg(feature = "live")]
    pub(crate) fn first_packing(&self, min_bytes: Option<usize>) -> Option<usize> {
        let bytes = self.plain.len();
        let Form::Shared(packed) = &self.form else {
            return None;
        };
        let first = min_bytes? <= bytes && !packed.counted.swap(true, Ordering::Relaxed);
        first.then_some(bytes)
    }
}

/// A text on its way to one client in its compressed form.
pub(crate) struct Packing {
    packer: Arc<Packer>,
    text: Text,
    next: usize,
    bytes: usize,
}

impl Packing {
    /// Gives the text back when it is sent as it is.
    pub(crate) fn new(packer: &Arc<Packer>, text: Text) -> Result<Self, Text> {
        if !text.may_be_packed() || text.plain.len() < packer.min_bytes {
            return Err(text);
        }
        Ok(Self {
            packer: packer.clone(),
            text,
            next: 0,
            bytes: 0,
        })
    }

    /// The next piece. `None` instead of the first when the text is sent as it
    /// is.
    pub(crate) fn next(&mut self) -> Option<Bytes> {
        let make = || {
            self.packer
                .piece(self.text.plain.as_str().as_bytes(), self.next)
        };
        let piece = match &self.text.form {
            // Others who need it now wait for this piece and not longer.
            Form::Shared(packed) => packed.pieces[self.next].get_or_init(make).clone(),
            _ => make(),
        }?;
        self.next += 1;
        self.bytes += piece.len();
        Some(piece)
    }

    pub(crate) fn is_done(&self) -> bool {
        self.next * PIECE_BYTES >= self.text.plain.len()
    }

    pub(crate) fn plain(&self) -> Utf8Bytes {
        self.text.plain.clone()
    }

    /// How much shorter it became.
    pub(crate) fn saved(&self) -> usize {
        self.text.plain.len().saturating_sub(self.bytes)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::{Decompress, FlushDecompress};

    fn inflated(mut stream: Vec<u8>, length: usize) -> String {
        stream.extend(END);
        let mut text = Vec::with_capacity(length + 1);
        Decompress::new(false)
            .decompress_vec(&stream, &mut text, FlushDecompress::Sync)
            .unwrap();
        String::from_utf8(text).unwrap()
    }

    fn numbers(bytes: usize) -> String {
        let mut text: String = (0..bytes / 6).map(|it| format!("{{\"n\":{it}}}")).collect();
        text.truncate(bytes);
        text
    }

    fn packed(packer: &Arc<Packer>, text: &Text) -> Option<Vec<Bytes>> {
        let mut packing = Packing::new(packer, text.clone()).ok()?;
        let mut pieces = vec![packing.next()?];
        while !packing.is_done() {
            pieces.push(packing.next().unwrap());
        }
        let bytes: usize = pieces.iter().map(Bytes::len).sum();
        assert_eq!(packing.saved(), text.plain.len().saturating_sub(bytes));
        Some(pieces)
    }

    #[test]
    fn the_pieces_of_any_length_are_one_stream() {
        let packer = Arc::new(Packer::new(&Compression::default().min_bytes(0)));
        let edge = PIECE_BYTES;
        for bytes in [
            30,
            1024,
            edge - 1,
            edge,
            edge + 1,
            2 * edge,
            3 * edge + 7,
            1 << 20,
        ] {
            let text = Text::from(Utf8Bytes::from(numbers(bytes)));
            let own = packed(&packer, &text.clone().own(true)).unwrap();
            assert_eq!(own.len(), bytes.div_ceil(edge));
            assert!(inflated(own.concat(), bytes) == text.plain.as_str());
            assert_eq!(own, packed(&packer, &text.shared(true)).unwrap());
        }
        assert_eq!(packer.idle().len(), 1);
    }

    #[test]
    fn a_text_goes_as_it_is_when_that_is_shorter_or_wanted() {
        let packer = Arc::new(Packer::new(&Compression::default()));
        let text = |text: String| Text::from(Utf8Bytes::from(text));
        assert!(packed(&packer, &text(numbers(5000))).is_none());
        assert!(packed(&packer, &text(numbers(1023)).own(true)).is_none());
        assert!(packed(&packer, &text(numbers(1024)).own(true)).is_some());
        let mut state = 7_u64;
        let mut noise = |bytes: usize| -> String {
            std::iter::repeat_with(|| {
                state ^= state << 13;
                state ^= state >> 7;
                state ^= state << 17;
                char::from(32 + (state >> 20) as u8 % 95)
            })
            .take(bytes)
            .collect()
        };
        // Random letters of these still leave a little to gain; what follows a
        // piece that shrank may be of any kind.
        let mixed = format!("{}{}", numbers(PIECE_BYTES), noise(3 * PIECE_BYTES));
        let pieces = packed(&packer, &text(mixed.clone()).own(true)).unwrap();
        assert!(inflated(pieces.concat(), mixed.len()) == mixed);
        let short = Arc::new(Packer::new(&Compression::default().min_bytes(0)));
        for shared in [false, true] {
            let text = text("{}".into()).own(!shared).shared(shared);
            assert!(packed(&short, &text).is_none());
        }
        assert!(packed(&short, &text(String::new()).shared(true)).is_none());
    }

    #[test]
    fn those_who_send_at_the_same_time_share_every_piece() {
        let packer = Arc::new(Packer::new(&Compression::default()));
        let text = Text::from(Utf8Bytes::from(numbers(300_000))).shared(true);
        let all: Vec<Vec<Bytes>> = std::thread::scope(|scope| {
            let sending: Vec<_> = (0..8)
                .map(|_| scope.spawn(|| packed(&packer, &text).unwrap()))
                .collect();
            sending.into_iter().map(|it| it.join().unwrap()).collect()
        });
        for pieces in &all[1..] {
            for (one, first) in pieces.iter().zip(&all[0]) {
                assert_eq!(one.as_ptr(), first.as_ptr());
            }
        }
        assert!(inflated(all[0].concat(), 300_000) == text.plain.as_str());
    }
}
