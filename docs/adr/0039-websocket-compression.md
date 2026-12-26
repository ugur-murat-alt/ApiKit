# ADR 0039: WebSocket compression

- Status: open. Nothing is implemented; an offer of a client is declined and the
  connection works uncompressed. The choice below is the product owner's.
- Date: 2026-12-26
- Extends: [ADR 0022](0022-realtime-transports.md), [ADR 0038](0038-live-streams.md)
- Measurements: [websocket-compression](../performance/websocket-compression/README.md)

## Problem

Large JSON messages shrink to a third or less. `permessage-deflate` (RFC 7692) is
what browsers speak. Three things have to hold here: an event encoded once for
all followers is compressed once, memory stays counted, and a secret and text an
attacker chose do not end up in one compression context.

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
default has to be off, and the call that signs in must never be compressed. An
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

## Recommendation

D now, and B when an application shows large messages on slow links that it cannot
make smaller; A in parallel, so that B can go again. B is feasible: the gate
that already holds frame headers back to charge them is the place for it. It is
not added silently, because it is the kind of code this project otherwise leaves
to its dependencies.
