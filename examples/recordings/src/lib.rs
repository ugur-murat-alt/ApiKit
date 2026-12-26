//! Field recordings: hours of raw sound that people listen to in a browser and
//! download for analysis.
//!
//! Every member has a folder with recordings, `ada/dawn.pcm`. A player asks for
//! the seconds it needs and a broken download goes on where it stopped, without
//! any code for it here: a [`FileReply`] answers what the request asks for.
//!
//! New recordings come from the field over bad lines, so an upload goes on where
//! it stopped, too. The page in `web` does all of that. Its `<audio>` can send no
//! key, so it gets an address that is good for one recording and a short time.
#![forbid(unsafe_code)]
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId, SubjectId,
    },
    axum::{
        body::Bytes,
        http::{
            header::{CACHE_CONTROL, CONTENT_SECURITY_POLICY},
            HeaderName, HeaderValue,
        },
    },
    files::{FileReply, FileSource, ReadLink, ReadLinkLimits, ReadLinks, StaticFolder},
    prelude::*,
    secrets::{EnvironmentSecretProvider, SecretRef},
    uploads::{Finished, Upload, UploadLimits, UploadOwner, UploadRules, UploadedFile, Uploads},
};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    io,
    path::PathBuf,
    sync::Arc,
    time::{Duration, SystemTime},
};
use tokio::{
    fs::File,
    io::{AsyncReadExt, AsyncSeekExt},
    sync::Mutex,
};

/// The members and the environment variables with their keys.
pub const MEMBERS: [(&str, &str); 2] =
    [("ada", "RECORDINGS_KEY_ADA"), ("bob", "RECORDINGS_KEY_BOB")];

/// Samples of 16 bits each second, one channel.
const RATE: u32 = 16_000;

/// What the recordings of one member may take.
const QUOTA: u64 = 50 << 30;

/// A pause while listening may be long.
const LISTENING: Duration = Duration::from_secs(4 * 3600);

/// The name of a recording. It becomes the name of a file, so it can be nothing
/// that means something else to a file system.
#[derive(Deserialize)]
#[serde(try_from = "String")]
struct Name(String);

impl TryFrom<String> for Name {
    type Error = &'static str;

    fn try_from(name: String) -> Result<Self, Self::Error> {
        let plain = |byte: u8| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'-';
        if name.is_empty() || name.len() > 64 || !name.bytes().all(plain) {
            return Err("a name has up to 64 small letters, digits and hyphens");
        }
        Ok(Self(name))
    }
}

struct Archive {
    folder: PathBuf,
    /// One new name at a time.
    naming: Mutex<()>,
}

const ARCHIVE: ResourceKey<Archive> = ResourceKey::new("archive");

impl Archive {
    /// The recordings of the caller. Those of others do not exist for them.
    fn of(&self, member: &str) -> PathBuf {
        self.folder.join(member)
    }

    fn path(&self, member: &str, name: &Name) -> PathBuf {
        self.of(member).join(format!("{}.pcm", name.0))
    }
}

#[derive(Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Recording {
    name: String,
    seconds: u64,
}

async fn list(
    State(state): State<AppState>,
    caller: AuthenticatedRequest,
) -> ApiResult<Json<Vec<Recording>>> {
    let archive = state.require(&ARCHIVE)?;
    let mut found = Vec::new();
    let mut entries =
        match tokio::fs::read_dir(archive.of(caller.principal.subject().as_str())).await {
            Ok(entries) => entries,
            Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(Json(found)),
            Err(error) => return Err(ApiError::unexpected(error)),
        };
    while let Some(entry) = entries.next_entry().await.map_err(ApiError::unexpected)? {
        let name = entry.file_name();
        let Some(name) = name.to_str().and_then(|it| it.strip_suffix(".pcm")) else {
            continue;
        };
        let size = entry.metadata().await.map_err(ApiError::unexpected)?.len();
        found.push(Recording {
            name: name.to_owned(),
            seconds: size / u64::from(2 * RATE),
        });
    }
    found.sort_by(|one, other| one.name.cmp(&other.name));
    Ok(Json(found))
}

/// A recording belongs to one member; no cache in between may keep it.
const PRIVATE: [(HeaderName, HeaderValue); 1] =
    [(CACHE_CONTROL, HeaderValue::from_static("private, no-cache"))];

type Private = ([(HeaderName, HeaderValue); 1], FileReply);

/// The samples as they were recorded.
async fn samples(
    State(state): State<AppState>,
    caller: AuthenticatedRequest,
    Path(name): Path<Name>,
) -> ApiResult<Private> {
    let archive = state.require(&ARCHIVE)?;
    let member = caller.principal.subject().as_str();
    let file = FileReply::open(archive.path(member, &name)).await?;
    Ok((PRIVATE, file))
}

/// The same with the header that players need. No such file exists.
async fn sound(
    State(state): State<AppState>,
    caller: AuthenticatedRequest,
    Path(name): Path<Name>,
) -> ApiResult<Private> {
    let archive = state.require(&ARCHIVE)?;
    let sound = wav(&archive, caller.principal.subject().as_str(), &name).await?;
    Ok((PRIVATE, sound))
}

async fn wav(archive: &Archive, member: &str, name: &Name) -> ApiResult<FileReply> {
    let missing = |_| ApiError::new(StatusCode::NOT_FOUND, "no_recording", "no such recording");
    let samples = File::open(archive.path(member, name))
        .await
        .map_err(missing)?;
    let found = samples.metadata().await.map_err(ApiError::unexpected)?;
    let size = u32::try_from(found.len())
        .ok()
        .filter(|size| *size <= u32::MAX - Wav::HEADER)
        .ok_or_else(|| ApiError::invalid("too long for a WAV file; take the samples"))?;
    // A recording is finished before it gets its name, so this tells it from one
    // that has the name later.
    let recorded = found.modified().map_err(ApiError::unexpected)?;
    let recorded = recorded
        .duration_since(SystemTime::UNIX_EPOCH)
        .map_err(ApiError::unexpected)?;
    let wav = Wav {
        header: Wav::header(size),
        samples: Mutex::new(samples),
    };
    FileReply::from_source(wav, u64::from(Wav::HEADER + size))
        .content_type(HeaderValue::from_static("audio/wav"))
        .etag(&format!("{size:x}-{:x}", recorded.as_nanos()))
}

#[derive(Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Listen {
    /// From the page.
    url: String,
}

/// An address for `<audio>`, which cannot send a key.
async fn listen(
    State(state): State<AppState>,
    caller: AuthenticatedRequest,
    Path(name): Path<Name>,
) -> ApiResult<Json<Listen>> {
    let member = caller.principal.subject().as_str();
    // Only for what there is, and what they may hear.
    wav(&*state.require(&ARCHIVE)?, member, &name).await?;
    let links = state.require(&LINKS)?;
    let link = links.create(&caller.principal, name.0, LISTENING)?;
    let url = format!("listen/{}", link.expose());
    Ok(Json(Listen { url }))
}

/// Whoever has the address hears what its owner may hear now.
async fn listened(state: AppState, link: ReadLink) -> ApiResult<FileReply> {
    let name = Name::try_from(link.target().to_owned()).map_err(ApiError::unexpected)?;
    let member = link.owner().subject().as_str();
    wav(&*state.require(&ARCHIVE)?, member, &name).await
}

/// What may become a recording, and how it does.
struct Arrivals;

impl Arrivals {
    fn place(archive: &Archive, upload: &Upload) -> ApiResult<PathBuf> {
        let name = upload.metadata("filename").unwrap_or_default();
        let name = Name::try_from(name.to_owned()).map_err(ApiError::invalid)?;
        let owner = upload.owner().ok_or_else(ApiError::internal)?;
        Ok(archive.path(owner.subject(), &name))
    }
}

fn taken() -> ApiError {
    ApiError::new(StatusCode::CONFLICT, "name_taken", "choose another name")
}

#[async_trait]
impl UploadRules for Arrivals {
    async fn begin(
        &self,
        state: &AppState,
        _: Option<&PrincipalContext>,
        upload: &Upload,
        reserved: u64,
    ) -> ApiResult<()> {
        let archive = state.require(&ARCHIVE)?;
        let place = Self::place(&archive, upload)?;
        if upload.size() == 0 || !upload.size().is_multiple_of(2) {
            return Err(ApiError::invalid("samples have two bytes each"));
        }
        let folder = place.parent().ok_or_else(ApiError::internal)?;
        tokio::fs::create_dir_all(folder)
            .await
            .map_err(ApiError::unexpected)?;
        let mut used = reserved;
        let mut entries = tokio::fs::read_dir(folder)
            .await
            .map_err(ApiError::unexpected)?;
        while let Some(entry) = entries.next_entry().await.map_err(ApiError::unexpected)? {
            if entry.path() == place {
                return Err(taken());
            }
            used += entry.metadata().await.map_err(ApiError::unexpected)?.len();
        }
        if used > QUOTA {
            return Err(ApiError::new(
                StatusCode::INSUFFICIENT_STORAGE,
                "quota_exceeded",
                "delete a recording first",
            ));
        }
        Ok(())
    }

    async fn finish(
        &self,
        state: &AppState,
        upload: &Upload,
        file: &UploadedFile,
    ) -> ApiResult<Finished> {
        let archive = state.require(&ARCHIVE)?;
        let place = Self::place(&archive, upload)?;
        let _naming = archive.naming.lock().await;
        let exists = |path| async move {
            tokio::fs::try_exists(path)
                .await
                .map_err(ApiError::unexpected)
        };
        // Two uploads may have begun with one name. If this file has left already,
        // what is in its place is this one.
        if exists(file.path().to_owned()).await? && exists(place.clone()).await? {
            return Ok(Finished::Refused(taken()));
        }
        file.move_to(place).await?;
        Ok(Finished::Accepted)
    }

    async fn undo(&self, state: &AppState, upload: &Upload, file: &UploadedFile) {
        // What is in its place may be another one, unless this file has left. It goes
        // back to where it is deleted, so that a second call finds nothing to do.
        let moved = matches!(tokio::fs::try_exists(file.path()).await, Ok(false));
        let archive = state.require(&ARCHIVE);
        if let (true, Ok(archive)) = (moved, archive) {
            if let Ok(place) = Self::place(&archive, upload) {
                let _ = tokio::fs::rename(place, file.path()).await;
            }
        }
    }
}

/// What is on its way to the archive.
#[derive(Serialize, JsonSchema)]
#[schemars(crate = "apikit::schemars")]
struct Arriving {
    name: String,
    /// From the page. Whoever knows it still needs the key.
    url: String,
    received: u64,
    size: u64,
}

/// Those of the caller that can go on, also from another device.
async fn arriving(
    State(state): State<AppState>,
    caller: AuthenticatedRequest,
) -> ApiResult<Json<Vec<Arriving>>> {
    let owner = UploadOwner::of(&caller.principal);
    let found = state.require(&UPLOADS)?;
    let found = found.list_where(|upload| upload.owner() == Some(&owner));
    let arriving = found.iter().map(|it| Arriving {
        name: it.upload().metadata("filename").unwrap_or_default().into(),
        url: format!("uploads/{}", it.upload().id()),
        received: it.received(),
        size: it.upload().size(),
    });
    Ok(Json(arriving.collect()))
}

/// Whoever runs the archive makes room for a recording before its member is in the
/// field. A recorder with that member's key only has to send it, to the address this
/// gives. No request asks for this: `main` reads it from the terminal.
pub async fn expect(state: &AppState, member: &str, name: &str, size: u64) -> ApiResult<String> {
    if !MEMBERS.iter().any(|(known, _)| *known == member) {
        return Err(ApiError::invalid("no such member"));
    }
    let metadata = BTreeMap::from([("filename".to_owned(), name.to_owned())]);
    let (uploads, member) = (state.require(&UPLOADS)?, principal(member));
    let upload = uploads.create(state, Some(&member), size, metadata).await?;
    Ok(format!("uploads/{}", upload.id()))
}

/// Made while it is sent, from any position.
struct Wav {
    header: Vec<u8>,
    samples: Mutex<File>,
}

impl Wav {
    const HEADER: u32 = 44;

    fn header(size: u32) -> Vec<u8> {
        let mut header = Vec::with_capacity(Self::HEADER as usize);
        header.extend(b"RIFF");
        header.extend((size + Self::HEADER - 8).to_le_bytes());
        header.extend(b"WAVEfmt ");
        header.extend(16_u32.to_le_bytes());
        // Plain samples, one channel.
        header.extend([1, 0, 1, 0]);
        header.extend(RATE.to_le_bytes());
        header.extend((2 * RATE).to_le_bytes());
        // Two bytes, sixteen bits.
        header.extend([2, 0, 16, 0]);
        header.extend(b"data");
        header.extend(size.to_le_bytes());
        header
    }
}

#[async_trait]
impl FileSource for Wav {
    async fn read_at(&self, offset: u64, length: usize) -> io::Result<Bytes> {
        let header = usize::try_from(offset)
            .ok()
            .and_then(|offset| self.header.get(offset..))
            .unwrap_or_default();
        if !header.is_empty() {
            return Ok(Bytes::copy_from_slice(&header[..header.len().min(length)]));
        }
        let mut samples = self.samples.lock().await;
        let from = offset - u64::from(Self::HEADER);
        samples.seek(io::SeekFrom::Start(from)).await?;
        let mut bytes = vec![0; length];
        let read = samples.read(&mut bytes).await?;
        bytes.truncate(read);
        Ok(bytes.into())
    }
}

/// `member` is one of [`MEMBERS`].
fn principal(member: &str) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("recordings").expect("static issuer"),
            SubjectId::new(member).expect("static subject"),
        ),
        None,
        [],
        [],
        AuthenticationMethod::ApiKey,
        None,
    )
    .expect("static principal")
}

fn keys() -> ApiKeyAuthenticator {
    let credential = |(name, variable): (&str, &str)| {
        let secret = SecretRef::parse(&format!("env:{variable}")).expect("static reference");
        ApiKeyCredential::new(secret, principal(name))
    };
    ApiKeyAuthenticator::new(
        "x-api-key",
        Arc::new(EnvironmentSecretProvider),
        MEMBERS.map(credential).into(),
    )
    .expect("static key configuration")
}

struct ArchiveResource(PathBuf);

#[async_trait]
impl Resource for ArchiveResource {
    type Handle = Archive;

    async fn start(&self, _: &Registry) -> Result<Archive, ResourceError> {
        let folder = tokio::fs::canonicalize(&self.0).await;
        let folder = folder.map_err(|_| ResourceError)?;
        Ok(Archive {
            folder,
            naming: Mutex::default(),
        })
    }

    async fn stop(&self, _: Arc<Archive>) -> Result<(), ResourceError> {
        Ok(())
    }
}

const LINKS: ResourceKey<ReadLinks> = ResourceKey::new("links");
const UPLOADS: ResourceKey<Uploads> = ResourceKey::new("uploads");

/// For handlers; the application itself takes care of it.
struct Shared<T>(T);

#[async_trait]
impl<T: Clone + Send + Sync + 'static> Resource for Shared<T> {
    type Handle = T;

    async fn start(&self, _: &Registry) -> Result<T, ResourceError> {
        Ok(self.0.clone())
    }

    async fn stop(&self, _: Arc<T>) -> Result<(), ResourceError> {
        Ok(())
    }
}

/// The page may load and run only what comes from here.
fn page() -> StaticFolder {
    StaticFolder::new(concat!(env!("CARGO_MANIFEST_DIR"), "/web")).headers(|_, headers| {
        let policy = "default-src 'self'; frame-ancestors 'none'";
        headers.insert(CONTENT_SECURITY_POLICY, HeaderValue::from_static(policy));
    })
}

/// `folder` exists and has one folder for each member, and one for uploads.
pub fn application(folder: PathBuf) -> Api {
    let get = |path: &str| Endpoint::new(HttpMethod::Get, path, Access::Authenticated, 200);
    let file = || Contract::default().response_file();
    let recordings = apikit::schemars::schema_for!(Vec<Recording>);
    let address = apikit::schemars::schema_for!(Listen);
    let on_the_way = apikit::schemars::schema_for!(Vec<Arriving>);
    // On the same disk as the recordings, so that moving there is one step.
    let unfinished = folder.join("unfinished");
    let uploads = Uploads::new(unfinished, UploadLimits::default(), Arrivals);
    let links = ReadLinks::new(ReadLinkLimits::default());
    Api::new("Recordings")
        .authenticator(keys())
        .resource(ARCHIVE.spec(ArchiveResource(folder)))
        .resource(LINKS.spec(Shared(links.clone())))
        .resource(UPLOADS.spec(Shared(uploads.clone())))
        .folder("/", Access::Public, page())
        .uploads("/uploads", Access::Authenticated, uploads)
        .route(
            get("/arriving").contract(Contract::default().response_json(on_the_way.into())),
            arriving,
        )
        .read_links("/listen", links, listened)
        .route(
            Endpoint::new(
                HttpMethod::Post,
                "/recordings/{name}/listen",
                Access::Authenticated,
                200,
            )
            .contract(Contract::default().response_json(address.into())),
            listen,
        )
        .route(
            get("/recordings").contract(Contract::default().response_json(recordings.into())),
            list,
        )
        .route(get("/recordings/{name}/samples").contract(file()), samples)
        .route(get("/recordings/{name}/sound").contract(file()), sound)
}
