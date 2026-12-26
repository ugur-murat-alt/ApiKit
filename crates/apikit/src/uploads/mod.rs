//! Uploads that go on where they stopped.
//!
//! A client says how large a file is, sends it in one or more requests, and after
//! a broken connection asks how much arrived. The bytes go to a file, never into
//! memory as a whole. The protocol is [tus 1.0](https://tus.io/protocols/resumable-upload),
//! for which there are clients for browsers and phones.
//!
//! Whether somebody may upload, and what becomes of the file, is decided by the
//! [`UploadRules`] of the application:
//!
//! ```
//! # use apikit_rs::{prelude::*, uploads::*};
//! struct Photos;
//!
//! #[async_trait]
//! impl UploadRules for Photos {
//!     async fn begin(
//!         &self,
//!         _: &AppState,
//!         _: Option<&PrincipalContext>,
//!         upload: &Upload,
//!         reserved: u64,
//!     ) -> ApiResult<()> {
//!         // What this caller has unfinished, this one included.
//!         if upload.metadata("filetype") != Some("image/jpeg") || reserved > 500_000_000 {
//!             return Err(ApiError::invalid("photos only, and not too many"));
//!         }
//!         Ok(())
//!     }
//!
//!     async fn finish(
//!         &self,
//!         _: &AppState,
//!         upload: &Upload,
//!         file: &UploadedFile,
//!     ) -> ApiResult<Finished> {
//!         file.move_to(format!("/srv/photos/{}.jpg", upload.id())).await?;
//!         Ok(Finished::Accepted)
//!     }
//! }
//!
//! let uploads = Uploads::new("/srv/photos/unfinished", UploadLimits::default(), Photos);
//! let api = Api::new("photos").uploads("/uploads", Access::Authenticated, uploads);
//! # let _ = api;
//! ```
use crate::{
    core::{Registry, Resource, ResourceError},
    ApiResult, AppState, PrincipalContext,
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    sync::Arc,
    time::Duration,
};
use tokio_util::sync::CancellationToken;

mod store;
mod wire;

use store::Store;
pub(crate) use wire::{Receiving, Terms, Wire};
pub use wire::{REQUEST_HEADERS, RESPONSE_HEADERS};

/// Bounds of all uploads of an [`Uploads`] together.
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct UploadLimits {
    /// Of one file, in bytes.
    pub max_size: u64,
    /// Unfinished ones at the same time.
    pub max_open: usize,
    /// Of these by one caller. Callers nobody verified are not told apart.
    pub max_open_per_owner: usize,
    /// The declared sizes of all unfinished ones together. The disk is not asked
    /// how much room it has.
    pub max_reserved_bytes: u64,
    /// An upload that nobody continues for so long is removed.
    pub idle_timeout: Duration,
    /// For [`UploadRules::finish`].
    pub finish_timeout: Duration,
    /// Requests that bring bytes at the same time. They take no place from other
    /// requests, however slow they are.
    pub max_receiving: usize,
}

impl Default for UploadLimits {
    fn default() -> Self {
        Self {
            max_size: 1 << 30,
            max_open: 1000,
            max_open_per_owner: 10,
            max_reserved_bytes: 20 << 30,
            idle_timeout: Duration::from_secs(24 * 3600),
            finish_timeout: Duration::from_secs(60),
            max_receiving: 256,
        }
    }
}

const MAX_RECEIVING: usize = tokio::sync::Semaphore::MAX_PERMITS;

impl UploadLimits {
    fn check(&self) -> Result<(), crate::AppError> {
        let year = Duration::from_secs(365 * 24 * 3600);
        let wrong = self.max_size == 0
            || self.max_open == 0
            || self.max_receiving == 0
            || self.max_receiving > MAX_RECEIVING
            || self.max_open_per_owner == 0
            || self.max_reserved_bytes < self.max_size
            || [self.idle_timeout, self.finish_timeout]
                .iter()
                .any(|time| time.is_zero() || *time > year);
        if wrong {
            return Err(crate::AppError::Invalid(
                "upload limits must be positive, and all uploads have room for the largest".into(),
            ));
        }
        Ok(())
    }
}

/// Who began an upload.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct UploadOwner {
    issuer: String,
    subject: String,
    tenant: Option<String>,
}

impl UploadOwner {
    /// Whose uploads are those of this caller: compare it with [`Upload::owner`].
    pub fn of(caller: &PrincipalContext) -> Self {
        Self {
            issuer: caller.issuer().as_str().to_owned(),
            subject: caller.subject().as_str().to_owned(),
            tenant: caller.tenant().map(|it| it.as_str().to_owned()),
        }
    }

    pub fn issuer(&self) -> &str {
        &self.issuer
    }

    pub fn subject(&self) -> &str {
        &self.subject
    }

    pub fn tenant(&self) -> Option<&str> {
        self.tenant.as_deref()
    }
}

/// One file that arrives.
#[derive(Clone, Debug)]
pub struct Upload {
    id: String,
    owner: Option<UploadOwner>,
    size: u64,
    metadata: BTreeMap<String, String>,
}

impl Upload {
    /// The last part of its address, 32 letters and digits nobody can guess.
    pub fn id(&self) -> &str {
        &self.id
    }

    /// `None` if nobody was verified when it began.
    pub fn owner(&self) -> Option<&UploadOwner> {
        self.owner.as_ref()
    }

    pub fn size(&self) -> u64 {
        self.size
    }

    /// What the client says about it, such as `filename`. Nobody checked it: it is
    /// no path, and its type may be another.
    pub fn metadata(&self, name: &str) -> Option<&str> {
        self.metadata.get(name).map(String::as_str)
    }
}

/// One that [`Uploads::list_where`] found.
#[derive(Clone, Debug)]
pub struct UnfinishedUpload {
    upload: Upload,
    received: u64,
    idle_left: Option<Duration>,
}

impl UnfinishedUpload {
    pub fn upload(&self) -> &Upload {
        &self.upload
    }

    /// Bytes that are on the disk for certain. With a request under way there may be
    /// more. All of them are there if the application still has to say what becomes of
    /// the file.
    pub fn received(&self) -> u64 {
        self.received
    }

    /// How long it is kept if nobody continues it. `None` if it is complete.
    pub fn idle_left(&self) -> Option<Duration> {
        self.idle_left
    }
}

/// What the application decides about uploads.
#[async_trait]
pub trait UploadRules: Send + Sync + 'static {
    /// Whether this upload may begin. `reserved` are the sizes of all unfinished
    /// uploads of its owner, this one included: with what the owner has already,
    /// that is what a quota has to allow. Without an owner it is this one alone.
    async fn begin(
        &self,
        state: &AppState,
        caller: Option<&PrincipalContext>,
        upload: &Upload,
        reserved: u64,
    ) -> ApiResult<()>;

    /// The whole file is on the disk: take it, usually with
    /// [`UploadedFile::move_to`], and say what becomes of it. If it is still here
    /// afterwards it is deleted.
    ///
    /// Nobody else works with this upload meanwhile. An error, `finish_timeout` or
    /// the end of the process in the middle leave it undecided. Then this is called
    /// **again**, by the client or within a minute, so a part of the work may have
    /// been done: do it so that a second time changes nothing, by the
    /// [`id`](Upload::id). Leave no work behind when this future is dropped.
    async fn finish(
        &self,
        state: &AppState,
        upload: &Upload,
        file: &UploadedFile,
    ) -> ApiResult<Finished>;

    /// Take back what [`finish`](Self::finish) may have done before it failed, such as
    /// a file it moved: this upload was cancelled or given up, and will not be
    /// finished any more. Only for uploads that arrived as a whole and of which
    /// `finish` did not say what becomes of them; it may not have been called at all.
    ///
    /// The process may end in the middle, or the files may not go away. Then this is
    /// called again, so a second time has to change nothing.
    async fn undo(&self, _state: &AppState, _upload: &Upload, _file: &UploadedFile) {}
}

/// The last word about an upload. A client that asks again gets the same.
#[derive(Debug)]
pub enum Finished {
    Accepted,
    /// It will not be accepted next time either, such as something that is not a
    /// picture. The client gets the status, code and detail; an error that may
    /// pass, such as a full quota or a busy database, is returned as one instead.
    Refused(crate::ApiError),
}

/// A file that arrived as a whole.
#[derive(Debug)]
pub struct UploadedFile {
    path: PathBuf,
    size: u64,
}

impl UploadedFile {
    /// Where it is. It is missing if an earlier call moved it.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Give it its place, in one step, on the same file system. If an earlier call
    /// did that already, this finds it there. A file that is in the way is
    /// replaced, so the name has to be of this upload alone.
    pub async fn move_to(&self, place: impl Into<PathBuf>) -> ApiResult<()> {
        let (from, place, size) = (self.path.clone(), place.into(), self.size);
        let moved = store::blocking(move || {
            match std::fs::rename(&from, &place) {
                Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                    let there = std::fs::metadata(&place);
                    if !there.is_ok_and(|there| there.is_file() && there.len() == size) {
                        return Err(error);
                    }
                }
                moved => moved?,
            }
            let folder = place.parent().filter(|it| !it.as_os_str().is_empty());
            store::sync_folder(folder.unwrap_or(Path::new(".")))
        });
        let moved = moved.await.and_then(|moved| moved);
        moved.map_err(crate::ApiError::unexpected)
    }
}

#[async_trait]
impl<R: UploadRules + ?Sized> UploadRules for Arc<R> {
    async fn begin(
        &self,
        state: &AppState,
        caller: Option<&PrincipalContext>,
        upload: &Upload,
        reserved: u64,
    ) -> ApiResult<()> {
        (**self).begin(state, caller, upload, reserved).await
    }

    async fn finish(
        &self,
        state: &AppState,
        upload: &Upload,
        file: &UploadedFile,
    ) -> ApiResult<Finished> {
        (**self).finish(state, upload, file).await
    }

    async fn undo(&self, state: &AppState, upload: &Upload, file: &UploadedFile) {
        (**self).undo(state, upload, file).await;
    }
}

/// The uploads of an application, for
/// [`Api::uploads`](crate::Api::uploads). Clones are the same uploads.
#[derive(Clone)]
pub struct Uploads {
    store: Arc<Store>,
    csrf_header: Option<String>,
}

impl Uploads {
    /// `folder` is for unfinished files only and belongs to one process at a time.
    /// It is made if it is missing. Unfinished uploads in it go on after a restart;
    /// the new process can start once the old one has ended.
    pub fn new(folder: impl Into<PathBuf>, limits: UploadLimits, rules: impl UploadRules) -> Self {
        Self {
            store: Arc::new(Store::new(folder.into(), limits, Arc::new(rules))),
            csrf_header: None,
        }
    }

    /// The header with the CSRF proof, which callers with a cookie have to send.
    /// See [`Contract::csrf`](crate::Contract::csrf).
    pub fn csrf_header(mut self, name: impl Into<String>) -> Self {
        self.csrf_header = Some(name.into());
        self
    }

    pub(crate) fn csrf(&self) -> Option<&str> {
        self.csrf_header.as_deref()
    }

    pub(crate) fn check(&self) -> Result<(), crate::AppError> {
        self.store.limits.check()
    }

    /// Begin an upload for a caller, from anywhere in the program; outside a handler
    /// or an operation [`RunningApi::state`](crate::RunningApi::state) has the state.
    /// The client sends the file to the address that ends with its
    /// [`id`](Upload::id). The rules are asked as always.
    ///
    /// An empty file has arrived already, so [`finish`](UploadRules::finish) is asked,
    /// too, and what it refuses is an error here. If it could not decide, the upload is
    /// there all the same: it is asked again a little later, and until then
    /// [`list_where`](Self::list_where) has it.
    pub async fn create(
        &self,
        state: &AppState,
        caller: Option<&PrincipalContext>,
        size: u64,
        metadata: BTreeMap<String, String>,
    ) -> ApiResult<Upload> {
        let turn = self.store.begin(state, caller, size, metadata).await?;
        if let Err(error) = self.finish(&turn, state).await {
            // Whoever does not get the id begins another one, and has both later.
            if !turn.entry.is_undecided() {
                return Err(error);
            }
            tracing::warn!(upload = turn.entry.upload.id, "upload_not_finished");
        }
        Ok(turn.entry.upload.clone())
    }

    /// The unfinished uploads that `selects` wants, by their [`id`](Upload::id), such as
    /// for a view of what is under way or of what somebody can continue. One that
    /// [`UploadRules::begin`] did not allow yet is not among them, nor one that was
    /// cancelled or that nobody continued in time.
    pub fn list_where(&self, selects: impl Fn(&Upload) -> bool) -> Vec<UnfinishedUpload> {
        self.store.list_where(selects)
    }

    /// End unfinished uploads and delete what arrived, for example of somebody
    /// whose access was taken away. Take the access away first. Returns how many were
    /// unfinished. One that the application is finishing right now counts, but is
    /// cancelled only if that fails. One that it did not decide about is
    /// [undone](UploadRules::undo) and deleted a moment later.
    pub async fn cancel_where(&self, selects: impl Fn(&Upload) -> bool) -> usize {
        self.store.discard_where(selects).await
    }
}

/// Owns the folder while the application runs.
pub(crate) struct UploadsResource(pub Uploads);

#[async_trait]
impl Resource for UploadsResource {
    type Handle = Uploads;

    async fn start(&self, _: &Registry) -> Result<Uploads, ResourceError> {
        let store = self.0.store.clone();
        let opened = store.clone();
        let started = store::blocking(move || opened.start()).await;
        if let Err(error) = started.and_then(|started| started) {
            // Most likely another process still has it.
            let folder = store.folder().display();
            tracing::error!(%folder, %error, "uploads_folder_unavailable");
            return Err(ResourceError);
        }
        Ok(self.0.clone())
    }

    async fn stop(&self, uploads: Arc<Uploads>) -> Result<(), ResourceError> {
        uploads.store.stop();
        Ok(())
    }
}

impl Uploads {
    /// Goes on until the application ends.
    pub(crate) async fn sweep(self, state: AppState, stop: CancellationToken) {
        let every = self.store.limits.idle_timeout / 4;
        let every = every.clamp(Duration::from_millis(10), Duration::from_secs(60));
        loop {
            self.store.sweep(&state, &stop).await;
            tokio::select! {
                biased;
                () = stop.cancelled() => return,
                () = self.store.asked() => {},
                () = tokio::time::sleep(every) => {},
            }
        }
    }
}
