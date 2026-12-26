//! Unfinished files on disk, whatever protocol brings them.
//!
//! Each upload has a file with its bytes and a record. The record comes after the
//! file and goes before it, so a record without a file means one thing: the
//! application may have taken it. What came of that is written into the record.
use super::{
    Finished, UnfinishedUpload, Upload, UploadLimits, UploadOwner, UploadRules, UploadedFile,
};
use crate::{ApiError, ApiResult, AppState, PrincipalContext};
use axum::http::StatusCode;
use serde::{Deserialize, Serialize};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    fs::{File, OpenOptions},
    future::{poll_fn, Future},
    io::{self, Seek, SeekFrom, Write},
    panic::{catch_unwind, AssertUnwindSafe},
    path::{Path, PathBuf},
    pin::pin,
    sync::{
        atomic::{AtomicU64, Ordering},
        Arc, Mutex, MutexGuard,
    },
    task::Poll,
    time::{Duration, Instant},
};
use tokio::sync::{Notify, OwnedMutexGuard, OwnedSemaphorePermit, Semaphore};
use tokio_util::sync::CancellationToken;

/// How long a client may still ask what became of an upload.
const REMEMBERED: Duration = Duration::from_secs(3600);
const MAX_REMEMBERED: usize = 10_000;
/// A file that is complete is not given up sooner than this.
const COMPLETE_KEPT: Duration = Duration::from_secs(24 * 3600);
/// Names and values together. Each upload keeps them in memory.
const MAX_METADATA: usize = 4096;
const PART: &str = ".upload";
const RECORD: &str = ".upload.json";
const NEW_RECORD: &str = ".upload.json.new";
const LOCK: &str = "uploads.lock";
const VERSION: u32 = 1;

pub(super) fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|error| error.into_inner())
}

pub(super) struct Store {
    folder: PathBuf,
    pub(super) limits: UploadLimits,
    rules: Arc<dyn UploadRules>,
    receiving: Arc<Semaphore>,
    /// There is something for the sweeper.
    asked: Notify,
    open: Mutex<Open>,
}

#[derive(Default)]
struct Open {
    /// The lock of the folder. Whoever works with a file has a part in it.
    folder: Option<Arc<File>>,
    uploads: HashMap<String, Arc<Entry>>,
    /// Declared sizes of all that did not end.
    reserved: u64,
    ended: VecDeque<(Instant, String)>,
}

enum Phase {
    /// The application is asked and the files are made.
    Beginning,
    Open,
    /// The application has the file.
    Finishing,
    Ended(Outcome),
    Gone,
}

struct Status {
    phase: Phase,
    /// Nobody may go on with it, and its files have to go.
    cancelled: bool,
}

impl Status {
    fn unfinished(&self) -> bool {
        !matches!(self.phase, Phase::Ended(_) | Phase::Gone)
    }
}

/// What the application said to the whole file.
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Outcome {
    Accepted,
    Refused {
        status: u16,
        code: String,
        detail: String,
    },
}

impl Outcome {
    fn result(&self) -> ApiResult<()> {
        match self {
            Self::Accepted => Ok(()),
            Self::Refused {
                status,
                code,
                detail,
            } => Err(ApiError::new(
                StatusCode::from_u16(*status).unwrap_or(StatusCode::UNPROCESSABLE_ENTITY),
                code.clone(),
                detail.clone(),
            )),
        }
    }
}

pub(super) struct Entry {
    pub(super) upload: Upload,
    /// Bytes that are on the disk for certain. The file may have more.
    offset: AtomicU64,
    status: Mutex<Status>,
    touched: Mutex<Instant>,
    writer: Arc<tokio::sync::Mutex<()>>,
    /// Stops whoever has the turn.
    turn: Mutex<CancellationToken>,
}

#[derive(Serialize, Deserialize)]
struct Record {
    version: u32,
    owner: Option<UploadOwner>,
    size: u64,
    metadata: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    outcome: Option<Outcome>,
}

/// The turn at an upload: nobody else writes, finishes or removes it. It is over
/// when the last clone is gone, which may be with work on the disk that nobody
/// waits for any more.
#[derive(Clone)]
pub(super) struct Turn {
    pub(super) entry: Arc<Entry>,
    /// Somebody else wants it.
    pub(super) wanted: CancellationToken,
    _held: Arc<(OwnedMutexGuard<()>, Arc<File>)>,
}

impl Entry {
    fn new(upload: Upload, offset: u64, phase: Phase, touched: Instant) -> Arc<Self> {
        Arc::new(Self {
            upload,
            offset: AtomicU64::new(offset),
            status: Mutex::new(Status {
                phase,
                cancelled: false,
            }),
            touched: Mutex::new(touched),
            writer: Arc::default(),
            turn: Mutex::default(),
        })
    }

    pub(super) fn offset(&self) -> u64 {
        self.offset.load(Ordering::Acquire)
    }

    pub(super) fn is_complete(&self) -> bool {
        self.offset() == self.upload.size
    }

    /// What was said to it, if it ended.
    pub(super) fn outcome(&self) -> Option<ApiResult<()>> {
        match &lock(&self.status).phase {
            Phase::Ended(outcome) => Some(outcome.result()),
            _ => None,
        }
    }

    /// Nobody said yet what becomes of it, and it was not cancelled.
    pub(super) fn is_undecided(&self) -> bool {
        let status = lock(&self.status);
        status.unfinished() && !status.cancelled
    }

    fn enter(&self, phase: Phase) -> ApiResult<()> {
        let mut status = lock(&self.status);
        if status.cancelled || !status.unfinished() {
            return Err(unknown());
        }
        status.phase = phase;
        Ok(())
    }

    fn give_up(&self) {
        lock(&self.status).cancelled = true;
    }
}

fn unknown() -> ApiError {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "unknown_upload",
        "There is no such upload.",
    )
}

pub(super) fn unavailable() -> ApiError {
    ApiError::new(
        StatusCode::SERVICE_UNAVAILABLE,
        "uploads_unavailable",
        "Uploads are not possible now.",
    )
    .with_retry_after(Duration::from_secs(1))
}

pub(super) fn broken(error: io::Error) -> ApiError {
    if matches!(
        error.kind(),
        io::ErrorKind::StorageFull | io::ErrorKind::QuotaExceeded | io::ErrorKind::FileTooLarge
    ) {
        return no_room().with_source(error);
    }
    ApiError::unexpected(error)
}

fn no_room() -> ApiError {
    ApiError::new(
        StatusCode::INSUFFICIENT_STORAGE,
        "no_room_for_upload",
        "There is no room for this upload now.",
    )
}

pub(super) async fn blocking<T: Send + 'static>(
    work: impl FnOnce() -> T + Send + 'static,
) -> io::Result<T> {
    tokio::task::spawn_blocking(work)
        .await
        .map_err(io::Error::other)
}

fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Names are on the disk only after this. Not every system can be asked for it.
pub(super) fn sync_folder(folder: &Path) -> io::Result<()> {
    if cfg!(unix) {
        File::open(folder)?.sync_all()?;
    }
    Ok(())
}

/// Room that is given back unless the upload begins.
struct Reserved {
    store: Arc<Store>,
    turn: Turn,
    kept: bool,
}

impl Drop for Reserved {
    fn drop(&mut self) {
        if !self.kept {
            self.store.forget(&self.turn.entry);
        }
    }
}

/// An unfinished file that is being written.
pub(super) struct Writing {
    /// Closed before the turn ends.
    file: File,
    store: Arc<Store>,
    turn: Turn,
    written: u64,
}

impl Writing {
    /// Add what arrived. If that fails nothing of it counts.
    pub(super) fn write(&mut self, bytes: &[impl AsRef<[u8]>]) -> io::Result<()> {
        let mut written = self.written;
        for bytes in bytes {
            self.file.write_all(bytes.as_ref())?;
            written += bytes.as_ref().len() as u64;
        }
        self.written = written;
        *lock(&self.turn.entry.touched) = Instant::now();
        Ok(())
    }

    /// Before anybody learns how much there is. The system tells only once that it
    /// lost something, so a failure is never tried again: what was not confirmed
    /// has to be sent again.
    pub(super) fn confirm(mut self) -> io::Result<()> {
        let entry = &self.turn.entry;
        let whole = self.file.set_len(self.written);
        let Err(error) = whole.and_then(|()| self.file.sync_data()) else {
            entry.offset.store(self.written, Ordering::Release);
            return Ok(());
        };
        self.written = entry.offset();
        let back = self.file.set_len(self.written);
        if back.and_then(|()| self.file.sync_data()).is_err() {
            tracing::error!(upload = entry.upload.id, %error, "upload_lost");
            entry.give_up();
            let _ = self.store.clear(&entry.upload.id);
        }
        Err(error)
    }
}

impl Store {
    pub(super) fn new(folder: PathBuf, limits: UploadLimits, rules: Arc<dyn UploadRules>) -> Self {
        Self {
            folder,
            // More is refused when the application is checked.
            receiving: Arc::new(Semaphore::new(
                limits.max_receiving.min(Semaphore::MAX_PERMITS),
            )),
            asked: Notify::new(),
            limits,
            rules,
            open: Mutex::default(),
        }
    }

    pub(super) fn folder(&self) -> &Path {
        &self.folder
    }

    fn file(&self, id: &str, kind: &str) -> PathBuf {
        self.folder.join(format!("{id}{kind}"))
    }

    pub(super) fn try_receive(&self) -> ApiResult<OwnedSemaphorePermit> {
        self.receiving.clone().try_acquire_owned().map_err(|_| {
            ApiError::new(
                StatusCode::SERVICE_UNAVAILABLE,
                "uploads_busy",
                "Too many files are being received.",
            )
            .with_retry_after(Duration::from_secs(5))
        })
    }

    /// Take the folder and find what an earlier process left there.
    pub(super) fn start(&self) -> io::Result<()> {
        std::fs::create_dir_all(&self.folder)?;
        let folder = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(self.folder.join(LOCK))?;
        folder.try_lock().map_err(io::Error::from)?;
        let mut found = Open {
            folder: Some(Arc::new(folder)),
            ..Open::default()
        };
        for file in std::fs::read_dir(&self.folder)? {
            let file = file?;
            let name = file.file_name();
            let Some(name) = name.to_str() else { continue };
            let id = |kind: &str| name.strip_suffix(kind).filter(|id| is_id(id));
            if let Some(id) = id(RECORD) {
                self.restore(id, &mut found)?;
            } else if id(NEW_RECORD).is_some() {
                remove(&file.path())?;
            } else if let Some(id) = id(PART) {
                // Nobody was told about it, or it was being removed.
                if !self.file(id, RECORD).try_exists()? {
                    remove(&file.path())?;
                }
            }
        }
        let ended = found.ended.make_contiguous();
        ended.sort_unstable_by_key(|(at, _)| *at);
        *lock(&self.open) = found;
        Ok(())
    }

    fn restore(&self, id: &str, found: &mut Open) -> io::Result<()> {
        let (path, part) = (self.file(id, RECORD), self.file(id, PART));
        let record = serde_json::from_slice::<Record>(&std::fs::read(&path)?);
        let Some(record) = record.ok().filter(|record| record.version == VERSION) else {
            // Perhaps of a later release. It is not ours to delete.
            tracing::error!(path = %path.display(), "upload_record_not_understood");
            return Ok(());
        };
        let part = if record.outcome.is_some() {
            remove(&part)?;
            None
        } else {
            match OpenOptions::new().write(true).open(&part) {
                Ok(part) => Some(part),
                Err(error) if error.kind() == io::ErrorKind::NotFound => None,
                Err(error) => return Err(error),
            }
        };
        let (offset, at) = match &part {
            Some(part) => {
                // Its length is told to clients from now on.
                part.sync_data()?;
                let found = part.metadata()?;
                (found.len(), found.modified()?)
            }
            None => (record.size, std::fs::metadata(&path)?.modified()?),
        };
        if offset > record.size {
            tracing::error!(path = %path.display(), "upload_changed_by_others");
            return Ok(());
        }
        let now = Instant::now();
        let touched = now.checked_sub(at.elapsed().unwrap_or_default());
        // One that is complete waits for the application, not for a client, and that
        // may have been away for long.
        let waits_for_us = record.outcome.is_none() && offset == record.size;
        let touched = touched.filter(|_| !waits_for_us).unwrap_or(now);
        let upload = Upload {
            id: id.to_owned(),
            owner: record.owner,
            size: record.size,
            metadata: record.metadata,
        };
        let phase = match record.outcome {
            Some(outcome) => {
                found.ended.push_back((touched, id.to_owned()));
                Phase::Ended(outcome)
            }
            None => {
                found.reserved = found.reserved.saturating_add(upload.size);
                Phase::Open
            }
        };
        let entry = Entry::new(upload, offset, phase, touched);
        found.uploads.insert(id.to_owned(), entry);
        Ok(())
    }

    pub(super) fn stop(&self) {
        *lock(&self.open) = Open::default();
    }

    pub(super) async fn begin(
        self: &Arc<Self>,
        state: &AppState,
        caller: Option<&PrincipalContext>,
        size: u64,
        metadata: BTreeMap<String, String>,
    ) -> ApiResult<Turn> {
        if size > self.limits.max_size {
            return Err(ApiError::payload_too_large());
        }
        let described = metadata
            .iter()
            .map(|(name, value)| name.len() + value.len());
        if described.sum::<usize>() > MAX_METADATA {
            return Err(ApiError::new(
                StatusCode::BAD_REQUEST,
                "upload_metadata_too_long",
                "Metadata may have 4096 bytes.",
            ));
        }
        let owner = caller.map(UploadOwner::of);
        let (reserved, of_owner) = self.reserve(owner, size, metadata)?;
        let upload = &reserved.turn.entry.upload;
        self.rules.begin(state, caller, upload, of_owner).await?;
        // A caller who leaves now does not keep the files from being whole.
        let store = self.clone();
        let made = blocking(move || {
            let mut reserved = reserved;
            let turn = reserved.turn.clone();
            let made = store
                .create(&turn.entry.upload)
                .map_err(broken)
                // It may have been cancelled meanwhile.
                .and_then(|()| turn.entry.enter(Phase::Open));
            if let Err(error) = made {
                let _ = store.clear(&turn.entry.upload.id);
                return Err(error);
            }
            reserved.kept = true;
            Ok(turn)
        });
        made.await.map_err(broken)?
    }

    fn reserve(
        self: &Arc<Self>,
        owner: Option<UploadOwner>,
        size: u64,
        metadata: BTreeMap<String, String>,
    ) -> ApiResult<(Reserved, u64)> {
        let mut open = lock(&self.open);
        let folder = open.folder.clone().ok_or_else(unavailable)?;
        let (mut all, mut own, mut of_owner) = (0, 0, size);
        for entry in open.uploads.values() {
            if !lock(&entry.status).unfinished() {
                continue;
            }
            all += 1;
            if owner.is_some() && entry.upload.owner == owner {
                own += 1;
                of_owner = of_owner.saturating_add(entry.upload.size);
            }
        }
        if own >= self.limits.max_open_per_owner {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "too_many_uploads",
                "Finish or cancel another upload first.",
            ));
        }
        let reserved = open.reserved.saturating_add(size);
        if all >= self.limits.max_open || reserved > self.limits.max_reserved_bytes {
            return Err(no_room());
        }
        let upload = Upload {
            id: uuid::Uuid::new_v4().simple().to_string(),
            owner,
            size,
            metadata,
        };
        let entry = Entry::new(upload, 0, Phase::Beginning, Instant::now());
        let writer = entry.writer.clone().try_lock_owned();
        let writer = writer.map_err(ApiError::unexpected)?;
        open.reserved = reserved;
        open.uploads.insert(entry.upload.id.clone(), entry.clone());
        drop(open);
        let turn = Turn {
            entry,
            wanted: CancellationToken::new(),
            _held: Arc::new((writer, folder)),
        };
        let reserved = Reserved {
            store: self.clone(),
            turn,
            kept: false,
        };
        Ok((reserved, of_owner))
    }

    fn create(&self, upload: &Upload) -> io::Result<()> {
        File::create_new(self.file(&upload.id, PART))?.sync_all()?;
        sync_folder(&self.folder)?;
        self.write_record(upload, None)
    }

    /// As a whole or not at all.
    fn write_record(&self, upload: &Upload, outcome: Option<Outcome>) -> io::Result<()> {
        let record = Record {
            version: VERSION,
            owner: upload.owner.clone(),
            size: upload.size,
            metadata: upload.metadata.clone(),
            outcome,
        };
        let new = self.file(&upload.id, NEW_RECORD);
        let mut file = File::create(&new)?;
        file.write_all(&serde_json::to_vec(&record)?)?;
        file.sync_all()?;
        drop(file);
        std::fs::rename(&new, self.file(&upload.id, RECORD))?;
        sync_folder(&self.folder)
    }

    fn clear(&self, id: &str) -> io::Result<()> {
        remove(&self.file(id, NEW_RECORD))?;
        remove(&self.file(id, RECORD))?;
        sync_folder(&self.folder)?;
        remove(&self.file(id, PART))
    }

    /// Whoever comes later goes first: the connection of an earlier request may
    /// be dead without anybody knowing.
    async fn take(&self, entry: Arc<Entry>) -> ApiResult<Turn> {
        let folder = lock(&self.open).folder.clone().ok_or_else(unavailable)?;
        let wanted = CancellationToken::new();
        std::mem::replace(&mut *lock(&entry.turn), wanted.clone()).cancel();
        let writer = match entry.writer.clone().try_lock_owned() {
            Ok(writer) => writer,
            Err(_) => {
                tracing::debug!(upload = entry.upload.id, "upload_taken_over");
                entry.writer.clone().lock_owned().await
            }
        };
        Ok(Turn {
            entry,
            wanted,
            _held: Arc::new((writer, folder)),
        })
    }

    /// Only its owner finds it, unless the address alone gives access.
    pub(super) async fn turn(
        &self,
        id: &str,
        caller: Option<&PrincipalContext>,
        anybody: bool,
    ) -> ApiResult<Turn> {
        let entry = lock(&self.open).uploads.get(id).cloned();
        let entry = entry
            .filter(|entry| anybody || entry.upload.owner == caller.map(UploadOwner::of))
            .ok_or_else(unknown)?;
        let turn = self.take(entry).await?;
        let entry = &turn.entry;
        let gone = {
            let status = lock(&entry.status);
            let cancelled = status.cancelled && status.unfinished();
            cancelled || matches!(status.phase, Phase::Gone)
        };
        if gone || (!entry.is_complete() && self.left(entry).is_zero()) {
            return Err(unknown());
        }
        Ok(turn)
    }

    /// How long it may still stand still.
    pub(super) fn left(&self, entry: &Entry) -> Duration {
        let since = lock(&entry.touched).elapsed();
        self.limits.idle_timeout.saturating_sub(since)
    }

    pub(super) fn open_part(self: &Arc<Self>, turn: Turn) -> io::Result<Writing> {
        let entry = &turn.entry;
        let offset = entry.offset();
        // Not to append: Windows does not cut a file that is opened for that.
        let mut file = OpenOptions::new()
            .write(true)
            .open(self.file(&entry.upload.id, PART))?;
        let length = file.metadata()?.len();
        if length < offset {
            entry.give_up();
            return Err(io::Error::other("an unfinished upload was changed"));
        }
        // Written by somebody who was cut off before it was confirmed.
        if length > offset {
            file.set_len(offset)?;
        }
        file.seek(SeekFrom::Start(offset))?;
        Ok(Writing {
            file,
            store: self.clone(),
            turn,
            written: offset,
        })
    }

    pub(super) async fn asked(&self) {
        self.asked.notified().await;
    }

    /// Hand the whole file to the application, unless it has said already what
    /// becomes of it.
    pub(super) async fn finish(self: &Arc<Self>, turn: &Turn, state: &AppState) -> ApiResult<()> {
        let entry = &turn.entry;
        if let Some(outcome) = entry.outcome() {
            return outcome;
        }
        entry.enter(Phase::Finishing)?;
        // Also if this future is dropped.
        let _back = Back(entry);
        let said = self.ask(turn, state).await;
        let outcome = match said {
            Ok(Finished::Accepted) => Outcome::Accepted,
            Ok(Finished::Refused(error)) => Outcome::Refused {
                status: error.status().as_u16(),
                code: error.code().to_owned(),
                detail: error.detail().to_owned(),
            },
            Err(error) => {
                if lock(&entry.status).cancelled {
                    self.discard(turn, state).await?;
                }
                return Err(error);
            }
        };
        let (store, turn, result) = (self.clone(), turn.clone(), outcome.result());
        let ended = blocking(move || {
            // Nobody needs to know any more what the client said about it.
            let upload = &Upload {
                metadata: BTreeMap::new(),
                ..turn.entry.upload.clone()
            };
            store.write_record(upload, Some(outcome.clone()))?;
            if let Err(error) = remove(&store.file(&upload.id, PART)) {
                // The next start does it.
                tracing::warn!(upload = upload.id, %error, "upload_not_removed");
            }
            let now = Instant::now();
            let ended = Phase::Ended(outcome.clone());
            let ended = Entry::new(upload.clone(), upload.size, ended, now);
            lock(&turn.entry.status).phase = Phase::Ended(outcome);
            let mut open = lock(&store.open);
            open.reserved = open.reserved.saturating_sub(upload.size);
            // Whoever still has the other one finds the same there.
            open.uploads.insert(upload.id.clone(), ended);
            open.ended.push_back((now, upload.id.clone()));
            Ok(())
        });
        ended.await.and_then(|ended| ended).map_err(broken)?;
        result
    }

    async fn ask(self: &Arc<Self>, turn: &Turn, state: &AppState) -> ApiResult<Finished> {
        let upload = &turn.entry.upload;
        let file = self.uploaded(upload);
        let work = async { self.rules.finish(state, upload, &file).await };
        self.bounded(work).await?
    }

    fn uploaded(&self, upload: &Upload) -> UploadedFile {
        UploadedFile {
            path: self.file(&upload.id, PART),
            size: upload.size,
        }
    }

    /// Work of the application. A bug in it fails for this upload, and does not end
    /// the task that takes care of all others.
    async fn bounded<T>(&self, work: impl Future<Output = T>) -> ApiResult<T> {
        let mut work = pin!(work);
        let caught = poll_fn(|cx| {
            let polled = catch_unwind(AssertUnwindSafe(|| work.as_mut().poll(cx)));
            match polled {
                Ok(Poll::Pending) => Poll::Pending,
                Ok(Poll::Ready(done)) => Poll::Ready(Ok(done)),
                Err(_) => Poll::Ready(Err(ApiError::unexpected("the rules for uploads panicked"))),
            }
        });
        match tokio::time::timeout(self.limits.finish_timeout, caught).await {
            Ok(done) => done,
            Err(_) => Err(ApiError::unexpected("an upload took too long to finish")),
        }
    }

    /// Out of the way at once; `clear` removes its files.
    fn forget(&self, entry: &Entry) {
        let before = std::mem::replace(&mut lock(&entry.status).phase, Phase::Gone);
        let mut open = lock(&self.open);
        open.uploads.remove(&entry.upload.id);
        if !matches!(before, Phase::Ended(_) | Phase::Gone) {
            open.reserved = open.reserved.saturating_sub(entry.upload.size);
        }
    }

    /// Goes on when nobody waits for it. Until its bytes are gone they take room.
    pub(super) async fn discard(self: &Arc<Self>, turn: &Turn, state: &AppState) -> ApiResult<()> {
        let undecided = {
            let mut status = lock(&turn.entry.status);
            status.cancelled = true;
            status.unfinished() && turn.entry.is_complete()
        };
        if undecided {
            let upload = &turn.entry.upload;
            let file = self.uploaded(upload);
            let work = async { self.rules.undo(state, upload, &file).await };
            if self.bounded(work).await.is_err() {
                tracing::error!(upload = upload.id, "upload_not_undone");
            }
        }
        self.delete(turn).await
    }

    async fn delete(self: &Arc<Self>, turn: &Turn) -> ApiResult<()> {
        let (store, turn) = (self.clone(), turn.clone());
        let cleared = blocking(move || {
            store.clear(&turn.entry.upload.id)?;
            store.forget(&turn.entry);
            Ok(())
        });
        cleared.await.and_then(|cleared| cleared).map_err(broken)
    }

    pub(super) fn list_where(&self, selects: impl Fn(&Upload) -> bool) -> Vec<UnfinishedUpload> {
        let mut entries: Vec<_> = lock(&self.open).uploads.values().cloned().collect();
        entries.retain(|entry| {
            let begun = !matches!(lock(&entry.status).phase, Phase::Beginning);
            // One whose time is over is gone for its client already.
            let lives = entry.is_complete() || !self.left(entry).is_zero();
            begun && lives && entry.is_undecided()
        });
        // The application may use the uploads in there.
        entries.retain(|entry| selects(&entry.upload));
        entries.sort_unstable_by(|one, other| one.upload.id.cmp(&other.upload.id));
        let unfinished = entries.iter().map(|entry| UnfinishedUpload {
            received: entry.offset(),
            idle_left: (!entry.is_complete()).then(|| self.left(entry)),
            upload: entry.upload.clone(),
        });
        unfinished.collect()
    }

    /// End those that are selected. All of them have ended before the files of the
    /// first are removed.
    pub(super) async fn discard_where(
        self: &Arc<Self>,
        selects: impl Fn(&Upload) -> bool,
    ) -> usize {
        let mut entries: Vec<_> = lock(&self.open).uploads.values().cloned().collect();
        entries.retain(|entry| selects(&entry.upload));
        let mut count = 0;
        entries.retain(|entry| {
            let mut status = lock(&entry.status);
            if !status.unfinished() || status.cancelled {
                return false;
            }
            count += 1;
            status.cancelled = true;
            // The rules of the application may be what calls this: whoever began or
            // finishes one removes it afterwards. They are asked about one that is
            // complete, which the sweeper does.
            let idle = matches!(status.phase, Phase::Open);
            drop(status);
            if idle && entry.is_complete() {
                self.asked.notify_one();
                return false;
            }
            lock(&entry.turn).cancel();
            idle
        });
        let store = self.clone();
        let removal = tokio::spawn(async move {
            for entry in entries {
                let id = entry.upload.id.clone();
                let removed = match store.take(entry).await {
                    // The last bytes may have come meanwhile.
                    Ok(turn) if turn.entry.is_complete() => {
                        store.asked.notify_one();
                        Ok(())
                    }
                    Ok(turn) => store.delete(&turn).await,
                    Err(error) => Err(error),
                };
                if removed.is_err() {
                    // Nobody can go on with it, and the sweeper comes again.
                    tracing::warn!(upload = id, "upload_not_removed");
                }
            }
        });
        let _ = removal.await;
        count
    }

    /// Finish what is complete, remove what nobody continued and forget what nobody
    /// will ask about any more.
    pub(super) async fn sweep(self: &Arc<Self>, state: &AppState, stop: &CancellationToken) {
        let mut entries: Vec<_> = {
            let mut open = lock(&self.open);
            let mut old = Vec::new();
            while open.ended.len() > MAX_REMEMBERED
                || open
                    .ended
                    .front()
                    .is_some_and(|(at, _)| at.elapsed() >= REMEMBERED)
            {
                let next = open.ended.pop_front();
                old.extend(next.and_then(|(_, id)| open.uploads.get(&id).cloned()));
            }
            let unfinished = open.uploads.values();
            old.extend(
                unfinished
                    .filter(|entry| lock(&entry.status).unfinished())
                    .cloned(),
            );
            old
        };
        entries.retain(|entry| self.is_due(entry));
        // The application may take its time for those that are complete.
        entries.sort_by_key(|entry| entry.is_complete() && entry.outcome().is_none());
        for entry in entries {
            if stop.is_cancelled() {
                return;
            }
            let Some(folder) = lock(&self.open).folder.clone() else {
                return;
            };
            // Whoever has it works with it.
            let Ok(writer) = entry.writer.clone().try_lock_owned() else {
                self.remember(&entry);
                continue;
            };
            let turn = Turn {
                wanted: CancellationToken::new(),
                _held: Arc::new((writer, folder)),
                entry,
            };
            let entry = &turn.entry;
            if !self.is_due(entry) {
                continue;
            }
            let id = &entry.upload.id;
            let waits = lock(&entry.touched).elapsed();
            let finishes = {
                let status = lock(&entry.status);
                !status.cancelled && status.unfinished() && entry.is_complete()
            };
            if finishes {
                let finished = self.finish(&turn, state).await;
                if finished.is_ok() || entry.outcome().is_some() {
                    continue;
                }
                tracing::warn!(upload = id, "upload_not_finished");
                if waits < COMPLETE_KEPT.max(self.limits.idle_timeout) {
                    continue;
                }
                tracing::error!(upload = id, "complete_upload_given_up");
            }
            if self.discard(&turn, state).await.is_err() {
                tracing::warn!(upload = id, "upload_not_removed");
                self.remember(entry);
            }
        }
    }

    /// One that ended is looked at again later.
    fn remember(&self, entry: &Entry) {
        if entry.outcome().is_some() {
            let again = (Instant::now(), entry.upload.id.clone());
            lock(&self.open).ended.push_back(again);
        }
    }

    /// Whether there is something to do that no client will.
    fn is_due(&self, entry: &Entry) -> bool {
        let status = lock(&entry.status);
        match status.phase {
            Phase::Beginning | Phase::Finishing | Phase::Gone => false,
            Phase::Ended(_) => true,
            Phase::Open => status.cancelled || entry.is_complete() || self.left(entry).is_zero(),
        }
    }
}

struct Back<'a>(&'a Entry);

impl Drop for Back<'_> {
    fn drop(&mut self) {
        let mut status = lock(&self.0.status);
        if matches!(status.phase, Phase::Finishing) {
            status.phase = Phase::Open;
        }
    }
}

/// Names of files of others in the folder are none of this.
fn is_id(text: &str) -> bool {
    text.len() == 32
        && text
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte))
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Anything;

    #[async_trait::async_trait]
    impl UploadRules for Anything {
        async fn begin(
            &self,
            _: &AppState,
            _: Option<&PrincipalContext>,
            _: &Upload,
            _: u64,
        ) -> ApiResult<()> {
            Ok(())
        }

        async fn finish(&self, _: &AppState, _: &Upload, _: &UploadedFile) -> ApiResult<Finished> {
            Ok(Finished::Accepted)
        }
    }

    /// Before the sweeper comes: a client gets 404 for them already.
    #[tokio::test]
    async fn the_list_has_only_what_can_go_on() {
        let folder = std::env::temp_dir().join(format!("apikit-list-{}", uuid::Uuid::new_v4()));
        let limits = UploadLimits {
            idle_timeout: Duration::from_secs(60),
            ..UploadLimits::default()
        };
        let store = Arc::new(Store::new(folder.clone(), limits, Arc::new(Anything)));
        store.start().unwrap();
        let begin = |size| {
            let (mut reserved, _) = store.reserve(None, size, BTreeMap::new()).ok().unwrap();
            reserved.kept = true;
            reserved.turn.entry.clone()
        };
        let listed = || store.list_where(|_| true).len();
        let (one, empty) = (begin(10), begin(0));
        assert_eq!(listed(), 0, "the application was not asked yet");
        one.enter(Phase::Open).unwrap();
        empty.enter(Phase::Open).unwrap();
        assert_eq!(listed(), 2);
        let long_ago = Instant::now().checked_sub(Duration::from_secs(61));
        for entry in [&one, &empty] {
            *lock(&entry.touched) = long_ago.unwrap();
        }
        // The one that is complete waits for the application, not for a client.
        let left = store.list_where(|_| true);
        assert_eq!((left.len(), left[0].upload().size()), (1, 0));
        assert_eq!(left[0].idle_left(), None);
        empty.enter(Phase::Finishing).unwrap();
        assert_eq!(listed(), 1);
        empty.give_up();
        assert_eq!(listed(), 0);
        std::fs::remove_dir_all(folder).unwrap();
    }

    /// The system says once that bytes were lost, and that all is well when it is
    /// asked again.
    #[tokio::test]
    async fn bytes_that_did_not_reach_the_disk_are_never_confirmed() {
        let folder = std::env::temp_dir().join(format!("apikit-store-{}", uuid::Uuid::new_v4()));
        let store = Store::new(folder.clone(), UploadLimits::default(), Arc::new(Anything));
        let store = Arc::new(store);
        store.start().unwrap();
        let (mut reserved, _) = store.reserve(None, 10, BTreeMap::new()).ok().unwrap();
        reserved.kept = true;
        let turn = reserved.turn.clone();
        store.create(&turn.entry.upload).unwrap();
        turn.entry.enter(Phase::Open).unwrap();

        let mut writing = store.open_part(turn.clone()).unwrap();
        writing.write(&[b"12345"]).unwrap();
        assert_eq!(turn.entry.offset(), 0, "not confirmed yet");
        writing.confirm().unwrap();
        assert_eq!(turn.entry.offset(), 5);
        let part = store.file(&turn.entry.upload.id, PART);
        // Cut off before it was confirmed: the next one does not build on it.
        let mut writing = store.open_part(turn.clone()).unwrap();
        writing.write(&[b"678"]).unwrap();
        drop(writing);
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 8);
        drop(store.open_part(turn.clone()).unwrap());
        assert_eq!(std::fs::metadata(&part).unwrap().len(), 5);

        let mut writing = store.open_part(turn.clone()).unwrap();
        writing.write(&[b"678"]).unwrap();
        // One that can be neither confirmed nor taken back.
        writing.file = File::open(&part).unwrap();
        assert!(writing.confirm().is_err());
        assert_eq!(turn.entry.offset(), 5);
        assert!(turn.entry.enter(Phase::Finishing).is_err());
        assert!(!part.exists());
        std::fs::remove_dir_all(folder).unwrap();
    }
}
