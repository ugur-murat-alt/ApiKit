//! Addresses that are proof enough for one file and a short time.
use super::FileReply;
use crate::{
    auth::{PrincipalId, TenantId},
    core::CancellationToken,
    secrets::SecretValue,
    ApiError, ApiResult, PrincipalContext,
};
use axum::{
    http::{header, HeaderValue, StatusCode},
    response::{IntoResponse, Response},
};
use std::{
    collections::HashMap,
    future::Future,
    sync::{Arc, Mutex, MutexGuard},
    time::{Duration, Instant, SystemTime},
};

const YEAR: Duration = Duration::from_secs(365 * 24 * 3600);

/// Bounds of one [`ReadLinks`].
#[derive(Clone, Copy, Debug)]
#[non_exhaustive]
pub struct ReadLinkLimits {
    /// Addresses that can be used at the same time.
    pub max_links: usize,
    /// Of these for one caller.
    pub max_links_per_owner: usize,
    /// The longest time one can be asked for.
    pub max_lifetime: Duration,
}

impl Default for ReadLinkLimits {
    fn default() -> Self {
        Self {
            max_links: 20_000,
            max_links_per_owner: 1000,
            max_lifetime: Duration::from_secs(12 * 3600),
        }
    }
}

/// Addresses for elements of a page that cannot send a credential, such as
/// `<img>` and `<video>`, for [`Api::read_links`](crate::Api::read_links).
///
/// An authorized call [creates](Self::create) one for one thing. The address has a
/// random part that tells nothing and that nobody can guess. It works for whoever
/// has it, for parts of the file too, until its time is over, the credential of its
/// owner ends or it is [revoked](Self::revoke_where). This process remembers them:
/// another one does not know them, and none does after a restart.
///
/// Clones are the same addresses.
#[derive(Clone)]
pub struct ReadLinks {
    limits: ReadLinkLimits,
    links: Arc<Mutex<HashMap<String, ReadLink>>>,
}

/// What an address is for. Never holds the address itself.
#[derive(Clone)]
pub struct ReadLink {
    inner: Arc<Link>,
}

struct Link {
    owner: PrincipalId,
    tenant: Option<TenantId>,
    /// Of the credential of the owner.
    expires: Option<SystemTime>,
    target: String,
    until: Instant,
    ended: CancellationToken,
}

impl ReadLink {
    /// Who asked for it. What they were allowed then says nothing about now.
    pub fn owner(&self) -> &PrincipalId {
        &self.inner.owner
    }

    pub fn tenant(&self) -> Option<&TenantId> {
        self.inner.tenant.as_ref()
    }

    /// What the application said it is for.
    pub fn target(&self) -> &str {
        &self.inner.target
    }

    /// Its file is being opened or sent.
    fn is_used(&self) -> bool {
        Arc::strong_count(&self.inner) > 1
    }

    fn is_over(&self) -> bool {
        self.inner.until <= Instant::now()
            || self.inner.expires.is_some_and(|it| it <= SystemTime::now())
    }
}

impl ReadLinks {
    pub fn new(limits: ReadLinkLimits) -> Self {
        Self {
            limits,
            links: Arc::default(),
        }
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, ReadLink>> {
        self.links.lock().unwrap_or_else(|error| error.into_inner())
    }

    /// The last part of a new address, for `target` and nothing else: a name that
    /// the application gives to one file. Check first that `owner` may read it.
    ///
    /// The address is a secret of the caller. Put it into the answer and nowhere
    /// else; the value does not show itself in logs.
    pub fn create(
        &self,
        owner: &PrincipalContext,
        target: impl Into<String>,
        lifetime: Duration,
    ) -> ApiResult<SecretValue> {
        owner
            .check_validity()
            .map_err(|_| ApiError::from(crate::auth::AuthorizationError::Expired))?;
        let link = ReadLink {
            inner: Arc::new(Link {
                owner: owner.identity().clone(),
                tenant: owner.tenant().cloned(),
                expires: owner.expires_at(),
                target: target.into(),
                until: Instant::now() + lifetime.min(self.limits.max_lifetime).min(YEAR),
                ended: CancellationToken::new(),
            }),
        };
        let mut links = self.lock();
        let of_owner = |links: &HashMap<String, ReadLink>| {
            let same = |link: &&ReadLink| {
                link.owner() == owner.identity() && link.tenant() == owner.tenant()
            };
            let live = links.values().filter(|link| !link.is_over());
            live.filter(same).count()
        };
        let live = |links: &HashMap<String, ReadLink>| {
            links.values().filter(|link| !link.is_over()).count()
        };
        if links.len() >= self.limits.max_links
            || of_owner(&links) >= self.limits.max_links_per_owner
        {
            // One whose file is still sent stays, so that it can be revoked.
            links.retain(|_, link| !link.is_over() || link.is_used());
            if live(&links) >= self.limits.max_links
                || of_owner(&links) >= self.limits.max_links_per_owner
            {
                return Err(ApiError::new(
                    StatusCode::TOO_MANY_REQUESTS,
                    "too_many_read_links",
                    "Too many addresses are in use.",
                ));
            }
        }
        let name = uuid::Uuid::new_v4().simple().to_string();
        links.insert(name.clone(), link);
        drop(links);
        SecretValue::new(name).map_err(ApiError::unexpected)
    }

    /// End addresses at once, also for what is being sent with them, for example of
    /// somebody whose access was taken away. Take the access away first. Returns
    /// how many.
    pub fn revoke_where(&self, selects: impl Fn(&ReadLink) -> bool) -> usize {
        let mut count = 0;
        self.lock().retain(|_, link| {
            let ends = selects(link);
            if ends {
                link.inner.ended.cancel();
                count += 1;
            }
            !ends
        });
        count
    }

    pub(crate) async fn answer<F, R>(
        &self,
        name: &str,
        open: impl FnOnce(ReadLink) -> F,
    ) -> Response
    where
        F: Future<Output = ApiResult<R>>,
        R: IntoResponse,
    {
        let link = self.lock().get(name).cloned();
        // The same answer for one that was never there.
        let Some(link) = link.filter(|link| !link.is_over()) else {
            return over();
        };
        let used = link.clone();
        let (ended, expires) = (link.inner.ended.clone(), link.inner.expires);
        let mut response = match open(link).await {
            Ok(response) => response.into_response(),
            Err(error) => error.into_response(),
        };
        // Taken away while it was opened.
        if ended.is_cancelled() {
            return over();
        }
        if let Some(file) = response.extensions_mut().remove::<FileReply>() {
            response
                .extensions_mut()
                .insert(file.until(ended).expires(expires).keeps(used));
        }
        let headers = response.headers_mut();
        for (name, value) in [
            // A document that was opened by its address tells nobody the address,
            // and does nothing in the name of the application.
            (header::REFERRER_POLICY, "no-referrer"),
            (
                header::CONTENT_SECURITY_POLICY,
                "sandbox; default-src 'none'; style-src 'unsafe-inline'; img-src data:; media-src data:",
            ),
        ] {
            let value = HeaderValue::from_static(value);
            headers.entry(name).or_insert(value);
        }
        response
    }
}

fn over() -> Response {
    ApiError::new(
        StatusCode::NOT_FOUND,
        "unknown_read_link",
        "This address is not valid or no longer.",
    )
    .into_response()
}

impl std::fmt::Debug for ReadLinks {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ReadLinks").finish_non_exhaustive()
    }
}
