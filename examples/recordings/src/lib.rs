//! Field recordings: hours of raw sound that people listen to in a browser and
//! download for analysis.
//!
//! Every member has a folder with recordings, `ada/dawn.pcm`. A player asks for
//! the seconds it needs and a broken download goes on where it stopped, without
//! any code for it here: a [`FileReply`] answers what the request asks for.
#![forbid(unsafe_code)]
use apikit::{
    auth::{
        api_key::{ApiKeyAuthenticator, ApiKeyCredential},
        AuthenticationMethod, IssuerId, PrincipalContext, PrincipalId, SubjectId,
    },
    axum::{
        body::Bytes,
        http::{header::CACHE_CONTROL, HeaderName, HeaderValue},
    },
    files::{FileReply, FileSource},
    prelude::*,
    secrets::{EnvironmentSecretProvider, SecretRef},
};
use async_trait::async_trait;
use serde::{Deserialize, Serialize};
use std::{io, path::PathBuf, sync::Arc, time::SystemTime};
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
}

const ARCHIVE: ResourceKey<Archive> = ResourceKey::new("archive");

impl Archive {
    /// The recordings of the caller. Those of others do not exist for them.
    fn of(&self, caller: &PrincipalContext) -> PathBuf {
        self.folder.join(caller.subject().as_str())
    }

    fn path(&self, caller: &PrincipalContext, name: &Name) -> PathBuf {
        self.of(caller).join(format!("{}.pcm", name.0))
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
    let mut entries = match tokio::fs::read_dir(archive.of(&caller.principal)).await {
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
    let file = FileReply::open(archive.path(&caller.principal, &name)).await?;
    Ok((PRIVATE, file))
}

/// The same with the header that players need. No such file exists.
async fn sound(
    State(state): State<AppState>,
    caller: AuthenticatedRequest,
    Path(name): Path<Name>,
) -> ApiResult<Private> {
    let archive = state.require(&ARCHIVE)?;
    let missing = |_| ApiError::new(StatusCode::NOT_FOUND, "no_recording", "no such recording");
    let samples = File::open(archive.path(&caller.principal, &name))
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
    let file = FileReply::from_source(wav, u64::from(Wav::HEADER + size))
        .content_type(HeaderValue::from_static("audio/wav"))
        .etag(&format!("{size:x}-{:x}", recorded.as_nanos()))?;
    Ok((PRIVATE, file))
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

fn keys() -> ApiKeyAuthenticator {
    let credential = |(name, variable): (&str, &str)| {
        let member = PrincipalContext::from_verified(
            PrincipalId::new(
                IssuerId::new("recordings").expect("static issuer"),
                SubjectId::new(name).expect("static subject"),
            ),
            None,
            [],
            [],
            AuthenticationMethod::ApiKey,
            None,
        )
        .expect("static principal");
        let secret = SecretRef::parse(&format!("env:{variable}")).expect("static reference");
        ApiKeyCredential::new(secret, member)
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
        Ok(Archive { folder })
    }

    async fn stop(&self, _: Arc<Archive>) -> Result<(), ResourceError> {
        Ok(())
    }
}

/// `folder` exists and has one folder for each member.
pub fn application(folder: PathBuf) -> Api {
    let get = |path: &str| Endpoint::new(HttpMethod::Get, path, Access::Authenticated, 200);
    let file = || Contract::default().response_file();
    let recordings = apikit::schemars::schema_for!(Vec<Recording>);
    Api::new("Recordings")
        .authenticator(keys())
        .resource(ARCHIVE.spec(ArchiveResource(folder)))
        .route(
            get("/recordings").contract(Contract::default().response_json(recordings.into())),
            list,
        )
        .route(get("/recordings/{name}/samples").contract(file()), samples)
        .route(get("/recordings/{name}/sound").contract(file()), sound)
}
