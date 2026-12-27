//! Compressed messages, honest and otherwise.
use super::{
    super::super::packed::{Compression, Text},
    *,
};
use flate2::{Compress, Decompress, FlushCompress, FlushDecompress};

fn packer() -> Option<Arc<Packer>> {
    Some(Arc::new(Packer::new(&Compression::default())))
}

/// The payload of a compressed message, by another way than the server's own.
fn deflated(text: &[u8], level: u32) -> Vec<u8> {
    let mut bytes = Vec::with_capacity(text.len() + text.len() / 8 + 100);
    let mut state = Compress::new(flate2::Compression::new(level), false);
    state
        .compress_vec(text, &mut bytes, FlushCompress::Sync)
        .unwrap();
    assert_eq!(state.total_in(), text.len() as u64);
    bytes.truncate(bytes.len() - 4);
    bytes
}

fn marked(mut frame: Vec<u8>) -> Vec<u8> {
    frame[0] |= 0x40;
    frame
}

fn compressed(text: &str) -> Vec<u8> {
    marked(frame(1, true, &deflated(text.as_bytes(), 6)))
}

struct Random(u64);

impl Random {
    fn below(&mut self, limit: usize) -> usize {
        self.0 = self
            .0
            .wrapping_mul(6_364_136_223_846_793_005)
            .wrapping_add(1_442_695_040_888_963_407);
        (self.0 >> 33) as usize % limit
    }
}

/// Everything the other side sends; it stays connected until the test is over.
fn sending(
    mut peer: DuplexStream,
    parts: Vec<Vec<u8>>,
) -> tokio::task::JoinHandle<Option<DuplexStream>> {
    tokio::spawn(async move {
        for part in parts {
            peer.write_all(&part).await.ok()?;
            tokio::task::yield_now().await;
        }
        Some(peer)
    })
}

/// Both kinds in any order and cut anywhere, with pings inside the messages.
#[tokio::test]
async fn compressed_and_plain_messages_arrive_whole_in_any_mix() {
    let mut random = Random(11);
    let server = server(2_000_000);
    // What does not shrink gets a little longer, and the limit is for both.
    let (mut wire, peer) = server.wire_with(100_100, packer());
    let lengths = [0, 5, 900, 1025, 5000, 16_384, 16_385, 40_000, 99_999];
    let (mut sent, mut bytes) = (Vec::new(), Vec::new());
    for index in 0..300 {
        let length = lengths[random.below(lengths.len())];
        let content: String = (0..length)
            .map(|at| char::from(b'a' + ((at % 1000 * (at % 777) + index) % 26) as u8))
            .collect();
        let packs = random.below(3) > 0;
        let payload = if packs {
            deflated(content.as_bytes(), [0, 1, 6][random.below(3)])
        } else {
            content.clone().into_bytes()
        };
        let mark = |frame| if packs { marked(frame) } else { frame };
        if random.below(2) == 0 {
            let (first, rest) = payload.split_at(random.below(payload.len() + 1));
            let (second, last) = rest.split_at(random.below(rest.len() + 1));
            bytes.extend(mark(frame(1, false, first)));
            bytes.extend(frame(9, true, b"between"));
            bytes.extend(frame(0, false, second));
            bytes.extend(frame(0, true, last));
        } else {
            bytes.extend(mark(frame(1, true, &payload)));
        }
        sent.push(content);
    }
    let mut parts = Vec::new();
    while !bytes.is_empty() {
        let most = if random.below(4) == 0 { 20 } else { 30_000 };
        let end = (1 + random.below(most)).min(bytes.len());
        parts.push(bytes.drain(..end).collect());
    }
    let writing = sending(peer, parts);
    let mut kept = VecDeque::new();
    for content in sent {
        let (received, charge) = loop {
            let received = wire.receive().await.unwrap();
            let received = received.unwrap_or_else(|error| {
                panic!("{error:?} instead of {} bytes", content.len());
            });
            match received.message {
                Message::Text(text) => break (text, received.charge),
                Message::Ping(_) => wire.flush().await.unwrap(),
                other => panic!("{other:?}"),
            }
        };
        assert!(received.as_str() == content, "{} bytes", content.len());
        assert_eq!(charge.is_some(), content.len() > SMALL_BYTES);
        if let Some(charge) = &charge {
            assert!(charge.bytes() >= content.len());
        }
        kept.push_back((received, charge));
        if kept.len() > 3 {
            kept.pop_front();
        }
    }
    drop((wire, writing.await, kept));
    assert_eq!(server.used(), 0);
}

#[tokio::test]
async fn broken_messages_end_the_connection_and_leave_nothing_charged() {
    let long = "a long text ".repeat(4000);
    let whole = deflated(long.as_bytes(), 6);
    let middle = whole.len() / 2;
    let two = |second: Vec<u8>| [marked(frame(1, false, &whole[..middle])), second].concat();
    let mut bits = frame(1, true, &whole);
    bits[0] |= 0x60;
    let mut ended = Vec::with_capacity(1000);
    Compress::new(flate2::Compression::fast(), false)
        .compress_vec(b"{}", &mut ended, FlushCompress::Finish)
        .unwrap();
    let protocol = ConnectionError::Protocol;
    let cases = [
        ("nothing", marked(frame(1, true, b"")), protocol),
        (
            "no DEFLATE",
            marked(frame(1, true, b"\xff\xff\xff")),
            protocol,
        ),
        (
            "cut off",
            marked(frame(1, true, &whole[..middle])),
            protocol,
        ),
        (
            "text behind its end",
            marked(frame(1, true, &[&ended[..], b"more"].concat())),
            protocol,
        ),
        (
            "end after end",
            marked(frame(1, true, &ended.repeat(3000))),
            protocol,
        ),
        (
            "no UTF-8",
            marked(frame(1, true, &deflated(b"\xff\xfe{}", 6))),
            protocol,
        ),
        (
            "half a character",
            marked(frame(1, true, &deflated(&"ü".as_bytes()[..1], 6))),
            protocol,
        ),
        (
            "marked twice",
            two(marked(frame(0, true, &whole[middle..]))),
            protocol,
        ),
        ("one inside another", two(compressed("{}")), protocol),
        ("a marked ping", marked(frame(9, true, b"ping")), protocol),
        ("another bit", bits, protocol),
        (
            "longer than allowed",
            compressed(&"x".repeat(100_001)),
            ConnectionError::MessageTooLarge,
        ),
        (
            "a bomb",
            compressed(&"x".repeat(50_000_000)),
            ConnectionError::MessageTooLarge,
        ),
    ];
    let server = server(1_000_000);
    for (name, bytes, expected) in cases {
        let (mut wire, peer) = server.wire_with(100_000, packer());
        let writing = sending(peer, vec![compressed("{}"), bytes]);
        let (first, _) = text(&mut wire).await;
        assert_eq!(first, "{}");
        let error = wire.receive().await.unwrap().err();
        assert_eq!(error, Some(expected), "{name}");
        // What a longer message became was never paid for, as it was not kept.
        assert!(server.used() < 300_000, "{name}: {}", server.used());
        drop((wire, writing.await));
        assert_eq!(server.used(), 0, "{name}");
    }
}

/// A client may end its stream, though none needs to.
#[tokio::test]
async fn a_stream_with_an_end_is_a_whole_message() {
    let server = server(1_000_000);
    let (mut wire, peer) = server.wire_with(100_000, packer());
    let content = "an ended text ".repeat(3000);
    let mut ended = Vec::with_capacity(content.len());
    Compress::new(flate2::Compression::fast(), false)
        .compress_vec(content.as_bytes(), &mut ended, FlushCompress::Finish)
        .unwrap();
    // RFC 7692, 7.2.3.4: with the byte that makes room for the usual end.
    let padded = [&ended[..], &[0]].concat();
    let bytes = [ended, padded].map(|it| marked(frame(1, true, &it)));
    let writing = sending(peer, bytes.into());
    for _ in 0..2 {
        assert!(text(&mut wire).await.0 == content);
    }
    drop((wire, writing.await));
    // Around the length that is written at once, wherever the end comes out.
    for length in 16_300..17_200 {
        let (mut wire, peer) = server.wire_with(100_000, packer());
        let mut ended = Vec::with_capacity(1000);
        Compress::new(flate2::Compression::new(6), false)
            .compress_vec(&vec![b'x'; length], &mut ended, FlushCompress::Finish)
            .unwrap();
        let writing = sending(peer, vec![marked(frame(1, true, &ended))]);
        assert_eq!(text(&mut wire).await.0.len(), length);
        drop((wire, writing.await));
    }
    assert_eq!(server.used(), 0);
}

#[tokio::test]
async fn whoever_has_not_signed_in_gets_no_more_than_a_small_message_read() {
    for (length, expected) in [
        (READ_BYTES, None),
        (READ_BYTES + 1, Some(ConnectionError::MessageTooLarge)),
        (50_000_000, Some(ConnectionError::MessageTooLarge)),
    ] {
        let server = server(1_000_000);
        let (mut wire, peer) = server.wire_with(100_000, packer());
        wire.gate().sealed = true;
        let writing = sending(peer, vec![compressed(&"x".repeat(length))]);
        let received = wire.receive().await.unwrap();
        assert_eq!(received.err(), expected, "{length}");
        drop((wire, writing.await));
        assert_eq!(server.used(), 0);
    }
}

#[tokio::test(start_paused = true)]
async fn a_message_waits_once_for_all_the_memory_it_becomes() {
    let server = server(600_000);
    let (mut wire, peer) = server.wire_with(400_000, packer());
    let others = server
        .memory
        .try_reserve(super::super::super::Own::Ordinary, 590_000);
    let content = "x".repeat(300_000);
    // It is small itself, and so are the two behind it.
    let parts = vec![compressed(&content), compressed("{}"), compressed(&content)];
    let writing = sending(peer, parts);
    for _ in 0..10 {
        assert!(poll!(pin!(wire.receive())).is_pending());
        tokio::task::yield_now().await;
    }
    let is_waiting = wire.inflating.as_ref().unwrap().is_waiting();
    assert!(is_waiting && wire.is_receiving());
    assert_eq!(server.used(), 590_000);
    drop(others);
    let (received, charge) = text(&mut wire).await;
    assert!(received == content);
    assert_eq!(server.used(), content.len());
    assert_eq!(charge.unwrap().bytes(), content.len());
    assert_eq!(text(&mut wire).await.0, "{}");
    let others = server
        .memory
        .try_reserve(super::super::super::Own::Ordinary, 590_000);
    let since = Instant::now();
    let error = wire.receive().await.unwrap().err();
    assert_eq!(error, Some(ConnectionError::Capacity));
    assert_eq!(since.elapsed().as_secs(), PATIENCE.as_secs());
    drop((others, wire, writing.await));
    assert_eq!(server.used(), 0);
}

#[cfg(feature = "operations")]
#[tokio::test(start_paused = true)]
async fn a_compressed_message_does_not_wait_while_nobody_reads() {
    let server = server(600_000);
    let (mut wire, peer) = server.wire_with(400_000, packer());
    let content = "x".repeat(300_000);
    let writing = sending(peer, vec![compressed(&content)]);
    let others = server
        .memory
        .try_reserve(super::super::super::Own::Ordinary, 590_000)
        .ok()
        .unwrap();
    pauses_while_it_waits(&server, &mut wire, others, &content).await;
    drop((wire, writing.await));
    assert_eq!(server.used(), 0);
}

#[tokio::test]
async fn nothing_is_read_from_messages_nobody_wants() {
    let server = server(600_000);
    let (mut wire, peer) = server.wire_with(400_000, packer());
    let others = server
        .memory
        .try_reserve(super::super::super::Own::Ordinary, 590_000);
    let large = compressed(&"x".repeat(300_000));
    let (half, rest) = large.split_at(large.len() / 2);
    let parts = vec![
        large.clone(),
        half.to_vec(),
        [rest, &frame(8, true, &1000_u16.to_be_bytes())].concat(),
    ];
    let writing = sending(peer, parts);
    for _ in 0..10 {
        assert!(poll!(pin!(wire.receive())).is_pending());
        tokio::task::yield_now().await;
    }
    assert!(wire.inflating.is_some());
    wire.ignore_messages();
    assert!(wire.inflating.is_none());
    let received = wire.receive().await.unwrap().unwrap();
    assert!(matches!(received.message, Message::Close(Some(_))));
    drop((others, wire, writing.await));
    assert_eq!(server.used(), 0);
}

/// One poll reads and compresses only so much, whatever has arrived.
#[tokio::test]
async fn many_expensive_messages_let_others_run() {
    let server = server(60_000_000);
    let (mut wire, peer) = server.wire_with(4_000_000, packer());
    let one = compressed(&"x".repeat(4_000_000));
    // All of them fit into one read.
    let writing = sending(peer, vec![one.repeat(3)]);
    tokio::task::yield_now().await;
    let mut rounds = 0;
    let mut left = 3;
    while left > 0 {
        rounds += 1;
        wire.begin_turn();
        while let Poll::Ready(received) = poll!(std::future::poll_fn(|cx| wire.poll_message(cx))) {
            assert_eq!(received.unwrap().unwrap().message.len(), 4_000_000);
            left -= 1;
            if left == 0 {
                break;
            }
        }
        tokio::task::yield_now().await;
    }
    assert!(rounds >= 3, "{rounds}");
    drop((wire, writing.await));
    assert_eq!(server.used(), 0);
}

/// However little a large message is while it arrives, no step writes more than
/// 16 KiB of it, and a turn whose time is used up allows a single one.
#[tokio::test]
async fn a_large_message_is_read_in_small_steps() {
    let server = server(60_000_000);
    let (mut wire, peer) = server.wire_with(4_000_000, packer());
    let writing = sending(peer, vec![compressed(&"x".repeat(4_000_000))]);
    tokio::task::yield_now().await;
    let mut turns = 0;
    'reading: loop {
        turns += 1;
        wire.begin_turn();
        wire.turn.spent = Turn::LONGEST;
        for _ in 0..3 {
            let next = poll!(std::future::poll_fn(|cx| wire.poll_message(cx)));
            if let Poll::Ready(received) = next {
                assert_eq!(received.unwrap().unwrap().message.len(), 4_000_000);
                break 'reading;
            }
        }
        tokio::task::yield_now().await;
    }
    assert!(turns >= 2 * (4_000_000 / READ_BYTES), "{turns}");
    drop((wire, writing.await));
    assert_eq!(server.used(), 0);
}

/// What is too long is noticed where it becomes so, not at its end.
#[tokio::test]
async fn a_bomb_is_not_read_to_its_end() {
    let server = server(1_000_000);
    let (mut wire, peer) = server.wire_with(100_000, packer());
    let writing = sending(peer, vec![compressed(&"x".repeat(50_000_000))]);
    tokio::task::yield_now().await;
    let mut steps = 0;
    let error = loop {
        steps += 1;
        wire.begin_turn();
        wire.turn.spent = Turn::LONGEST;
        let next = poll!(std::future::poll_fn(|cx| wire.poll_message(cx)));
        if let Poll::Ready(received) = next {
            break received.unwrap().err();
        }
        tokio::task::yield_now().await;
    };
    assert_eq!(error, Some(ConnectionError::MessageTooLarge));
    // The whole of it would take 3000.
    assert!(steps < 30, "{steps}");
    drop((wire, writing.await));
    assert_eq!(server.used(), 0);
}

/// Damaged and invented messages: whatever comes out is what the library reads
/// from the same bytes, and everything is given back.
#[tokio::test]
async fn invented_input_does_no_harm() {
    let mut random = Random(5);
    let limit = 60_000;
    let server = server(1_000_000);
    let texts = ["{\"id\":1}".to_owned(), "abcdefgh ".repeat(5000), {
        (0..20_000)
            .map(|at| char::from(b' ' + (at * 7 % 90) as u8))
            .collect()
    }];
    let (mut whole, mut refused) = (0, 0);
    for round in 0..6000 {
        let mut payload = match round % 3 {
            0 => (0..random.below(300))
                .map(|_| random.below(256) as u8)
                .collect(),
            _ => deflated(
                texts[random.below(3)].as_bytes(),
                [0, 1, 6][random.below(3)],
            ),
        };
        for _ in 0..random.below(4) {
            if !payload.is_empty() {
                let at = random.below(payload.len());
                match random.below(3) {
                    0 => payload[at] ^= 1 << random.below(8),
                    1 => payload.truncate(at),
                    _ => payload.insert(at, random.below(256) as u8),
                }
            }
        }
        let (mut wire, peer) = server.wire_with(limit, packer());
        let cut = random.below(payload.len() + 1);
        let bytes = [
            marked(frame(1, false, &payload[..cut])),
            frame(9, true, b""),
            frame(0, true, &payload[cut..]),
        ]
        .concat();
        let writing = sending(peer, vec![bytes]);
        let result = loop {
            match wire.receive().await.unwrap() {
                Ok(received) if received.message.is_ping() => {}
                result => break result,
            }
        };
        let mut reference = Vec::with_capacity(limit + 1);
        let mut stream = payload;
        stream.extend([0, 0, 0xff, 0xff]);
        let read =
            Decompress::new(false).decompress_vec(&stream, &mut reference, FlushDecompress::Sync);
        match result {
            Ok(received) => {
                whole += 1;
                assert!(read.is_ok());
                assert!(received.message.into_data() == reference);
            }
            Err(ConnectionError::MessageTooLarge) => assert!(reference.len() > limit),
            Err(error) => {
                refused += 1;
                assert_eq!(error, ConnectionError::Protocol);
            }
        }
        drop((wire, writing.await));
        assert_eq!(server.used(), 0);
    }
    assert!(whole > 500 && refused > 500, "{whole} {refused}");
}

/// The same for the frames around the messages.
#[tokio::test]
async fn invented_frames_do_no_harm() {
    let mut random = Random(77);
    let server = server(1_000_000);
    let good = [
        compressed(&"abc ".repeat(3000)),
        frame(9, true, b"ping"),
        marked(frame(1, false, &deflated(b"{}", 6))),
        frame(0, true, b""),
        frame(1, true, b"plain"),
    ]
    .concat();
    for _ in 0..4000 {
        let mut bytes = good.clone();
        for _ in 0..1 + random.below(4) {
            let at = random.below(bytes.len());
            // Mostly where frames begin.
            let at = if random.below(2) == 0 { at } else { at % 12 };
            bytes[at] = random.below(256) as u8;
        }
        let (mut wire, peer) = server.wire_with(60_000, packer());
        let cut = random.below(bytes.len());
        let rest = bytes.split_off(cut);
        let writing = tokio::spawn(async move {
            let mut peer = peer;
            let _ = peer.write_all(&bytes).await;
            tokio::task::yield_now().await;
            let _ = peer.write_all(&rest).await;
        });
        while let Some(Ok(received)) = wire.receive().await {
            // Binary only when the client said so.
            assert!(received.message.len() <= 60_000);
        }
        drop((wire, writing.await));
        assert_eq!(server.used(), 0);
    }
}

/// Flushes as a connection does, which gives others the thread in between.
async fn flush(wire: &mut Wire<DuplexStream>) {
    std::future::poll_fn(|cx| {
        wire.begin_turn();
        Pin::new(&mut *wire).poll_flush(cx)
    })
    .await
    .unwrap();
}

/// Reads what the server sent: the first byte and the payload of each frame.
async fn frames(peer: &mut DuplexStream) -> Vec<(u8, Vec<u8>)> {
    let mut frames = Vec::new();
    loop {
        let mut head = [0; 2];
        peer.read_exact(&mut head).await.unwrap();
        let length = match head[1] {
            126 => peer.read_u16().await.unwrap().into(),
            short => usize::from(short),
        };
        let mut payload = vec![0; length];
        peer.read_exact(&mut payload).await.unwrap();
        frames.push((head[0], payload));
        if head[0] & 0x80 != 0 {
            return frames;
        }
    }
}

#[tokio::test]
async fn a_compressed_text_leaves_in_pieces_and_stays_charged_until_the_last() {
    let server = server(2_000_000);
    let (mut wire, mut peer) = server.wire_with(1000, packer());
    let mut random = Random(3);
    let long: String = (0..600_000)
        .map(|_| char::from(b' ' + random.below(60) as u8))
        .collect();
    let charge = server
        .memory
        .try_reserve(super::super::super::Own::Ordinary, long.len())
        .ok();
    let text = |content: &str, packs| Text::from(Utf8Bytes::from(content.to_owned())).own(packs);
    wire.start_text(text(&long, true), charge).unwrap();
    assert!(poll!(pin!(wire.flush())).is_pending());
    assert_eq!(server.used(), long.len());
    assert_eq!(wire.take_saved(), 0);
    let mut sent = { tokio::join!(flush(&mut wire), frames(&mut peer)).1 };
    assert_eq!(server.used(), 0);
    assert!(sent.len() > 10);
    assert!(sent.iter().all(|(_, it)| it.len() <= FRAME_BYTES));
    let first_bytes: Vec<u8> = sent.iter().map(|(first, _)| *first).collect();
    assert_eq!(first_bytes[0], 0x41);
    assert!(first_bytes[1..first_bytes.len() - 1]
        .iter()
        .all(|it| *it == 0));
    assert_eq!(first_bytes.last(), Some(&0x80));
    let mut stream: Vec<u8> = sent.drain(..).flat_map(|(_, payload)| payload).collect();
    assert_eq!(wire.take_saved(), long.len() - stream.len());
    stream.extend([0, 0, 0xff, 0xff]);
    let mut read = Vec::with_capacity(long.len() + 1);
    Decompress::new(false)
        .decompress_vec(&stream, &mut read, FlushDecompress::Sync)
        .unwrap();
    assert!(read == long.as_bytes());
    // Too short, and not allowed.
    for (content, packs) in [("short", true), (&long[..5000], false)] {
        wire.start_text(text(content, packs), None).unwrap();
        flush(&mut wire).await;
        let sent = frames(&mut peer).await;
        assert_eq!(sent, [(0x81, content.as_bytes().to_vec())]);
        assert_eq!(wire.take_saved(), 0);
    }
}
