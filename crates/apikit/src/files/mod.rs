//! Files, and anything else that can be read from a position, as answers.
//!
//! A handler decides who may have which file and returns a [`FileReply`]. What
//! the request asks for beyond that is answered here: a part of it (`Range`,
//! `If-Range`), whether a copy is still current (`ETag`, `Last-Modified`), and
//! `HEAD`. The content is never held as a whole.
//!
//! ```
//! # use apikit_rs::{files::FileReply, prelude::*, axum::extract::Path};
//! async fn recording(Path(id): Path<u32>) -> ApiResult<FileReply> {
//!     // Whether the caller may hear it is decided here, before it is opened.
//!     FileReply::open(format!("/srv/recordings/{id}.ogg")).await
//! }
//! let api = Api::new("radio").route(
//!     Endpoint::new(HttpMethod::Get, "/recordings/{id}", Access::Public, 200)
//!         .contract(Contract::default().response_file()),
//!     recording,
//! );
//! # api.check().unwrap();
//! ```
use crate::{core::CancellationToken, ApiError, ApiResult};
use async_trait::async_trait;
use axum::{
    body::{Body, Bytes},
    http::{HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use std::{
    fs::File,
    io,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};

use tokio::sync::Semaphore;

mod conditions;
mod folder;
mod links;
mod media;
mod transfer;

pub(crate) use conditions::Asked;
pub use folder::StaticFolder;
pub use links::{ReadLink, ReadLinkLimits, ReadLinks};
pub(crate) use transfer::{answer, unsatisfiable, Limits};

/// Something of a known size that is read by position, such as an object in a
/// database or an archive.
#[async_trait]
pub trait FileSource: Send + Sync + 'static {
    /// From 1 to `length` bytes from `offset`; never asked beyond the size.
    ///
    /// The time each call may take is the one of the route. A call that took
    /// longer, or whose client left, is dropped.
    async fn read_at(&self, offset: u64, length: usize) -> io::Result<Bytes>;

    /// Asked after the last read and before the last bytes are sent: fails if
    /// the content is no longer what it was at the first one. The client then
    /// sees a broken transfer instead of a mixture.
    async fn unchanged(&self) -> io::Result<()> {
        Ok(())
    }
}

/// A file as the answer of a route with
/// [`Contract::response_file`](crate::Contract::response_file).
///
/// Headers of the handler are kept: `([(CACHE_CONTROL, "private")], reply)`.
/// Browsers are told not to guess another type than
/// [`content_type`](Self::content_type) (`X-Content-Type-Options`). A file that
/// somebody uploaded should not be shown as `text/html` or `image/svg+xml` on the
/// origin of an application: it could run scripts there.
#[derive(Clone)]
pub struct FileReply {
    source: Source,
    size: u64,
    content_type: HeaderValue,
    etag: Option<HeaderValue>,
    modified: Option<SystemTime>,
    ended: Vec<CancellationToken>,
    expires: Option<SystemTime>,
    /// Until it was sent.
    kept: Option<ReadLink>,
}

#[derive(Clone)]
enum Source {
    Disk(Arc<DiskFile>),
    Own(Arc<dyn FileSource>),
}

struct DiskFile {
    file: File,
    found: Found,
}

/// What tells that an open file was written to. The time of its last change of
/// any kind is not among it: deleting or replacing the name changes that too, and
/// the open file is still the old one as a whole.
#[derive(Clone, Copy, PartialEq)]
struct Found {
    size: u64,
    written: Option<SystemTime>,
}

impl Found {
    fn of(metadata: &std::fs::Metadata) -> Self {
        Self {
            size: metadata.len(),
            written: metadata.modified().ok(),
        }
    }
}

/// The clock for files goes in steps: of up to 16 ms on Windows, less on Linux. Two
/// writes within one leave the same time.
const CLOCK_STEP: Duration = Duration::from_millis(20);

/// The same with a margin for file systems whose clock is far coarser, for versions
/// that clients keep.
const SETTLED: Duration = Duration::from_secs(2);

impl FileReply {
    /// A regular file. Its type is taken from the end of its name.
    ///
    /// A missing one, one that may not be read and anything else than a file is
    /// 404 `file_not_found`. **Never build the path from what a request says**:
    /// `../` and links lead anywhere.
    pub async fn open(path: impl Into<PathBuf>) -> ApiResult<Self> {
        let path = path.into();
        blocking(move || {
            // Opening a pipe would wait for its other end.
            if !std::fs::metadata(&path)?.is_file() {
                return Err(io::ErrorKind::NotFound.into());
            }
            let reply = Self::read(File::open(&path)?)?;
            Ok(reply.content_type(media::of(&path)))
        })
        .await
    }

    /// A file that is open already.
    pub async fn from_file(file: File) -> ApiResult<Self> {
        blocking(move || Self::read(file)).await
    }

    /// `size` bytes of something else. Without an [`etag`](Self::etag) a client
    /// can ask for parts but not continue a transfer that broke off.
    pub fn from_source(source: impl FileSource, size: u64) -> Self {
        Self {
            source: Source::Own(Arc::new(source)),
            size,
            content_type: media::UNKNOWN,
            etag: None,
            modified: None,
            ended: Vec::new(),
            expires: None,
            kept: None,
        }
    }

    fn read(file: File) -> io::Result<Self> {
        let mut metadata = file.metadata()?;
        if !metadata.is_file() {
            return Err(io::ErrorKind::NotFound.into());
        }
        let age = |metadata: &std::fs::Metadata| {
            let written = metadata.modified().ok()?;
            SystemTime::now().duration_since(written).ok()
        };
        if let Some(rest) = age(&metadata).and_then(|age| CLOCK_STEP.checked_sub(age)) {
            // From then on every change leaves another time.
            std::thread::sleep(rest);
            metadata = file.metadata()?;
        }
        let found = Found::of(&metadata);
        // Restoring a backup or unpacking a release sets the time of writing, and
        // for many files to the same.
        #[cfg(unix)]
        let changed = {
            use std::os::unix::fs::MetadataExt;
            let nanos = u64::try_from(metadata.ctime_nsec()).unwrap_or(0);
            u64::try_from(metadata.ctime())
                .ok()
                .map(|seconds| SystemTime::UNIX_EPOCH + Duration::new(seconds, nanos as u32))
        };
        #[cfg(not(unix))]
        let changed = found.written;
        let settled = changed.is_some_and(|changed| {
            SystemTime::now()
                .duration_since(changed)
                .is_ok_and(|age| age >= SETTLED)
        });
        let nanos = |time: Option<SystemTime>| {
            time.and_then(|time| time.duration_since(SystemTime::UNIX_EPOCH).ok())
                .map_or(0, |time| time.as_nanos())
        };
        let etag = settled.then(|| {
            let (written, changed) = (nanos(found.written), nanos(changed));
            HeaderValue::from_str(&format!("\"{:x}-{written:x}-{changed:x}\"", found.size))
                .expect("hexadecimal digits")
        });
        Ok(Self {
            size: found.size,
            content_type: media::UNKNOWN,
            etag,
            modified: found
                .written
                .filter(|time| settled && *time <= SystemTime::now() && has_date(*time)),
            source: Source::Disk(Arc::new(DiskFile { file, found })),
            ended: Vec::new(),
            expires: None,
            kept: None,
        })
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    pub fn content_type(mut self, content_type: HeaderValue) -> Self {
        self.content_type = content_type;
        self
    }

    /// What names this content and no other, such as its hash, without quotes.
    ///
    /// A file has one already, made of its size and times. It has none while it is
    /// younger than two seconds, because a second write might not show in it; and
    /// it differs between copies on several servers.
    pub fn etag(mut self, tag: &str) -> ApiResult<Self> {
        let quoted = format!("\"{tag}\"");
        crate::etag::entity_tag(quoted.as_bytes())
            .ok_or_else(|| ApiError::unexpected("an entity tag has a character it may not have"))?;
        self.etag = Some(HeaderValue::from_str(&quoted).map_err(ApiError::unexpected)?);
        Ok(self)
    }

    /// Break the transfer off once `ended` is cancelled, for example when the
    /// caller loses access while a large file is on its way. Of several tokens each
    /// one ends it. An answer that has not begun yet is 404.
    pub fn until(mut self, ended: CancellationToken) -> Self {
        self.ended.push(ended);
        self
    }

    /// When the credential of the caller ends.
    pub(crate) fn expires(mut self, expires: Option<SystemTime>) -> Self {
        self.expires = expires;
        self
    }

    fn keeps(mut self, link: ReadLink) -> Self {
        self.kept = Some(link);
        self
    }

    pub(crate) fn expiry(&self) -> Option<SystemTime> {
        self.expires
    }

    /// When the content became what it is.
    pub fn last_modified(mut self, time: SystemTime) -> Self {
        self.modified = Some(time).filter(|time| has_date(*time));
        self
    }
}

impl std::fmt::Debug for FileReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileReply")
            .field("size", &self.size)
            .field("content_type", &self.content_type)
            .finish_non_exhaustive()
    }
}

/// Only hands it over: the request coordinator writes the answer.
impl IntoResponse for FileReply {
    fn into_response(self) -> Response {
        let mut response = Response::new(Body::empty());
        response.extensions_mut().insert(self);
        response
    }
}

/// HTTP can say only the years from 1970 to 9999. An archive may hold others.
fn has_date(time: SystemTime) -> bool {
    const YEAR_10000: u64 = 253_402_300_800;
    time.duration_since(SystemTime::UNIX_EPOCH)
        .is_ok_and(|since| since.as_secs() < YEAR_10000)
}

/// Threads that open files or read small ones. A disk that does not answer keeps
/// them although the requests are over, and must not get all there are.
static SHORT_WORK: Semaphore = Semaphore::const_new(128);

async fn short<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> io::Result<T> {
    let place = SHORT_WORK.acquire().await.map_err(io::Error::other)?;
    tokio::task::spawn_blocking(move || {
        let _place = place;
        work()
    })
    .await
    .map_err(io::Error::other)?
}

async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> io::Result<T> + Send + 'static,
) -> ApiResult<T> {
    let result = short(work).await;
    result.map_err(|error| match error.kind() {
        io::ErrorKind::NotFound
        | io::ErrorKind::PermissionDenied
        | io::ErrorKind::NotADirectory
        | io::ErrorKind::IsADirectory
        | io::ErrorKind::InvalidFilename
        | io::ErrorKind::InvalidInput => not_found(),
        _ => ApiError::unexpected(error),
    })
}

fn not_found() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "file_not_found",
        "There is no such file.",
    )
}
