# ADR 0039: WebSocket compression

- Status: accepted and implemented as option B, off by default (product owner,
  2026-12-27). The recommendation below was the state of the day before.
- Date: 2026-12-26, decided 2026-12-27
- Extends: [ADR 0022](0022-realtime-transports.md), [ADR 0038](0038-live-streams.md)
- Measurements: [websocket-compression](../performance/websocket-compression/README.md)

## Problem

Large JSON messages shrink to a third or less. `permessage-deflate` (RFC 7692) is
what browsers speak. Three things have to hold here: an event encoded once for
all followers is compressed once, memory stays counted, and a secret and text an
attacker chose do not end up in one compression context.

## Decision

The feature `websocket-compression` adds a layer of our own around tungstenite.
An operation socket agrees to compression with `OperationSocket::compression`, and
the application names what is compressed. Nothing is contributed upstream for now.

**Agreement.** The answer always contains `server_no_context_takeover` and
`client_no_context_takeover`, which a server may demand unasked. An offer with an
unknown, repeated or impossible parameter is declined, and so is one that limits
the server's window to less than 32 KiB: a shared message has one form. Any window
of the client can be read. A client whose offer is declined is served uncompressed.

**Sending.** A text is compressed in pieces of 32 KiB, each when the first
connection is about to send it; the others find it beside the text. Every piece
begins with a fresh compressor that has the 32 KiB before it as its dictionary, so
its bytes depend on nothing but the text, and joined the pieces are one DEFLATE
stream. Measured, this is as short and as fast as one stream. It follows that

- a message of megabytes is never compressed in one go: a piece takes about 0.2 ms,
  and after 0.3 ms a connection lets others run;
- nobody waits for a connection that stopped reading, only for one piece that is
  being compressed at this moment;
- no queue, task or permit of its own is needed, and a connection that ends leaves
  nothing unfinished.

A text that its first piece does not make shorter goes as it is. Pieces are cut
into frames of at most 17 KiB as before, with the mark on the first; pings and pongs
go between them.

**Receiving.** The gate that charges frames before the library reads them takes the
mark off the first frame of a compressed text and passes it on as binary data, which
the library does not check for UTF-8. When the message comes out complete it is
inflated in steps and checked. A longer message is read twice: first only for its
length, so that its memory is charged once and in full. Whoever charged it bit by
bit would hold a part while waiting for others who hold one too.

One thing the RFC allows is refused: data behind a block that ends the stream
(`BFINAL`), in the same message. Otherwise one message could restart the decoder
thousands of times. A client may end its stream there, and none of those tried goes
on behind it.

**DEFLATE** itself is `flate2` with `zlib-rs`, see
[SUPPLY-CHAIN](../SUPPLY-CHAIN.md).

**What was not promised.** "The call that signs in must never be compressed" holds
for what the server sends. A browser compresses its own messages as it likes once
compression is agreed, also this one, and no answer in the handshake can forbid it.
`client_no_context_takeover` limits the harm to that one message, which joins the
credential with nothing an attacker chose unless the client puts it there.

**Left out.** A context between messages would help small live messages most: 654
recorded ones with a median of 213 bytes took 147,982 bytes plain, 17,731 with a
context and 110,813 without. It costs about 400 KB for each connection and one
compression for each receiver. The place for it is there: a compressor owned by the connection instead of the shared one, and a
decoder that is kept. There is no setting for it yet. Binary messages, sockets
without operations and server-sent events are not compressed.

## What the dependency can do

Tungstenite, which owns the protocol here, does not have the extension. Version
0.29, used here, and 0.30 end the connection when a received frame has the bit
that marks a compressed message (`NonZeroReservedBits`), and the README of 0.30
says there is no support. An
[implementation](https://github.com/snapview/tungstenite-rs/pull/328) was merged
in 2023 and taken back days later.

Sending would work through its public API: a raw frame may carry the bit.
Receiving does not, and it cannot be left out. The extension has no way to say
"only the server compresses", and browsers compress once it is agreed.

## Constraints for any solution

- **No context between messages** (`server_no_context_takeover` and
  `client_no_context_takeover`). Only then are the compressed bytes the same for
  every receiver, and only then is no memory held between messages. A context
  kept per connection takes 319 KiB or more; an idle connection takes 31 KiB
  today. The price is a worse ratio for small messages: 79 % instead of 34 % of
  the size at 163 bytes, but 31 % instead of 24 % at 4 KiB.
- **A threshold**, about 1 KiB. Below it a message costs more time than it saves
  bytes.
- **Named by the application**, per operation and per feed, never for a whole
  socket. See the threat below.
- **Bounded inflation.** A received message is charged for what it becomes, up to
  `max_message_bytes`, not for what arrived.

## The threat

Whoever sees the length of encrypted messages learns something about compressed
content. If one message holds a secret and text an attacker chooses, repeated
tries reveal the secret by the length (CRIME, BREACH). TLS does not help.

Without context between messages the danger is limited to one message. It remains
for a reply that repeats part of its input beside a secret, such as a search
result next to a token. Only the application knows which these are, so the
default has to be off, and the reply of the call that signs in must never be
compressed. An
event is the same for all its followers; it is dangerous when it joins a secret
with what one of them wrote.

## Options

| | Once per event | What it takes |
|-|-|-|
| A. Contribute the extension to tungstenite | yes, if it accepts messages that are compressed already | Upstream decides when, and whether at all; least to maintain |
| B. A layer of our own around tungstenite | yes | Negotiation, setting the bit on sending, and on receiving: clear the bit in the frame header, inflate within a bound, check UTF-8 again. DEFLATE itself from `flate2`. It changes frames before the protocol library sees them, so it is protocol code of our own and needs fuzzing and an interoperability suite |
| C. Replace tungstenite by [yawc](https://github.com/infinitefield/yawc) 0.5 | no: it compresses in every connection, and the mark of a compressed frame is not public | A new protocol owner, the memory accounting of ADR 0022 rebuilt on it, and MPL-2.0, which `deny.toml` does not allow |
| D. Leave it out | – | Large data goes over HTTP, which can be compressed in front of the server; events carry what changed instead of everything |

`ratchet_rs` and `soketto` have the extension as well. Their last releases are
from 2024, and they were not examined further.

C gives up what matters most. For an event of 1 KiB, compressing for every
receiver costs each of them 5 to 14 µs of CPU; copying the finished bytes costs
0.1 µs.

## Recommendation before the decision

D now, and B when an application shows large messages on slow links that it cannot
make smaller; A in parallel, so that B can go again. B is feasible: the gate
that already holds frame headers back to charge them is the place for it. It is
not added silently, because it is the kind of code this project otherwise leaves
to its dependencies.
