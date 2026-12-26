# Uploads that go on where they stopped

Feature `uploads` (`apikit` and, for its commands, `apikit-cli`). For files that are
too large to begin again after a broken connection. For small bodies use an ordinary
route, for a stream that is not kept [byte streams](E2-BYTE-STREAMS.md).

```rust
use apikit::{prelude::*, uploads::*}; // `async_trait` is in the prelude

struct Photos;

#[async_trait]
impl UploadRules for Photos {
    /// May this upload begin?
    async fn begin(&self, state: &AppState, caller: Option<&PrincipalContext>,
                   upload: &Upload, reserved: u64) -> ApiResult<()> {
        if stored_by(state, upload.owner()).await? + reserved > QUOTA {
            return Err(over_quota());
        }
        Ok(())
    }

    /// All of it is on the disk.
    async fn finish(&self, state: &AppState, upload: &Upload,
                    file: &UploadedFile) -> ApiResult<Finished> {
        file.move_to(format!("/srv/photos/{}.jpg", upload.id())).await?;
        remember(state, upload.id()).await?; // changes nothing the second time
        Ok(Finished::Accepted)
    }
}

let uploads = Uploads::new("/srv/photos/unfinished", UploadLimits::default(), Photos);
let api = api.uploads("/uploads", Access::Authenticated, uploads);
```

A complete server with a page: [examples/recordings](../examples/recordings/src/lib.rs).

## What a client does

The protocol is [tus 1.0](https://tus.io/protocols/resumable-upload); its clients for
browsers, iOS, Android and others work ([why this one](adr/0041-resumable-uploads.md)).
Every request has `Tus-Resumable: 1.0.0`.

| Request | Answer |
|-|-|
| `POST /uploads`, `Upload-Length: 1000`, `Upload-Metadata: filename <Base64>` | 201, `Location` |
| `HEAD` at that address | 200, `Upload-Offset`: how much is kept |
| `PATCH` there, `Upload-Offset: 300`, `Content-Type: application/offset+octet-stream`, the bytes from there | 204, the new `Upload-Offset` |
| `DELETE` there | 204, what arrived is deleted; 409 `upload_finished` if it was accepted already |

- A piece may have any size, also all the rest. What arrived before a break counts.
- A piece that begins anywhere else than at `Upload-Offset`, earlier or later, is 409
  `upload_offset_mismatch` with the right offset, and nothing is written.
- **The later request goes first.** The connection of the earlier one may be dead
  without the server knowing, so it is ended (409 `upload_taken_over`) instead of
  blocking the upload. Do not ask with `HEAD` while the same client is sending.
- With the last byte the application is asked, and the answer to that request is
  its answer. If it got lost, `HEAD` tells: 200 with the whole length means accepted,
  a refusal comes again as it was, for about an hour.
- 408, 409 with an offset, 500, 503 and no answer at all mean: ask with `HEAD` and go
  on. 500 is also the answer when the application could not decide about the whole file.

For pages of another origin give `uploads::REQUEST_HEADERS` and `RESPONSE_HEADERS` to
the [CORS policy](AUTHENTICATION.md) and allow POST, PATCH and DELETE. With such a policy
every `OPTIONS` is answered as a preflight, without the `Tus-*` headers that tell what
the server can do. The usual clients do not ask for them.

**A refused `PATCH` may be answered before all of it was sent.** The server goes on
taking what comes and throws it away, so that a client that looks at the answer only
after sending gets it: on HTTP/1 connections of `serve*` or `make_service`, for at most
5 seconds without a byte and 30 in all
([details](OPERATIONS.md#clients-that-are-refused-while-they-send)). A client that needs
longer, or has a proxy in between, may see a broken connection instead. Then, too, ask
with `HEAD` and go on.

## From the program itself

Keep a clone of the `Uploads`. It works in handlers and operations, and with
`running.state()` also where no request is: a socket of your own, a timer, a command.

```rust
let running = api.build().await?;
let state = running.state().clone(); // before `serve`, which takes `running`

let upload = uploads.create(&state, Some(&caller), size, metadata).await?;
// The client sends to /uploads/{upload.id()}, as `caller`.

let owner = UploadOwner::of(&caller);
for it in uploads.list_where(|upload| upload.owner() == Some(&owner)) {
    println!("{} of {}", it.received(), it.upload().size());
}
```

- `create` asks `begin` like a `POST` does. An empty file has arrived already, so it asks
  `finish` as well: a refusal is the error of `create`. If `finish` could not decide,
  `create` gives the upload all the same, because it exists and is finished later; a
  `POST` answers with the error then.
- `list_where` has every upload that can go on or waits for `finish`, without asking the
  disk. `received()` is what is on the disk for certain: it does not move while a `PATCH`
  is under way. `idle_left()` is how long it is kept if nobody continues it.
- It lists the uploads of everybody. Show a caller their own ones only.

## What the application decides

`begin` sees who, how large and the metadata. **Metadata is what the client says**:
no path, and no proof of a type; names and values together may have 4096 bytes.
`reserved` is what the unfinished uploads of this owner will need together, this one
included. With `Access::Public` there is no owner: it is this upload alone, and
`max_open_per_owner` does not apply.

`finish` has the last word:

- `Finished::Accepted`: done, and remembered.
- `Finished::Refused(error)`: never, such as something that is not a picture. The file
  is deleted, the client gets the error.
- `Err(..)`, a panic, `finish_timeout`, or the end of the process: undecided. The file
  stays, and `finish` runs **again** when the client asks, or in the background: one
  after another, each about once a minute as long as they are quick. A part of it may have
  happened: `move_to` finds a file it moved before, and a database entry should go by
  `upload.id()`. A complete file is given up only when `finish` still fails after a day,
  counted anew by each start of the server.

If an undecided upload is cancelled or given up, `undo` is called, so that a file that
was moved or an entry that was made does not stay behind. By default it does nothing. It
may be called although `finish` never was, and twice: when `file.path()` is there, the
file was not moved. Moving it back there is enough, it is deleted afterwards.

## Limits

| `UploadLimits` | Default | |
|-|-|-|
| `max_size` | 1 GiB | of one file; 413 |
| `max_open`, `max_open_per_owner` | 1000, 10 | unfinished at once; 507, 429 |
| `max_reserved_bytes` | 20 GiB | declared sizes of all unfinished ones; 507 |
| `idle_timeout` | 1 day | nobody continued it: deleted |
| `finish_timeout` | 60 s | |
| `max_receiving` | 256 | requests that bring bytes; 503 `uploads_busy` |

A `PATCH` takes no place from other requests and has no deadline, only
`LifecycleConfig::stall_timeout` without a byte. `max_body_bytes` does not apply to it.

## The folder, and a restart

One process has the folder at a time; a second one does not start and logs the folder.
`AppError::part()` is then `uploads /files`, with the path they were given, for a program
that can go on without them. Let the old one end first. Every upload has a file with its
bytes and a small record.

When the application ends, running requests are answered with 503 and what they brought
is kept. The next process continues all uploads for their owners. After a crash at least
what was confirmed is there, on Unix also after a power failure; elsewhere the system
cannot be asked to keep the *name* of a new file, so an upload that had just begun may be
gone. An upload that was complete is finished without waiting for its client. Records it
does not understand it leaves alone and logs.

## Taking access away

Change the permission first, then `uploads.cancel_where(|upload| ..)`: it stops those
requests and deletes the files. One that `finish` accepts at that moment stays, although
it is in the count.
