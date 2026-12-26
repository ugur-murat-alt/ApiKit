# ADR 0041: Resumable uploads

- Status: accepted, implemented (`uploads`)
- Date: 2026-12-26
- Extends: [ADR 0035](0035-product-evolution-and-data-flows.md)

## Problem

A large file over a mobile line has to go on where the line broke. Every server that
offers this needs the same things: an owner, an offset both sides agree on, one
writer, room, an end for what nobody continues, and one moment at which the file is
there. `byte-streams` has none of them; it is one request.

## The wire format

| | tus 1.0.0 | IETF draft 16 | `PUT` with `Content-Range` |
|-|-|-|-|
| State | stable since 2016 | working group last call since 2026-11-30; no RFC | no specification for resuming; RFC 9110 lets a server refuse it |
| Clients | browsers, iOS, Android, Java, Go, Python and more | `URLSession` since iOS 17, each release with one version of the draft; tus-js-client drafts 03 and 05 | each application its own |
| Asking for the offset | `HEAD` | `HEAD` | by each server's own rule |
| Another place than the offset | 409, nothing is written | the same | by each server's own rule |
| Needs of the server | HTTP | 104 interim responses to be of use in one request | HTTP |

Decision: **tus 1.0.0**, with creation, expiration and termination.

- It is the only one of the three that is both finished and spoken by clients people
  already have. The versions of the draft do not understand each other.
- 104 responses are not possible through Axum today. Without them the draft loses its
  advantage, resuming an upload that began as an ordinary request.
- The draft is the likely successor, by the same people and with the same ideas. So
  the store knows nothing of headers; `wire.rs` alone does. When it is an RFC and a
  client needs it, it can be served beside tus from the same folder.

**No overlap is accepted.** A piece that repeats bytes could be cut, but tus and the
draft both demand 409. The answer has the offset, so a client that lost an answer
needs one more request, never a second copy. Whether repeated bytes are the same ones
could not be told without reading the file again.

Left out: checksums (TLS covers the line, and the application can hash the file),
parallel parts (they need room for several and an order; nothing asked for them), and
sizes that are not known (room could not be reserved).

## Decisions behind it

- **Whoever comes later goes first.** A dead mobile connection looks alive for
  minutes. Refusing the second request would lock the client out for that time. The
  draft recommends the same.
- **Confirmed means on the disk.** An offset is told only after `sync_data`. If that
  fails the system may report success the next time although the bytes are gone, so the
  file goes back to the last confirmed offset instead of trying again.
- **The writer is a task of the application**, not of the request. A client that leaves
  cannot stop a write in the middle, and an ending application waits for it.
- **The record says what the application said.** That a file has left the folder is not
  proof: the process may have ended before the database knew. So `finish` may run
  twice, and its result is written down before the client hears it.
- **A refusal is a value, not a status.** 409 or 429 from a busy database must not
  delete an hour of uploading.
- **What was begun can be taken back.** `finish` may fail after it moved the file, and
  then the upload may be cancelled. Only the application knows what it left, so it is
  asked to `undo` that, also after a restart.
- **Room is reserved before the application is asked.** Uploads that begin together may
  be refused although one of them would fit, but never accepted although they do not.
- **One process for each folder.** Several could share one only with a lock service;
  uploads then need sticky routing anyway.

## Consequences

- Clients that send `PUT` with `Content-Range` have to change: `POST` to begin instead
  of a call of their own, `PATCH` with `Upload-Offset`, and `HEAD` for the offset.
- `finish` has to bear being called twice.
- Small files are dear: each upload also puts its record and its name on the disk. With
  8 clients, files of 256 KiB came in with 20 to 25 MiB/s, against 78 to 124 for a
  handler written by hand with Axum that only writes and syncs the file. For 1 GiB in
  one request the server needed 0.66 to 0.72 ms of processor time for each MiB, the
  handler 0.72 to 0.78. With 8 clients and 64 MiB each it needed more than the handler:
  2.89 to 3.27 ms against 2.24 to 2.78 (one Linux machine, six rounds in turns,
  2026-12-26). Throughput of the large files varied too much with the disk to compare.
- Checked with tus-js-client 4.3.1 through a proxy that cut the line twice. Not checked:
  the clients for iOS and Android.
