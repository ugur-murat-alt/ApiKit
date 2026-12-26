//! tus 1.0: how clients begin, continue, ask for and cancel an upload.
use super::{
    store::{blocking, broken, unavailable, Store, Turn},
    Uploads,
};
use crate::{request::TransferPlace, ApiError, ApiResult, AppState, PrincipalContext};
use axum::{
    body::{Body, Bytes},
    extract::{Path, State},
    http::{header, request::Parts, HeaderMap, HeaderName, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use base64::{engine::general_purpose::STANDARD, Engine};
use http_body_util::BodyExt;
use std::{
    collections::BTreeMap,
    future::Future,
    pin::Pin,
    sync::{Arc, Mutex},
    time::{Duration, SystemTime},
};
use tokio::sync::{oneshot, OwnedSemaphorePermit};
use tokio_util::sync::CancellationToken;

const VERSION: HeaderValue = HeaderValue::from_static("1.0.0");
const PIECE: &str = "application/offset+octet-stream";
const TUS_RESUMABLE: HeaderName = HeaderName::from_static("tus-resumable");
const TUS_VERSION: HeaderName = HeaderName::from_static("tus-version");
const TUS_EXTENSION: HeaderName = HeaderName::from_static("tus-extension");
const TUS_MAX_SIZE: HeaderName = HeaderName::from_static("tus-max-size");
const UPLOAD_OFFSET: HeaderName = HeaderName::from_static("upload-offset");
const UPLOAD_LENGTH: HeaderName = HeaderName::from_static("upload-length");
const UPLOAD_METADATA: HeaderName = HeaderName::from_static("upload-metadata");
const UPLOAD_EXPIRES: HeaderName = HeaderName::from_static("upload-expires");

/// What a page of another origin sends: for `CorsPolicy::allow_headers`.
pub const REQUEST_HEADERS: [HeaderName; 5] = [
    TUS_RESUMABLE,
    UPLOAD_LENGTH,
    UPLOAD_METADATA,
    UPLOAD_OFFSET,
    header::CONTENT_TYPE,
];

/// What a page of another origin has to see: for `CorsPolicy::expose_headers`.
pub const RESPONSE_HEADERS: [HeaderName; 6] = [
    TUS_RESUMABLE,
    header::LOCATION,
    UPLOAD_OFFSET,
    UPLOAD_LENGTH,
    UPLOAD_METADATA,
    UPLOAD_EXPIRES,
];

/// Collected before it is written, as long as it does not have to be waited for.
const FLUSH: usize = 256 * 1024;

/// How the request coordinator lets a client send, once it gave the place of the
/// request back.
pub(crate) struct Terms {
    pub place: TransferPlace,
    /// Without anything from the client.
    pub stall: Duration,
    pub draining: CancellationToken,
}

type Receive = dyn FnOnce(Terms) -> Pin<Box<dyn Future<Output = Response> + Send>> + Send;

/// The rest of an answer that takes as long as the client sends.
#[derive(Clone)]
pub(crate) struct Receiving(Arc<Mutex<Option<Box<Receive>>>>);

impl Receiving {
    pub(crate) async fn run(self, terms: Terms) -> Response {
        let receive = super::store::lock(&self.0).take();
        match receive {
            Some(receive) => receive(terms).await,
            None => ApiError::internal().into_response(),
        }
    }
}

fn answer(status: StatusCode) -> Response {
    let mut response = status.into_response();
    headers(response.headers_mut());
    response
}

fn headers(headers: &mut HeaderMap) {
    headers.insert(TUS_RESUMABLE, VERSION);
    let no_store = HeaderValue::from_static("no-store");
    headers.insert(header::CACHE_CONTROL, no_store);
}

fn refuse(error: ApiError) -> Response {
    let mut response = error.into_response();
    headers(response.headers_mut());
    response
}

fn wrong(status: StatusCode, code: &'static str, detail: &'static str) -> Response {
    refuse(ApiError::new(status, code, detail))
}

/// One value, or nothing that could be meant in two ways.
fn single<'a>(headers: &'a HeaderMap, name: &HeaderName) -> Option<&'a str> {
    let mut values = headers.get_all(name).iter();
    let value = values.next()?.to_str().ok()?;
    values.next().is_none().then_some(value)
}

fn number(headers: &HeaderMap, name: &HeaderName) -> Option<u64> {
    let text = single(headers, name)?;
    let digits = !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit());
    digits.then(|| text.parse().ok())?
}

fn check_version(headers: &HeaderMap) -> Result<(), Response> {
    if single(headers, &TUS_RESUMABLE) == Some("1.0.0") {
        return Ok(());
    }
    let mut response = wrong(
        StatusCode::PRECONDITION_FAILED,
        "unsupported_upload_protocol",
        "This server speaks tus 1.0.0.",
    );
    response.headers_mut().insert(TUS_VERSION, VERSION);
    Err(response)
}

fn metadata(headers: &HeaderMap) -> Option<BTreeMap<String, String>> {
    let mut metadata = BTreeMap::new();
    if !headers.contains_key(UPLOAD_METADATA) {
        return Some(metadata);
    }
    for pair in single(headers, &UPLOAD_METADATA)?.split(',') {
        let pair = pair.trim();
        let (name, value) = pair.split_once(' ').unwrap_or((pair, ""));
        let value = String::from_utf8(STANDARD.decode(value.trim()).ok()?).ok()?;
        if name.is_empty() || metadata.insert(name.to_owned(), value).is_some() {
            return None;
        }
    }
    Some(metadata)
}

fn metadata_header(metadata: &BTreeMap<String, String>) -> Option<HeaderValue> {
    let pair = |(name, value): (&String, &String)| {
        if value.is_empty() {
            return name.clone();
        }
        format!("{name} {}", STANDARD.encode(value))
    };
    let pairs: Vec<_> = metadata.iter().map(pair).collect();
    // One that an application made may have names no header can hold.
    HeaderValue::from_str(&pairs.join(",")).ok()
}

/// Where it stands, and until when it can go on.
fn describe(store: &Store, turn: &Turn, headers: &mut HeaderMap) {
    headers.insert(UPLOAD_OFFSET, turn.entry.offset().into());
    if !turn.entry.is_complete() {
        let expires = SystemTime::now() + store.left(&turn.entry);
        let expires = HeaderValue::from_str(&httpdate::fmt_http_date(expires));
        headers.extend(expires.map(|expires| (UPLOAD_EXPIRES, expires)));
    }
}

/// How the routes of one [`Uploads`] answer.
#[derive(Clone)]
pub(crate) struct Wire {
    pub uploads: Uploads,
    /// The last part of the path.
    pub name: Arc<str>,
    /// Whoever has the address may use it.
    pub anybody: bool,
}

type Caller = Option<axum::Extension<PrincipalContext>>;

fn principal(caller: &Caller) -> Option<&PrincipalContext> {
    caller.as_ref().map(|caller| &caller.0)
}

impl Wire {
    pub(crate) fn options(&self) -> Response {
        let mut response = answer(StatusCode::NO_CONTENT);
        let headers = response.headers_mut();
        headers.insert(TUS_VERSION, VERSION);
        let extensions = HeaderValue::from_static("creation,expiration,termination");
        headers.insert(TUS_EXTENSION, extensions);
        headers.insert(TUS_MAX_SIZE, self.uploads.store.limits.max_size.into());
        response
    }

    pub(crate) async fn create(
        self,
        State(state): State<AppState>,
        caller: Caller,
        headers: HeaderMap,
    ) -> Response {
        if let Err(response) = check_version(&headers) {
            return response;
        }
        let Some(size) = number(&headers, &UPLOAD_LENGTH) else {
            return wrong(
                StatusCode::BAD_REQUEST,
                "invalid_upload_length",
                "Upload-Length says how large the whole file is.",
            );
        };
        let Some(metadata) = metadata(&headers) else {
            return wrong(
                StatusCode::BAD_REQUEST,
                "invalid_upload_metadata",
                "Upload-Metadata has names and UTF-8 values in Base64.",
            );
        };
        let caller = principal(&caller);
        let store = &self.uploads.store;
        let turn = match store.begin(&state, caller, size, metadata).await {
            Ok(turn) => turn,
            Err(error) => return refuse(error),
        };
        // An empty file has arrived.
        if let Err(error) = self.uploads.finish(&turn, &state).await {
            return refuse(error);
        }
        let id = &turn.entry.upload.id;
        let mut response = answer(StatusCode::CREATED);
        describe(store, &turn, response.headers_mut());
        // Relative, so that a proxy may have the server under another path.
        let location = HeaderValue::from_str(&format!("{}/{id}", self.name));
        let location = location.map(|location| (header::LOCATION, location));
        response.headers_mut().extend(location);
        response
    }

    pub(crate) async fn status(
        self,
        State(state): State<AppState>,
        caller: Caller,
        Path(id): Path<String>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(response) = check_version(&headers) {
            return response;
        }
        let store = &self.uploads.store;
        let turn = store.turn(&id, principal(&caller), self.anybody).await;
        let turn = match turn {
            Ok(turn) => turn,
            Err(error) => return refuse(error),
        };
        // With all bytes a client takes it for done, so it has to be.
        if let Err(error) = self.uploads.finish(&turn, &state).await {
            return refuse(error);
        }
        let mut response = answer(StatusCode::OK);
        let headers = response.headers_mut();
        describe(store, &turn, headers);
        let upload = &turn.entry.upload;
        headers.insert(UPLOAD_LENGTH, upload.size.into());
        if !upload.metadata.is_empty() {
            let metadata = metadata_header(&upload.metadata);
            headers.extend(metadata.map(|metadata| (UPLOAD_METADATA, metadata)));
        }
        response
    }

    pub(crate) async fn cancel(
        self,
        State(state): State<AppState>,
        caller: Caller,
        Path(id): Path<String>,
        headers: HeaderMap,
    ) -> Response {
        if let Err(response) = check_version(&headers) {
            return response;
        }
        let store = &self.uploads.store;
        let cancelled = match store.turn(&id, principal(&caller), self.anybody).await {
            Ok(turn) if matches!(turn.entry.outcome(), Some(Ok(()))) => Err(ApiError::new(
                StatusCode::CONFLICT,
                "upload_finished",
                "The file is there already.",
            )),
            Ok(turn) => {
                let (store, of) = (store.clone(), state.clone());
                // Goes on when the client leaves.
                let work = owned(&state, async move { store.discard(&turn, &of).await });
                work.await.and_then(|cancelled| cancelled)
            }
            Err(error) => Err(error),
        };
        match cancelled {
            Ok(()) => answer(StatusCode::NO_CONTENT),
            Err(error) => refuse(error),
        }
    }

    pub(crate) async fn append(
        self,
        State(state): State<AppState>,
        caller: Caller,
        Path(id): Path<String>,
        request: axum::extract::Request,
    ) -> Response {
        let (parts, body) = request.into_parts();
        let checked = self.may_append(&parts, principal(&caller), &id).await;
        let turn = match checked {
            Ok(turn) => turn,
            Err(response) => return response,
        };
        let permit = match self.uploads.store.try_receive() {
            Ok(permit) => permit,
            Err(error) => return refuse(error),
        };
        let receive = move |terms| -> Pin<Box<dyn Future<Output = Response> + Send>> {
            Box::pin(self.receive(turn, permit, state, body, terms))
        };
        // What the route promises, until the real answer takes its place.
        let mut response = StatusCode::NO_CONTENT.into_response();
        let receiving = Receiving(Arc::new(Mutex::new(Some(Box::new(receive)))));
        response.extensions_mut().insert(receiving);
        response
    }

    async fn may_append(
        &self,
        parts: &Parts,
        caller: Option<&PrincipalContext>,
        id: &str,
    ) -> Result<Turn, Response> {
        let headers = &parts.headers;
        check_version(headers)?;
        if single(headers, &header::CONTENT_TYPE) != Some(PIECE)
            || headers.contains_key(header::CONTENT_ENCODING)
        {
            return Err(wrong(
                StatusCode::UNSUPPORTED_MEDIA_TYPE,
                "unsupported_upload_type",
                "A piece of an upload is application/offset+octet-stream, not encoded.",
            ));
        }
        let Some(offset) = number(headers, &UPLOAD_OFFSET) else {
            return Err(wrong(
                StatusCode::BAD_REQUEST,
                "invalid_upload_offset",
                "Upload-Offset says where the piece begins.",
            ));
        };
        let store = &self.uploads.store;
        let turn = store.turn(id, caller, self.anybody).await.map_err(refuse)?;
        if offset != turn.entry.offset() {
            // Nothing is written twice and no gap is left. The answer says where
            // to go on.
            let mut response = wrong(
                StatusCode::CONFLICT,
                "upload_offset_mismatch",
                "The upload goes on at another place.",
            );
            describe(store, &turn, response.headers_mut());
            return Err(response);
        }
        let length = number(headers, &header::CONTENT_LENGTH).unwrap_or(0);
        if length > turn.entry.upload.size - offset {
            return Err(too_much());
        }
        Ok(turn)
    }

    /// The writer is a task of its own: a client that leaves takes this future
    /// with it, but not a write that is under way.
    async fn receive(
        self,
        turn: Turn,
        permit: OwnedSemaphorePermit,
        state: AppState,
        body: Body,
        terms: Terms,
    ) -> Response {
        let gone = CancellationToken::new();
        let _gone = gone.clone().drop_guard();
        let store = self.uploads.store;
        let of = state.clone();
        let work = owned(&state, async move {
            let _places = (terms.place, permit);
            let ends = Ends {
                gone,
                stall: terms.stall,
                draining: terms.draining,
            };
            if let Err(error) = write(&store, &turn, body, ends).await {
                // What did arrive counts.
                let mut response = refuse(error);
                describe(&store, &turn, response.headers_mut());
                return response;
            }
            if turn.entry.is_complete() {
                if let Err(error) = store.finish(&turn, &of).await {
                    return refuse(error);
                }
            }
            let mut response = answer(StatusCode::NO_CONTENT);
            describe(&store, &turn, response.headers_mut());
            response
        });
        work.await.unwrap_or_else(refuse)
    }
}

impl Uploads {
    /// If all of it is here. Goes on when nobody waits for it any more.
    pub(super) async fn finish(&self, turn: &Turn, state: &AppState) -> ApiResult<()> {
        if !turn.entry.is_complete() {
            return Ok(());
        }
        if let Some(outcome) = turn.entry.outcome() {
            return outcome;
        }
        let (store, turn, of) = (self.store.clone(), turn.clone(), state.clone());
        owned(state, async move { store.finish(&turn, &of).await }).await?
    }
}

/// Work that an ending application waits for, whoever asked for it.
async fn owned<T: Send + 'static>(
    state: &AppState,
    work: impl Future<Output = T> + Send + 'static,
) -> ApiResult<T> {
    let (tell, told) = oneshot::channel();
    let job = move |_| async move {
        let _ = tell.send(work.await);
        Ok(())
    };
    state
        .tasks()
        .spawn_admitted("uploads", job)
        .map_err(|_| unavailable())?;
    told.await.map_err(|_| unavailable())
}

fn too_much() -> Response {
    wrong(
        StatusCode::PAYLOAD_TOO_LARGE,
        "upload_too_long",
        "This is more than the size the upload began with.",
    )
}

struct Ends {
    gone: CancellationToken,
    stall: Duration,
    draining: CancellationToken,
}

fn stopped(detail: &'static str) -> ApiError {
    let error = ApiError::new(StatusCode::SERVICE_UNAVAILABLE, "upload_paused", detail);
    error.with_retry_after(Duration::from_secs(1))
}

async fn write(store: &Arc<Store>, turn: &Turn, mut body: Body, ends: Ends) -> ApiResult<()> {
    let entry = &turn.entry;
    if entry.outcome().is_some() || entry.is_complete() {
        return Ok(());
    }
    let (opened, of) = (store.clone(), turn.clone());
    let writing = blocking(move || opened.open_part(of)).await;
    let mut writing = writing.and_then(|writing| writing).map_err(broken)?;
    let mut result = Ok(());
    let mut arrived = entry.offset();
    let mut more = true;
    while more && result.is_ok() {
        let mut bytes: Vec<Bytes> = Vec::new();
        let mut length = 0;
        while length < FLUSH {
            let frame = tokio::select! {
                biased;
                () = turn.wanted.cancelled() => Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "upload_taken_over",
                    "Another request goes on with this upload.",
                )),
                () = ends.gone.cancelled() => Err(stopped("The client left.")),
                () = ends.draining.cancelled() => Err(stopped("The server ends.")),
                frame = body.frame() => Ok(frame),
                // What is here is written before the rest is waited for.
                () = std::future::ready(()), if !bytes.is_empty() => break,
                () = tokio::time::sleep(ends.stall) => Err(ApiError::new(
                    StatusCode::REQUEST_TIMEOUT,
                    "upload_stalled",
                    "Nothing arrived for too long.",
                )),
            };
            match frame {
                Ok(Some(Ok(frame))) => {
                    let Ok(data) = frame.into_data() else {
                        continue;
                    };
                    arrived += data.len() as u64;
                    if arrived > entry.upload.size {
                        result = Err(ApiError::new(
                            StatusCode::PAYLOAD_TOO_LARGE,
                            "upload_too_long",
                            "This is more than the size the upload began with.",
                        ));
                        more = false;
                        break;
                    }
                    length += data.len();
                    bytes.push(data);
                }
                Ok(None) => {
                    more = false;
                    break;
                }
                Ok(Some(Err(_))) => {
                    result = Err(stopped("The connection broke off."));
                    break;
                }
                Err(error) => {
                    result = Err(error);
                    break;
                }
            }
        }
        if !bytes.is_empty() {
            let written = blocking(move || {
                let written = writing.write(&bytes);
                (writing, written)
            });
            let written = written.await.map_err(broken)?;
            writing = written.0;
            if let Err(error) = written.1 {
                result = Err(broken(error));
            }
        }
    }
    let confirmed = blocking(move || writing.confirm()).await;
    let confirmed = confirmed.and_then(|confirmed| confirmed).map_err(broken);
    result.and(confirmed)
}
