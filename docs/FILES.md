# Files

Feature `files` (`apikit` and, for its commands, `apikit-cli`). A handler returns a
file, or anything else that can be read from a position; the package answers what
the request asks for and sends it without holding it in memory.

```rust
use apikit::{axum::extract::Path, files::FileReply, prelude::*};

async fn recording(caller: AuthenticatedRequest, Path(id): Path<u32>) -> ApiResult<FileReply> {
    // Whether the caller may hear it is decided here, before it is opened.
    let path = path_of(&caller.principal, id).await?;
    FileReply::open(path).await
}

let api = Api::new("Radio").route(
    Endpoint::new(HttpMethod::Get, "/recordings/{id}", Access::Authenticated, 200)
        .contract(Contract::default().response_file()),
    recording,
);
```

A complete server: [examples/recordings](../examples/recordings/src/lib.rs).

## What a request can ask for

| Request | Answer |
|-|-|
| `GET` | 200, everything, `Accept-Ranges: bytes`, `ETag`, `Last-Modified` |
| `Range: bytes=100-199`, `bytes=100-`, `bytes=-500` | 206 with that part and `Content-Range` |
| a range that begins after the end | 416 `range_not_satisfiable` with the size |
| a range that is not understood, or several parts | 200, everything |
| `If-Range` with the `ETag` or date of the client's copy | the part if it is still that version, otherwise everything |
| `If-None-Match`, `If-Modified-Since` | 304 if the copy is current |
| `If-Match`, `If-Unmodified-Since` | 412 `file_changed` if it is not |
| `HEAD` | the head of the whole file, nothing is read |

The handler runs for each of them, so access is checked for every part. Its own
headers are kept: `([(CACHE_CONTROL, HeaderValue::from_static("private"))], reply)`.
Without a `Cache-Control` of its own a browser decides by itself how long to keep
a public file; `no-cache` makes it ask every time, which costs a 304.

`FileReply::open` never sees what the request says unless the handler puts it into
the path. **Do not**: `../`, links and special names lead anywhere. Look the path up,
or accept only names that mean nothing to a file system, as the example does.

The type comes from the end of the name; `content_type` sets another. The answer
tells browsers not to guess (`X-Content-Type-Options`). A file somebody uploaded can
still run scripts on your origin when it is shown as `text/html` or
`image/svg+xml`: serve it as `application/octet-stream`, with
`Content-Disposition: attachment`, or from another origin.

## A version

The `ETag` of a file is made of its size and times. A file that was changed less than
two seconds ago has none, because a second change might leave the same times; such an
answer cannot be continued. It differs between copies on several servers: give what
names the content, such as its hash, with `FileReply::etag`.

## Other sources

`FileReply::from_source(source, size)` takes a `FileSource`: `read_at(offset, length)`
gives 1 to `length` bytes. It needs a `FileReply::etag` to be continued, and
`unchanged` if its content can change. The example makes WAV files this way while it
sends them.

## If something changes or fails meanwhile

The size is sent first, so an answer that ends early is a broken transfer for every
HTTP client, never a shorter file. That happens when

- the file got shorter or longer, or was written to: this is asked with the last
  read, **before** the last bytes are sent. Everything until then may be a mixture,
  which the client does not take for whole;
- reading fails, or one read takes longer than the timeout of the route;
- the caller's credential expires;
- the client takes nothing for a while (below), or the application ends and the
  transfer takes longer than `drain_timeout`.

Replace a file by renaming a new one over it: transfers that run go on with the old
one. Up to 64 KiB are read before the answer begins; an error is a 500 then.

A change by somebody who also restores the time of writing is not noticed.

## Slow clients and those that stand still

Once a file is being sent, it no longer counts as a request: neither the deadline nor
the concurrency of the route applies, so an hour on a slow line keeps nobody out.

| `LifecycleConfig` | Default | |
|-|-|-|
| `max_file_transfers` | 256 | files over 64 KiB sent at the same time; more get 503 `file_transfers_busy` with `Retry-After`. Each holds up to 256 KiB |
| `stall_timeout` | 120 s | a client that takes nothing for so long is let go |

A client that goes on taking something is not let go, however slow: on Linux about
1 KiB a second is enough. Elsewhere the system takes more at once and says later that
some of it left; give slow clients more time there. `stall_timeout` holds for every
connection of the application that waits to be written to, not only for files.
Connections with nothing to send are not concerned.

With an HTTP server of your own use [`running.listener(..)`](OPERATIONS.md#inside-another-program),
or it does not hold. A transfer nobody asks to go on ends by itself after about
five minutes more than `stall_timeout`; over HTTP/2, where one stream can stand
still while the connection does not, that is the only limit.

## Limits

- One part in each answer, no `multipart/byteranges`.
- No compression; a proxy can add it for texts.
- A route with files has no `http-cache` and no `idempotency`: both would hold it in
  memory.
- [Object storage](OBJECT-STORAGE.md) has no reads from a position yet; let clients
  read there with a presigned URL, or write a `FileSource` for it.
- Reading and sending overlap, so one client on a very fast link costs more
  processor time than with `tower-http`, for the same or a higher speed. To compare:
  `cargo run --release -p apikit-recordings --example file_cost`.
