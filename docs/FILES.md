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
headers are kept with 200, 206 and 304: `([(CACHE_CONTROL, HeaderValue::from_static("private"))], reply)`.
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
- the caller's credential expires, or a token given to `FileReply::until` is
  cancelled. What is on its way by then, some hundred KiB, still arrives;
- the client takes nothing for a while (below), or the application ends and the
  transfer takes longer than `drain_timeout`.

Replace a file by renaming a new one over it: transfers that run go on with the old
one. An answer of up to 64 KiB is read before it begins, so an error is a 500 there; a
longer one is a broken transfer from its first byte on.

Not noticed are a change by somebody who also restores the time of writing, and one
through a memory mapping, whose time the system may set much later. Files that are
written like that need a copy, or a `FileSource` that can tell (`unchanged`). The clock
of the file system must have steps of at most 20 milliseconds, as on Linux and Windows
with their usual file systems; a file written less than that ago is opened when it is
over. FAT has steps of two seconds.

## Slow clients and those that stand still

Once a file is being sent, it no longer counts as a request: neither the deadline nor
the concurrency of the route applies, so an hour on a slow line keeps nobody out.

| `LifecycleConfig` | Default | |
|-|-|-|
| `max_file_transfers` | 256 | files over 64 KiB sent at the same time; more get 503 `file_transfers_busy` with `Retry-After`. Each holds up to 256 KiB, and the HTTP server about 400 KiB more for a client that is slow |
| `stall_timeout` | 300 s | a client that takes nothing for so long is let go |

A slow network never counts as nothing. A program that reads slowly can: its system
says that there is room again only once a good part of its buffer is free, and that
buffer grows to megabytes when the transfer began fast. With 300 seconds, clients
that read 64 MiB fast and then 1 to 16 KiB a second were all still served after 15
minutes (Linux, one machine, buffers of up to 6 MiB). Slower ones, and those with a
shorter `stall_timeout`, may be let go. They can continue with `Range`, as players do
after a long pause.

On Windows the server gives its system at most 64 KiB in one write, because that says
nothing until a whole write has left. A client that read 16 KiB a second seemed to take
nothing for up to 18 seconds there. macOS was not measured.

`stall_timeout` holds for every connection of the application that waits to be
written to, not only for files. Connections with nothing to send are not concerned.

Reading takes threads of Tokio, one for each transfer at most and 128 for opening and
short answers. Tokio has 512 unless told otherwise (`max_blocking_threads`); a larger
`max_file_transfers` needs more. When 128 of them hang on a disk that does not answer,
files on other disks wait as well, up to the deadline of their requests.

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
