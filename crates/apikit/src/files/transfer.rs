//! One file on its way to one client.
use super::{conditions::Decision, Asked, FileReply, Found, Source};
use crate::{
    core::CancellationToken,
    request::{RequestControl, TransferPlace},
    ApiError,
};
use axum::{
    body::{Body, Bytes, HttpBody},
    http::{header, HeaderMap, HeaderValue, StatusCode},
    response::Response,
};
use http_body::{Frame, SizeHint};
use std::{
    collections::VecDeque,
    fs::File,
    future::{poll_fn, Future},
    io,
    ops::Range,
    pin::Pin,
    sync::Arc,
    task::{ready, Context, Poll},
    time::{Duration, SystemTime},
};
use tokio::{sync::mpsc, task::AbortHandle, time::timeout};
use tracing::Instrument;

/// Also what is read before the answer begins, so that a small file needs no
/// task, and a disk that fails is an error the client can read.
const CHUNK: usize = 64 * 1024;

/// One is read while one waits and the server writes one or two.
const BUFFERS: usize = 4;

#[derive(Clone, Copy)]
pub(crate) struct Limits {
    /// Of one read.
    pub read: Duration,
    /// Without anything taken from the queue. See [`Limits::new`].
    pub stalled: Duration,
}

impl Limits {
    /// A server does not come back for the next chunk before it has passed on
    /// what it holds, which with the kernel's part may be megabytes. So this is
    /// far longer than a socket may stand still, and only for servers that do not
    /// watch their sockets, and for HTTP/2, where one stream can stand still.
    pub(crate) fn new(read: Duration, stall: Duration) -> Self {
        const HELD_BY_SERVER: u64 = 5 * 1024 * 1024;
        const SLOWEST: u64 = 16 * 1024;
        Self {
            read,
            stalled: stall + Duration::from_secs(HELD_BY_SERVER / SLOWEST),
        }
    }
}

/// The answer to what was asked, and whether it now lives by its own limits
/// instead of those of the request.
pub(crate) async fn answer(
    file: FileReply,
    asked: &Asked,
    response: Response,
    control: &RequestControl,
    limits: Limits,
) -> Result<(Response, bool), ApiError> {
    let (mut parts, _) = response.into_parts();
    let decision = asked.decide(&file);
    describe(&file, &mut parts.headers);
    let part = match decision {
        Decision::PreconditionFailed => {
            return Err(ApiError::new(
                StatusCode::PRECONDITION_FAILED,
                "file_changed",
                "The file is not the version the request names.",
            ));
        }
        Decision::Unsatisfiable => {
            // Written by the caller, after its own handling of errors.
            return Err(ApiError::new(
                StatusCode::RANGE_NOT_SATISFIABLE,
                "range_not_satisfiable",
                "The file has no such part.",
            ));
        }
        Decision::NotModified => {
            parts.status = StatusCode::NOT_MODIFIED;
            parts.headers.remove(header::CONTENT_TYPE);
            // Of what is not sent. Without it Axum says 0.
            parts
                .headers
                .insert(header::CONTENT_LENGTH, file.size.into());
            return Ok((Response::from_parts(parts, Body::empty()), false));
        }
        Decision::Whole => 0..file.size,
        Decision::Part(part) => {
            parts.status = StatusCode::PARTIAL_CONTENT;
            let range = format!("bytes {}-{}/{}", part.start, part.end - 1, file.size);
            let range = HeaderValue::from_str(&range).map_err(ApiError::unexpected)?;
            parts.headers.insert(header::CONTENT_RANGE, range);
            part
        }
    };
    let length = part.end - part.start;
    parts.headers.insert(header::CONTENT_LENGTH, length.into());
    if asked.head || length == 0 {
        return Ok((Response::from_parts(parts, Body::empty()), false));
    }
    if length <= CHUNK as u64 {
        let over = over(file.ended, file.expires);
        let bytes = tokio::select! {
            biased;
            error = over => return Err(error),
            bytes = small(&file.source, part, limits) => bytes.map_err(ApiError::unexpected)?,
        };
        return Ok((Response::from_parts(parts, Body::from(bytes)), false));
    }
    let place = control
        .try_transfer()
        .ok_or_else(crate::request::transfers_busy)?;
    let (sender, chunks) = mpsc::channel(1);
    let work = send(file.source, Arc::new(place), part, limits, sender);
    let task = if !file.ended.is_empty() || file.expires.is_some() {
        // Its end drops the queue, which is a broken transfer. The body is not
        // asked for more while the server still holds some of it.
        let over = over(file.ended, file.expires);
        let kept = file.kept;
        let work = async move {
            let _kept = kept;
            tokio::select! {
                biased;
                _ = over => {},
                () = work => {},
            }
        };
        tokio::spawn(work.in_current_span())
    } else {
        tokio::spawn(work.in_current_span())
    };
    let body = TransferBody {
        chunks,
        remaining: length,
        task: task.abort_handle(),
    };
    Ok((Response::from_parts(parts, Body::new(body)), true))
}

/// Waits until the caller may have it no longer.
async fn over(ended: Vec<CancellationToken>, expires: Option<SystemTime>) -> ApiError {
    let mut ended: Vec<_> = ended
        .into_iter()
        .map(|it| Box::pin(it.cancelled_owned()))
        .collect();
    let any = poll_fn(|cx| {
        if ended.iter_mut().any(|it| it.as_mut().poll(cx).is_ready()) {
            Poll::Ready(())
        } else {
            Poll::Pending
        }
    });
    let left = expires.map(|it| it.duration_since(SystemTime::now()).unwrap_or_default());
    tokio::select! {
        () = any => super::not_found(),
        () = tokio::time::sleep(left.unwrap_or_default()), if left.is_some() => {
            crate::auth::AuthorizationError::Expired.into()
        }
    }
}

/// What a client may know about a file whose part it did not get.
pub(crate) fn unsatisfiable(size: u64, headers: &mut HeaderMap) {
    if let Ok(range) = HeaderValue::from_str(&format!("bytes */{size}")) {
        headers.insert(header::CONTENT_RANGE, range);
    }
}

fn describe(file: &FileReply, headers: &mut HeaderMap) {
    let nosniff = HeaderValue::from_static("nosniff");
    headers
        .entry(header::X_CONTENT_TYPE_OPTIONS)
        .or_insert(nosniff);
    headers.insert(header::CONTENT_TYPE, file.content_type.clone());
    headers.insert(header::ACCEPT_RANGES, HeaderValue::from_static("bytes"));
    if let Some(etag) = &file.etag {
        headers.insert(header::ETAG, etag.clone());
    }
    let modified = file.modified.map(httpdate::fmt_http_date);
    if let Some(Ok(modified)) = modified.map(|time| HeaderValue::from_str(&time)) {
        headers.insert(header::LAST_MODIFIED, modified);
    }
}

async fn small(source: &Source, part: Range<u64>, limits: Limits) -> io::Result<Bytes> {
    let mut offset = part.start;
    let mut read = Vec::new();
    loop {
        let bytes = next(source, &mut offset, part.end, None, None, limits).await?;
        if read.is_empty() && offset == part.end {
            return Ok(bytes);
        }
        read.extend_from_slice(&bytes);
        if offset == part.end {
            return Ok(read.into());
        }
    }
}

/// Ends with the body, which owns this task.
async fn send(
    source: Source,
    place: Arc<TransferPlace>,
    part: Range<u64>,
    limits: Limits,
    chunks: mpsc::Sender<io::Result<Bytes>>,
) {
    let mut offset = part.start;
    let mut sent = VecDeque::with_capacity(BUFFERS);
    while offset < part.end {
        // Memory for each chunk costs more than reading it: once a client has what
        // is in the oldest, it is taken again.
        let used = if sent.len() == BUFFERS {
            sent.pop_front()
        } else {
            None
        };
        let chunk = next(&source, &mut offset, part.end, used, Some(&place), limits).await;
        if let (Ok(chunk), Source::Disk(_)) = (&chunk, &source) {
            sent.push_back(chunk.clone());
        }
        let failed = chunk.is_err();
        if let Err(error) = &chunk {
            tracing::warn!(%error, "file_transfer_failed");
        }
        let taken = timeout(limits.stalled, chunks.send(chunk)).await;
        if taken.is_err() {
            tracing::warn!("file_transfer_stalled");
        }
        if failed || !matches!(taken, Ok(Ok(()))) {
            return;
        }
    }
}

async fn next(
    source: &Source,
    offset: &mut u64,
    end: u64,
    used: Option<Bytes>,
    place: Option<&Arc<TransferPlace>>,
    limits: Limits,
) -> io::Result<Bytes> {
    let length = usize::try_from(end - *offset).map_or(CHUNK, |rest| rest.min(CHUNK));
    let last = |read: usize| *offset + read as u64 == end;
    let work = async {
        match source {
            Source::Disk(disk) => {
                let (disk, place) = (disk.clone(), place.cloned());
                let (from, last) = (*offset, last(length));
                // A disk that does not answer keeps its place, or each new
                // request would take one more thread.
                let long = place.is_some();
                let read = move || {
                    let _place = place;
                    let bytes = read_exact(&disk.file, from, length, used)?;
                    if last && Found::of(&disk.file.metadata()?) != disk.found {
                        return Err(changed());
                    }
                    Ok(bytes)
                };
                if !long {
                    return super::short(read).await;
                }
                tokio::task::spawn_blocking(read)
                    .await
                    .map_err(io::Error::other)?
            }
            Source::Own(own) => {
                let bytes = own.read_at(*offset, length).await?;
                if bytes.is_empty() {
                    return Err(changed());
                }
                if bytes.len() > length {
                    return Err(io::Error::other("a file source gave more than was asked"));
                }
                if last(bytes.len()) {
                    own.unchanged().await?;
                }
                Ok(bytes)
            }
        }
    };
    let bytes = timeout(limits.read, work)
        .await
        .map_err(|_| io::Error::from(io::ErrorKind::TimedOut))??;
    *offset += bytes.len() as u64;
    Ok(bytes)
}

fn changed() -> io::Error {
    io::Error::other("the file changed while it was sent")
}

fn read_exact(file: &File, offset: u64, length: usize, used: Option<Bytes>) -> io::Result<Bytes> {
    let used = used.and_then(|used| used.try_into_mut().ok());
    let mut bytes = used.unwrap_or_default();
    bytes.resize(length, 0);
    let mut filled = 0;
    while filled < length {
        match read_at(file, &mut bytes[filled..], offset + filled as u64) {
            Ok(0) => return Err(changed()),
            Ok(read) => filled += read,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(bytes.freeze())
}

#[cfg(unix)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::unix::fs::FileExt::read_at(file, buffer, offset)
}

#[cfg(windows)]
fn read_at(file: &File, buffer: &mut [u8], offset: u64) -> io::Result<usize> {
    std::os::windows::fs::FileExt::seek_read(file, buffer, offset)
}

struct TransferBody {
    chunks: mpsc::Receiver<io::Result<Bytes>>,
    remaining: u64,
    task: AbortHandle,
}

impl Drop for TransferBody {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl HttpBody for TransferBody {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
    ) -> Poll<Option<Result<Frame<Bytes>, io::Error>>> {
        if self.remaining == 0 {
            return Poll::Ready(None);
        }
        // An end that comes early is an error, never a shorter file.
        let chunk = ready!(self.chunks.poll_recv(cx)).unwrap_or_else(|| Err(changed()));
        Poll::Ready(Some(chunk.map(|bytes| {
            self.remaining -= bytes.len() as u64;
            Frame::data(bytes)
        })))
    }

    fn is_end_stream(&self) -> bool {
        self.remaining == 0
    }

    fn size_hint(&self) -> SizeHint {
        SizeHint::with_exact(self.remaining)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::files::FileSource;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Counts the reads and tells when it is let go.
    struct Watched {
        reads: AtomicUsize,
        _alive: mpsc::Sender<()>,
    }

    #[async_trait::async_trait]
    impl FileSource for Watched {
        async fn read_at(&self, _: u64, length: usize) -> io::Result<Bytes> {
            self.reads.fetch_add(1, Ordering::SeqCst);
            Ok(vec![7; length].into())
        }
    }

    async fn transfer(limits: Limits) -> (RequestControl, Response, mpsc::Receiver<()>) {
        let control = RequestControl::new(1).with_transfers(1);
        let (alive, gone) = mpsc::channel(1);
        let source = Watched {
            reads: AtomicUsize::new(0),
            _alive: alive,
        };
        let file = FileReply::from_source(source, 10 * CHUNK as u64);
        let asked = Asked::of(&axum::extract::Request::new(Body::empty()));
        let empty = Response::new(Body::empty());
        let (response, sends) = answer(file, &asked, empty, &control, limits).await.unwrap();
        assert!(sends);
        assert_eq!(control.active(), 1);
        (control, response, gone)
    }

    const LIMITS: Limits = Limits {
        read: Duration::from_secs(5),
        stalled: Duration::from_secs(400),
    };

    #[tokio::test(start_paused = true)]
    async fn a_server_that_never_comes_back_keeps_no_file_open() {
        let (control, response, mut gone) = transfer(LIMITS).await;
        let waits = timeout(Duration::from_secs(399), gone.recv()).await;
        assert!(waits.is_err(), "let go too early");
        assert_eq!(timeout(Duration::from_secs(2), gone.recv()).await, Ok(None));
        assert_eq!(control.active(), 0);
        // What arrives is a broken transfer.
        let length = 11 * CHUNK;
        assert!(axum::body::to_bytes(response.into_body(), length)
            .await
            .is_err());
    }

    #[tokio::test(start_paused = true)]
    async fn a_chunk_that_was_read_long_ago_is_not_late() {
        let (control, response, _gone) = transfer(LIMITS).await;
        let mut body = response.into_body();
        let mut length = 0;
        while !body.is_end_stream() {
            // Longer than a read may take.
            tokio::time::sleep(Duration::from_secs(300)).await;
            let frame = std::future::poll_fn(|cx| Pin::new(&mut body).poll_frame(cx)).await;
            length += frame.unwrap().unwrap().into_data().unwrap().len();
        }
        assert_eq!(length, 10 * CHUNK);
        tokio::task::yield_now().await;
        assert_eq!(control.active(), 0);
    }

    #[tokio::test]
    async fn a_client_that_leaves_ends_the_task() {
        let (control, response, mut gone) = transfer(LIMITS).await;
        drop(response);
        assert_eq!(gone.recv().await, None);
        assert_eq!(control.active(), 0);
    }
}
