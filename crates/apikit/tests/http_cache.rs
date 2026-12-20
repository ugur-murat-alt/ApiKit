#![cfg(all(feature = "http-cache", feature = "cache-memory"))]

use apikit_rs::{
    axum::{
        body::{to_bytes, Body},
        http::{header, HeaderMap, HeaderValue, Method, StatusCode, Uri},
        response::Response,
    },
    core::{Registry, Resource},
    http_cache::{HttpCache, HttpCachePolicy, HttpCacheScope},
    integrations::{
        cache::{CacheError, CacheStore, CacheValue, FailurePolicy, ScopedKey},
        memory::{MemoryCache, MemoryCacheConfig, MemoryCacheResource},
        OperationBudget,
    },
    RequestCancellation,
};
use async_trait::async_trait;
use std::{
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    time::{Duration, Instant},
};
use tokio::sync::{Notify, Semaphore};

fn budget() -> OperationBudget {
    OperationBudget::standalone(Duration::from_secs(10)).unwrap()
}

fn response(value: &'static str) -> Response {
    let mut response = Response::new(Body::from(value));
    response
        .headers_mut()
        .insert(header::CONTENT_TYPE, HeaderValue::from_static("text/plain"));
    response
}

fn fields(items: &[(&str, &str)]) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for (name, value) in items {
        headers.append(
            name.parse::<apikit_rs::axum::http::HeaderName>().unwrap(),
            HeaderValue::from_str(value).unwrap(),
        );
    }
    headers
}

async fn setup(scope: HttpCacheScope) -> (HttpCache, Arc<MemoryCache>) {
    let store = Arc::new(
        MemoryCacheResource(MemoryCacheConfig::default())
            .start(&Registry::default())
            .await
            .unwrap(),
    );
    let cache = HttpCache::new(
        store.clone(),
        HttpCachePolicy::new(scope, Duration::from_secs(30)),
    )
    .unwrap();
    (cache, store)
}

fn public_key(cache: &HttpCache, headers: &HeaderMap) -> ScopedKey {
    let variant = cache
        .variant(
            &Method::GET,
            &Uri::from_static("/products?sort=name"),
            headers,
        )
        .unwrap();
    ScopedKey::public("http:products:v1", &variant).unwrap()
}

async fn body(response: Response) -> Vec<u8> {
    to_bytes(response.into_body(), 1_000_000)
        .await
        .unwrap()
        .to_vec()
}

#[tokio::test]
async fn fresh_get_reuses_body_and_emits_safe_conditional_metadata() {
    let (cache, _) = setup(HttpCacheScope::Public).await;
    let headers = HeaderMap::new();
    let key = public_key(&cache, &headers);
    let first = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            response("value")
        })
        .await
        .unwrap();
    assert_eq!(first.status(), StatusCode::OK);
    assert_eq!(
        first.headers()[header::CACHE_CONTROL],
        "public, max-age=30, must-revalidate"
    );
    assert!(first.headers().contains_key(header::DATE));
    assert!(first.headers().contains_key(header::AGE));
    let etag = first.headers()[header::ETAG].to_str().unwrap().to_owned();
    assert_eq!(body(first).await, b"value");
    let hit = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            panic!("cache hit must not execute origin")
        })
        .await
        .unwrap();
    assert_eq!(body(hit).await, b"value");
    let conditional = fields(&[("if-none-match", &format!("\"not-current\", W/{etag}"))]);
    let not_modified = cache
        .respond(&key, &Method::GET, &conditional, &budget(), async {
            panic!("conditional hit must not execute origin")
        })
        .await
        .unwrap();
    assert_eq!(not_modified.status(), StatusCode::NOT_MODIFIED);
    for name in [
        header::ETAG,
        header::DATE,
        header::CACHE_CONTROL,
        header::VARY,
        header::AGE,
    ] {
        assert!(not_modified.headers().contains_key(name));
    }
    assert!(!not_modified.headers().contains_key(header::CONTENT_LENGTH));
    assert!(!not_modified.headers().contains_key(header::CONTENT_TYPE));
    assert!(body(not_modified).await.is_empty());
}

#[tokio::test]
async fn head_hits_get_and_head_miss_never_stores_a_bodyless_get() {
    let (cache, store) = setup(HttpCacheScope::Public).await;
    let headers = HeaderMap::new();
    let key = public_key(&cache, &headers);
    assert_eq!(
        cache
            .variant(
                &Method::HEAD,
                &Uri::from_static("/products?sort=name"),
                &headers
            )
            .unwrap(),
        cache
            .variant(
                &Method::GET,
                &Uri::from_static("/products?sort=name"),
                &headers
            )
            .unwrap()
    );
    let missed = cache
        .respond(&key, &Method::HEAD, &headers, &budget(), async {
            response("origin head")
        })
        .await
        .unwrap();
    assert_eq!(missed.status(), StatusCode::OK);
    assert!(CacheStore::get(store.as_ref(), &key)
        .await
        .unwrap()
        .is_none());
    cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            response("get body")
        })
        .await
        .unwrap();
    let head = cache
        .respond(&key, &Method::HEAD, &headers, &budget(), async {
            panic!("HEAD reuses GET metadata")
        })
        .await
        .unwrap();
    assert_eq!(head.headers()[header::CONTENT_LENGTH], "8");
    assert!(body(head).await.is_empty());
    let head_304 = cache
        .respond(
            &key,
            &Method::HEAD,
            &fields(&[("if-none-match", "*")]),
            &budget(),
            async { panic!("conditional HEAD hit") },
        )
        .await
        .unwrap();
    assert_eq!(head_304.status(), StatusCode::NOT_MODIFIED);
    assert!(body(head_304).await.is_empty());
    let get = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            panic!("HEAD cannot overwrite cached GET")
        })
        .await
        .unwrap();
    assert_eq!(body(get).await, b"get body");
}

#[tokio::test]
async fn trusted_tenant_principal_keys_and_vary_variants_are_disjoint() {
    let (cache, _) = setup(HttpCacheScope::Principal).await;
    let tr = fields(&[("accept-language", "tr"), ("authorization", "opaque")]);
    let en = fields(&[("accept-language", "en"), ("authorization", "opaque")]);
    let uri = Uri::from_static("/profile");
    let tr_variant = cache.variant(&Method::GET, &uri, &tr).unwrap();
    let en_variant = cache.variant(&Method::GET, &uri, &en).unwrap();
    assert_ne!(tr_variant, en_variant);
    let a = ScopedKey::principal("http:profile:v1", "tenant-a", "user", &tr_variant).unwrap();
    let b = ScopedKey::principal("http:profile:v1", "tenant-b", "user", &tr_variant).unwrap();
    let c = ScopedKey::principal("http:profile:v1", "tenant-a", "other", &tr_variant).unwrap();
    for (key, value) in [(&a, "one"), (&b, "two"), (&c, "three")] {
        let loaded = cache
            .respond(key, &Method::GET, &tr, &budget(), async { response(value) })
            .await
            .unwrap();
        assert_eq!(
            loaded.headers()[header::CACHE_CONTROL],
            "private, max-age=30, must-revalidate"
        );
        assert_eq!(body(loaded).await, value.as_bytes());
    }
    let english = ScopedKey::principal("http:profile:v1", "tenant-a", "user", &en_variant).unwrap();
    assert_eq!(
        body(
            cache
                .respond(&english, &Method::GET, &en, &budget(), async {
                    response("english")
                })
                .await
                .unwrap()
        )
        .await,
        b"english"
    );
    assert_eq!(
        body(
            cache
                .respond(&a, &Method::GET, &tr, &budget(), async {
                    panic!("tenant a hit")
                })
                .await
                .unwrap()
        )
        .await,
        b"one"
    );
    assert_ne!(
        cache
            .variant(&Method::GET, &uri, &HeaderMap::new())
            .unwrap(),
        cache
            .variant(&Method::GET, &uri, &fields(&[("accept-language", "")]))
            .unwrap()
    );
    assert_ne!(
        cache
            .variant(&Method::GET, &uri, &fields(&[("host", "one.example")]))
            .unwrap(),
        cache
            .variant(&Method::GET, &uri, &fields(&[("host", "two.example")]))
            .unwrap()
    );
    assert_ne!(
        cache
            .variant(
                &Method::GET,
                &uri,
                &fields(&[("accept-language", "a"), ("accept-language", "b")])
            )
            .unwrap(),
        cache
            .variant(&Method::GET, &uri, &fields(&[("accept-language", "ab")]))
            .unwrap()
    );
}

#[tokio::test]
async fn privacy_and_origin_restrictions_bypass_without_losing_headers_or_body() {
    let (cache, store) = setup(HttpCacheScope::Public).await;
    let headers = HeaderMap::new();
    let key = public_key(&cache, &headers);
    let restrictions = [
        ("cache-control", "no-store"),
        ("cache-control", "no-cache"),
        ("cache-control", "private"),
        ("cache-control", "max-age=0"),
        ("cache-control", "max-age=5, max-age=20"),
        ("set-cookie", "sid=opaque"),
        ("vary", "*"),
        ("vary", "x-unknown"),
        ("x-application-header", "must survive"),
    ];
    for (name, value) in restrictions {
        let mut origin = response("uncached");
        origin.headers_mut().insert(
            name.parse::<apikit_rs::axum::http::HeaderName>().unwrap(),
            HeaderValue::from_static(value),
        );
        let result = cache
            .respond(&key, &Method::GET, &headers, &budget(), async { origin })
            .await
            .unwrap();
        assert_eq!(result.headers()[name], value);
        assert_eq!(body(result).await, b"uncached");
        assert!(CacheStore::get(store.as_ref(), &key)
            .await
            .unwrap()
            .is_none());
    }
    cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            response("public")
        })
        .await
        .unwrap();
    for sensitive in [
        fields(&[("authorization", "opaque")]),
        fields(&[("cookie", "sid=opaque")]),
        fields(&[("cache-control", "no-cache")]),
        fields(&[("cache-control", "no-store")]),
        fields(&[("cache-control", "max-age=0")]),
        fields(&[("range", "bytes=0-1")]),
    ] {
        let calls = AtomicUsize::new(0);
        let result = cache
            .respond(&key, &Method::GET, &sensitive, &budget(), async {
                calls.fetch_add(1, Ordering::SeqCst);
                response("fresh private")
            })
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        if sensitive.contains_key(header::AUTHORIZATION) || sensitive.contains_key(header::COOKIE) {
            assert_eq!(result.headers()[header::CACHE_CONTROL], "private, no-store");
        }
        assert_eq!(body(result).await, b"fresh private");
    }
}

#[tokio::test]
async fn public_response_setting_cookie_cannot_be_cached_downstream() {
    let (cache, store) = setup(HttpCacheScope::Public).await;
    let headers = HeaderMap::new();
    let key = public_key(&cache, &headers);
    let calls = AtomicUsize::new(0);
    for expected in 1..=2 {
        let result = cache
            .respond(&key, &Method::GET, &headers, &budget(), async {
                calls.fetch_add(1, Ordering::SeqCst);
                let mut origin = response("personalized");
                origin.headers_mut().insert(
                    header::SET_COOKIE,
                    HeaderValue::from_static("sid=opaque; HttpOnly"),
                );
                origin.headers_mut().insert(
                    header::CACHE_CONTROL,
                    HeaderValue::from_static("public, max-age=86400, no-transform"),
                );
                origin
            })
            .await
            .unwrap();
        assert_eq!(calls.load(Ordering::SeqCst), expected);
        assert_eq!(
            result.headers()[header::CACHE_CONTROL],
            "private, no-store, no-transform"
        );
        assert_eq!(result.headers()[header::SET_COOKIE], "sid=opaque; HttpOnly");
        assert_eq!(body(result).await, b"personalized");
        assert!(CacheStore::get(store.as_ref(), &key)
            .await
            .unwrap()
            .is_none());
    }
}

#[tokio::test]
async fn private_bypass_cannot_emit_a_public_downstream_policy() {
    let (cache, store) = setup(HttpCacheScope::Tenant).await;
    let key = ScopedKey::tenant("http:v1", "trusted-tenant", "profile").unwrap();
    let headers = fields(&[("cookie", "session=opaque")]);
    let result = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            let mut response = response("private body");
            response.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=86400, no-transform"),
            );
            response
        })
        .await
        .unwrap();
    assert_eq!(
        result.headers()[header::CACHE_CONTROL],
        "private, no-store, no-transform"
    );
    assert_eq!(body(result).await, b"private body");
    assert!(CacheStore::get(store.as_ref(), &key)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn origin_freshness_only_tightens_and_stale_backend_entries_are_misses() {
    let (cache, store) = setup(HttpCacheScope::Public).await;
    let headers = HeaderMap::new();
    let key = public_key(&cache, &headers);
    let result = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            let mut origin = response("short lived");
            origin.headers_mut().insert(
                header::CACHE_CONTROL,
                HeaderValue::from_static("public, max-age=20, s-maxage=10, no-transform"),
            );
            origin
                .headers_mut()
                .insert(header::AGE, HeaderValue::from_static("3"));
            origin
        })
        .await
        .unwrap();
    assert_eq!(
        result.headers()[header::CACHE_CONTROL],
        "public, max-age=10, must-revalidate, no-transform"
    );
    assert!(
        result.headers()[header::AGE]
            .to_str()
            .unwrap()
            .parse::<u64>()
            .unwrap()
            >= 3
    );
    let bytes = CacheStore::get(store.as_ref(), &key)
        .await
        .unwrap()
        .unwrap();
    let mut record: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    record["received_ms"] = serde_json::json!(1);
    CacheStore::put(
        store.as_ref(),
        &key,
        Arc::from(serde_json::to_vec(&record).unwrap()),
    )
    .await
    .unwrap();
    let result = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            response("replacement")
        })
        .await
        .unwrap();
    assert_eq!(body(result).await, b"replacement");
}

#[tokio::test]
async fn only_if_cached_never_executes_origin_and_oversized_response_passes_through() {
    let (cache, store) = setup(HttpCacheScope::Public).await;
    let headers = fields(&[("cache-control", "only-if-cached")]);
    let key = public_key(&cache, &headers);
    let miss = cache
        .respond(&key, &Method::GET, &headers, &budget(), async {
            panic!("only-if-cached never calls origin")
        })
        .await
        .unwrap();
    assert_eq!(miss.status(), StatusCode::GATEWAY_TIMEOUT);
    assert_eq!(miss.headers()[header::CACHE_CONTROL], "no-store");
    let mut policy = HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30));
    policy.max_body_bytes = 4;
    let cache = HttpCache::new(store.clone(), policy).unwrap();
    let plain = HeaderMap::new();
    let key = public_key(&cache, &plain);
    let response = cache
        .respond(&key, &Method::GET, &plain, &budget(), async {
            response("complete response")
        })
        .await
        .unwrap();
    assert_eq!(body(response).await, b"complete response");
    assert!(CacheStore::get(store.as_ref(), &key)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn same_instance_singleflight_and_invalidation_are_ordered() {
    let (cache, store) = setup(HttpCacheScope::Public).await;
    let cache = Arc::new(cache);
    let headers = HeaderMap::new();
    let key = public_key(&cache, &headers);
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let calls = Arc::new(AtomicUsize::new(0));
    let mut tasks = Vec::new();
    for _ in 0..8 {
        let (cache, key, entered, release, calls) = (
            cache.clone(),
            key.clone(),
            entered.clone(),
            release.clone(),
            calls.clone(),
        );
        tasks.push(tokio::spawn(async move {
            cache
                .respond(&key, &Method::GET, &HeaderMap::new(), &budget(), async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    entered.notify_one();
                    let permit = release.acquire().await.unwrap();
                    permit.forget();
                    response("coalesced")
                })
                .await
                .unwrap()
        }));
    }
    entered.notified().await;
    release.add_permits(1);
    for task in tasks {
        assert_eq!(body(task.await.unwrap()).await, b"coalesced");
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    cache.invalidate(&key, &budget()).await.unwrap();

    let reload = {
        let (cache, key, entered, release) =
            (cache.clone(), key.clone(), entered.clone(), release.clone());
        tokio::spawn(async move {
            cache
                .respond(&key, &Method::GET, &HeaderMap::new(), &budget(), async {
                    entered.notify_one();
                    let permit = release.acquire().await.unwrap();
                    permit.forget();
                    response("racing load")
                })
                .await
                .unwrap()
        })
    };
    entered.notified().await;
    let invalidate = {
        let (cache, key) = (cache.clone(), key.clone());
        tokio::spawn(async move { cache.invalidate(&key, &budget()).await })
    };
    release.add_permits(1);
    reload.await.unwrap();
    invalidate.await.unwrap().unwrap();
    assert!(CacheStore::get(store.as_ref(), &key)
        .await
        .unwrap()
        .is_none());
}

#[tokio::test]
async fn bounded_admission_and_cancelled_context_do_not_run_origin() {
    let (_, store) = setup(HttpCacheScope::Public).await;
    let mut policy = HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30));
    policy.max_inflight = 1;
    let cache = Arc::new(HttpCache::new(store, policy).unwrap());
    let entered = Arc::new(Notify::new());
    let release = Arc::new(Semaphore::new(0));
    let first = {
        let (cache, entered, release) = (cache.clone(), entered.clone(), release.clone());
        tokio::spawn(async move {
            cache
                .respond(
                    &ScopedKey::public("http:v1", "one").unwrap(),
                    &Method::GET,
                    &HeaderMap::new(),
                    &budget(),
                    async {
                        entered.notify_one();
                        let permit = release.acquire().await.unwrap();
                        permit.forget();
                        response("first")
                    },
                )
                .await
                .unwrap()
        })
    };
    entered.notified().await;
    let rejected = cache
        .respond(
            &ScopedKey::public("http:v1", "two").unwrap(),
            &Method::GET,
            &HeaderMap::new(),
            &budget(),
            async { panic!("capacity failure must not call origin") },
        )
        .await;
    assert!(matches!(rejected, Err(CacheError::Capacity)));
    release.add_permits(1);
    first.await.unwrap();
    let cancelled = RequestCancellation::new();
    cancelled.cancel();
    let context = OperationBudget::new(Instant::now() + Duration::from_secs(5), cancelled);
    let result = cache
        .respond(
            &ScopedKey::public("http:v1", "one").unwrap(),
            &Method::GET,
            &HeaderMap::new(),
            &context,
            async { panic!("cancelled cache hit must be rejected") },
        )
        .await;
    assert!(matches!(result, Err(CacheError::Budget(_))));
}

struct FailingStore {
    inner: Arc<MemoryCache>,
    fail_read: bool,
    fail_write: bool,
}

#[async_trait]
impl CacheStore for FailingStore {
    fn ttl(&self) -> Duration {
        CacheStore::ttl(self.inner.as_ref())
    }
    async fn get(&self, key: &ScopedKey) -> Result<Option<CacheValue>, CacheError> {
        if self.fail_read {
            Err(CacheError::Unavailable)
        } else {
            CacheStore::get(self.inner.as_ref(), key).await
        }
    }
    async fn put(&self, key: &ScopedKey, value: CacheValue) -> Result<(), CacheError> {
        if self.fail_write {
            Err(CacheError::Unavailable)
        } else {
            CacheStore::put(self.inner.as_ref(), key, value).await
        }
    }
    async fn invalidate(&self, _: &ScopedKey) -> Result<(), CacheError> {
        Err(CacheError::Unavailable)
    }
}

#[tokio::test]
async fn explicit_backend_failure_policy_never_reexecutes_origin_or_mutation() {
    let (_, store) = setup(HttpCacheScope::Public).await;
    let key = ScopedKey::public("http:v1", "failure").unwrap();
    let headers = HeaderMap::new();
    for failure_policy in [FailurePolicy::Strict, FailurePolicy::BypassUnavailable] {
        for (fail_read, fail_write) in [(true, false), (false, true)] {
            let mut policy = HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30));
            policy.failure_policy = failure_policy;
            let cache = HttpCache::new(
                Arc::new(FailingStore {
                    inner: store.clone(),
                    fail_read,
                    fail_write,
                }),
                policy,
            )
            .unwrap();
            let calls = AtomicUsize::new(0);
            let result = cache
                .respond(&key, &Method::GET, &headers, &budget(), async {
                    calls.fetch_add(1, Ordering::SeqCst);
                    response("origin once")
                })
                .await;
            if failure_policy == FailurePolicy::Strict {
                assert!(matches!(result, Err(CacheError::Unavailable)));
                assert_eq!(calls.load(Ordering::SeqCst), usize::from(!fail_read));
            } else {
                assert_eq!(body(result.unwrap()).await, b"origin once");
                assert_eq!(calls.load(Ordering::SeqCst), 1);
            }
            assert!(matches!(
                cache.invalidate(&key, &budget()).await,
                Err(CacheError::Unavailable)
            ));
        }
    }
}

#[tokio::test]
async fn invalid_policy_and_malformed_records_fail_closed() {
    let (_, store) = setup(HttpCacheScope::Public).await;
    assert!(HttpCache::new(
        store.clone(),
        HttpCachePolicy::new(HttpCacheScope::Public, Duration::ZERO)
    )
    .is_err());
    assert!(HttpCache::new(
        store.clone(),
        HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(61))
    )
    .is_err());
    let mut policy = HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30));
    policy.vary = vec![header::AUTHORIZATION];
    assert!(HttpCache::new(store.clone(), policy).is_err());
    let mut policy = HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30));
    policy.vary = vec![apikit_rs::axum::http::HeaderName::from_static("*")];
    assert!(HttpCache::new(store.clone(), policy).is_err());
    let cache = HttpCache::new(
        store.clone(),
        HttpCachePolicy::new(HttpCacheScope::Public, Duration::from_secs(30)),
    )
    .unwrap();
    let key = public_key(&cache, &HeaderMap::new());
    CacheStore::put(store.as_ref(), &key, Arc::from(&b"untrusted record"[..]))
        .await
        .unwrap();
    let result = cache
        .respond(&key, &Method::GET, &HeaderMap::new(), &budget(), async {
            panic!("malformed cache data is not authorization to bypass")
        })
        .await;
    assert!(matches!(result, Err(CacheError::Load)));
}
