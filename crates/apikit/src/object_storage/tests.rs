use super::*;
use crate::core::{
    identity::{AuthenticationMethod, IssuerId, Permission, PrincipalId, SubjectId, TenantId},
    metrics::Metrics,
    resilience::{DependencyPolicy, ResilienceError, RetryPolicy},
};
use std::sync::atomic::AtomicBool;

#[derive(Default)]
struct Fake {
    objects: Mutex<BTreeMap<String, (Bytes, Option<String>)>>,
    uploads: Mutex<BTreeMap<String, Vec<Bytes>>>,
    part_sizes: Mutex<Vec<usize>>,
    calls: AtomicUsize,
    heads: AtomicUsize,
    aborts: AtomicUsize,
    fail_abort: AtomicBool,
    fail_head: AtomicUsize,
    begin_cancellation: Mutex<Option<CancellationToken>>,
    part_block: AtomicBool,
    part_started: Notify,
    download_overflow: AtomicBool,
    foreign_listing: AtomicBool,
    cancelled_put: AtomicBool,
    invalid_put_receipt: AtomicBool,
    lost_completion: AtomicBool,
    abort_block: AtomicBool,
    abort_started: Notify,
}

#[async_trait]
impl ObjectStorageAdapter for Fake {
    async fn put(
        &self,
        key: &str,
        body: Bytes,
        options: &UploadOptions,
    ) -> Result<PutReceipt, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        lock(&self.objects).insert(key.into(), (body, options.content_type.clone()));
        if self.cancelled_put.load(Ordering::Relaxed) {
            return Err(StorageError::Unavailable);
        }
        if self.invalid_put_receipt.load(Ordering::Relaxed) {
            return Ok(PutReceipt {
                etag: Some("invalid\nreceipt".into()),
                ..PutReceipt::default()
            });
        }
        Ok(PutReceipt::default())
    }
    async fn get(&self, key: &str) -> Result<ObjectDownload, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let (bytes, content_type) = lock(&self.objects)
            .get(key)
            .cloned()
            .ok_or(StorageError::NotFound)?;
        let mut metadata = ObjectMetadata::new(key, bytes.len() as u64);
        metadata.content_type = content_type;
        if self.download_overflow.load(Ordering::Relaxed) {
            metadata.size = 0;
        }
        Ok(ObjectDownload {
            metadata,
            body: Box::pin(stream::iter([Ok(bytes)])),
        })
    }
    async fn head(&self, key: &str) -> Result<ObjectMetadata, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        self.heads.fetch_add(1, Ordering::Relaxed);
        if self
            .fail_head
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |v| v.checked_sub(1))
            .is_ok()
        {
            return Err(StorageError::Unavailable);
        }
        let objects = lock(&self.objects);
        let (bytes, content_type) = objects.get(key).ok_or(StorageError::NotFound)?;
        let mut metadata = ObjectMetadata::new(key, bytes.len() as u64);
        metadata.content_type = content_type.clone();
        Ok(metadata)
    }
    async fn list(
        &self,
        prefix: &str,
        limit: usize,
        cursor: Option<&str>,
    ) -> Result<AdapterPage, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        if self.foreign_listing.load(Ordering::Relaxed) {
            return Ok(AdapterPage {
                objects: vec![ObjectMetadata::new("other/tenant/private", 1)],
                next: None,
            });
        }
        let mut objects = lock(&self.objects)
            .iter()
            .filter(|(key, _)| {
                key.starts_with(prefix) && cursor.is_none_or(|cursor| key.as_str() > cursor)
            })
            .map(|(key, (bytes, _))| ObjectMetadata::new(key, bytes.len() as u64))
            .take(limit + 1)
            .collect::<Vec<_>>();
        let next = if objects.len() > limit {
            objects.truncate(limit);
            Some(objects.last().unwrap().key.clone())
        } else {
            None
        };
        Ok(AdapterPage { objects, next })
    }
    async fn delete(&self, key: &str) -> Result<(), StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        lock(&self.objects).remove(key);
        Ok(())
    }
    async fn begin_multipart(&self, key: &str, _: &UploadOptions) -> Result<String, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        lock(&self.uploads).insert(key.into(), Vec::new());
        if let Some(cancellation) = lock(&self.begin_cancellation).take() {
            cancellation.cancel();
        }
        Ok(key.into())
    }
    async fn upload_part(
        &self,
        key: &str,
        _: &str,
        _: usize,
        bytes: Bytes,
    ) -> Result<String, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        lock(&self.part_sizes).push(bytes.len());
        if self.part_block.load(Ordering::Relaxed) {
            self.part_started.notify_one();
            std::future::pending::<()>().await;
        }
        lock(&self.uploads).get_mut(key).unwrap().push(bytes);
        Ok("part-receipt".into())
    }
    async fn complete_multipart(
        &self,
        key: &str,
        _: &str,
        _: Vec<String>,
    ) -> Result<PutReceipt, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        let bytes = lock(&self.uploads)
            .remove(key)
            .unwrap()
            .iter()
            .flat_map(|bytes| bytes.iter().copied())
            .collect::<Vec<_>>();
        lock(&self.objects).insert(key.into(), (Bytes::from(bytes), None));
        if self.lost_completion.load(Ordering::Relaxed) {
            // The remote commit happened, but the response did not arrive.
            return Err(StorageError::Unavailable);
        }
        Ok(PutReceipt::default())
    }
    async fn abort_multipart(&self, key: &str, _: &str) -> Result<(), StorageError> {
        self.aborts.fetch_add(1, Ordering::Relaxed);
        if self.abort_block.load(Ordering::Relaxed) {
            self.abort_started.notify_one();
            std::future::pending::<()>().await;
        }
        if self.fail_abort.load(Ordering::Relaxed) {
            return Err(StorageError::Unavailable);
        }
        lock(&self.uploads).remove(key);
        Ok(())
    }
    async fn presign(
        &self,
        key: &str,
        options: &PresignOptions,
    ) -> Result<PresignedRequest, StorageError> {
        self.calls.fetch_add(1, Ordering::Relaxed);
        Ok(PresignedRequest::new(
            format!("https://storage.invalid/{key}?credential=SECRET"),
            options.method.clone(),
            BTreeMap::new(),
            SystemTime::now() + options.expires_in,
        ))
    }
}

fn principal(
    tenant: Option<&str>,
    permissions: &[&str],
    expiry: Option<SystemTime>,
) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("test").unwrap(),
            SubjectId::new("subject").unwrap(),
        ),
        tenant.map(|tenant| TenantId::new(tenant).unwrap()),
        [],
        permissions
            .iter()
            .map(|permission| Permission::new(*permission).unwrap()),
        AuthenticationMethod::Custom,
        expiry,
    )
    .unwrap()
}

fn user(tenant: &str) -> PrincipalContext {
    principal(
        Some(tenant),
        &[
            "objects:read",
            "objects:write",
            "objects:delete",
            "objects:share",
        ],
        None,
    )
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(10),
        CancellationToken::new(),
    )
}
fn options(size: u64) -> UploadOptions {
    UploadOptions {
        content_length: size,
        content_type: Some("application/octet-stream".into()),
    }
}
fn body(size: usize) -> ByteStream {
    Box::pin(stream::unfold(size, |remaining| async move {
        if remaining == 0 {
            None
        } else {
            let size = remaining.min(64 * 1024);
            Some((Ok(Bytes::from(vec![7; size])), remaining - size))
        }
    }))
}
fn fixture(policy: StoragePolicy) -> (ObjectStorage, Arc<Fake>) {
    let adapter = Arc::new(Fake::default());
    (
        ObjectStorage::new(adapter.clone(), policy).unwrap(),
        adapter,
    )
}

#[test]
fn keys_reject_ambiguous_or_cross_scope_paths() {
    for key in [
        "",
        "/root",
        "a/../b",
        "a/./b",
        "a//b",
        "file/",
        "%2e%2e",
        "a\\b",
        "a?query",
        "a#fragment",
        "a\n",
        "şifre",
    ] {
        assert_eq!(
            validate_key(key, false),
            Err(StorageError::InvalidKey),
            "{key:?}"
        );
    }
    for key in ["a", "reports/2026-12/file.pdf", "a..b", "_file"] {
        assert!(validate_key(key, false).is_ok());
    }
    for key in ["", "reports/", "reports/file"] {
        assert!(validate_key(key, true).is_ok());
    }
    for key in ["/", "a//", "../", "a/../"] {
        assert!(validate_key(key, true).is_err());
    }
}

#[tokio::test]
async fn authorization_and_invalid_input_fail_before_io() {
    let (storage, fake) = fixture(StoragePolicy::default());
    assert_eq!(
        storage
            .metadata(&principal(None, &["objects:read"], None), "a", &context())
            .await
            .unwrap_err(),
        StorageError::Denied
    );
    assert_eq!(
        storage
            .metadata(&principal(Some("a"), &[], None), "a", &context())
            .await
            .unwrap_err(),
        StorageError::Denied
    );
    assert_eq!(
        storage
            .metadata(
                &principal(
                    Some("a"),
                    &["objects:read"],
                    Some(SystemTime::now() - Duration::from_secs(1))
                ),
                "a",
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::Expired
    );
    assert_eq!(
        storage
            .metadata(&user("a"), "../b", &context())
            .await
            .unwrap_err(),
        StorageError::InvalidKey
    );
    assert_eq!(fake.calls.load(Ordering::Relaxed), 0);
}

#[tokio::test]
async fn tenants_are_isolated_for_upload_read_list_delete_and_cursors() {
    let (storage, fake) = fixture(StoragePolicy::default());
    for key in ["a", "b"] {
        storage
            .upload(&user("alpha"), key, options(3), body(3), &context())
            .await
            .unwrap();
    }
    storage
        .upload(&user("alpha-child"), "a", options(5), body(5), &context())
        .await
        .unwrap();
    assert_eq!(
        storage
            .metadata(&user("alpha"), "a", &context())
            .await
            .unwrap()
            .size,
        3
    );
    assert_eq!(
        storage
            .metadata(&user("alpha-child"), "a", &context())
            .await
            .unwrap()
            .size,
        5
    );
    assert_eq!(
        storage
            .metadata(&user("beta"), "a", &context())
            .await
            .unwrap_err(),
        StorageError::NotFound
    );
    let first = storage
        .list(&user("alpha"), "", 1, None, &context())
        .await
        .unwrap();
    assert_eq!(first.objects[0].key, "a");
    let cursor = first.next.unwrap();
    let second = storage
        .list(&user("alpha"), "", 1, Some(&cursor), &context())
        .await
        .unwrap();
    assert_eq!(second.objects[0].key, "b");
    assert!(second.next.is_none());
    assert_eq!(
        storage
            .list(&user("beta"), "", 1, Some(&cursor), &context())
            .await
            .unwrap_err(),
        StorageError::Denied
    );
    storage
        .delete(&user("alpha-child"), "a", &context())
        .await
        .unwrap();
    assert!(storage
        .metadata(&user("alpha"), "a", &context())
        .await
        .is_ok());
    fake.foreign_listing.store(true, Ordering::Relaxed);
    assert_eq!(
        storage
            .list(&user("alpha"), "", 1, None, &context())
            .await
            .unwrap_err(),
        StorageError::Integrity
    );
}

#[tokio::test]
async fn exact_length_and_chunk_bounds_prevent_partial_small_put() {
    let (storage, fake) = fixture(StoragePolicy {
        max_chunk_bytes: 4,
        ..StoragePolicy::default()
    });
    for (declared, actual) in [(4, 3), (2, 3)] {
        assert_eq!(
            storage
                .upload(
                    &user("a"),
                    "file",
                    options(declared),
                    body(actual),
                    &context()
                )
                .await
                .unwrap_err(),
            StorageError::LengthMismatch
        );
    }
    assert_eq!(
        storage
            .upload(&user("a"), "file", options(5), body(5), &context())
            .await
            .unwrap_err(),
        StorageError::ChunkTooLarge
    );
    assert!(lock(&fake.objects).is_empty());
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
}

#[tokio::test]
async fn multipart_assembles_only_fixed_sized_parts_and_releases_journal() {
    let policy = StoragePolicy::default();
    let size = policy.part_size + 17;
    let (storage, fake) = fixture(policy.clone());
    storage
        .upload(
            &user("a"),
            "large",
            options(size as u64),
            body(size),
            &context(),
        )
        .await
        .unwrap();
    assert_eq!(*lock(&fake.part_sizes), [policy.part_size, 17]);
    assert_eq!(
        storage
            .metadata(&user("a"), "large", &context())
            .await
            .unwrap()
            .size,
        size as u64
    );
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.snapshot().uploaded_bytes, size as u64);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
}

#[tokio::test]
async fn final_multipart_buffer_preserves_partial_chunks_and_checks_eof() {
    for tail in [0, 17] {
        let policy = StoragePolicy::default();
        let size = 2 * policy.part_size + tail;
        let (storage, fake) = fixture(policy.clone());
        // This size crosses part boundaries within an input chunk. Completion
        // must still consume EOF after the declared byte count has arrived.
        let input = stream::unfold(size, |remaining| async move {
            if remaining == 0 {
                None
            } else {
                let count = remaining.min(192 * 1024);
                Some((Ok(Bytes::from(vec![7; count])), remaining - count))
            }
        });
        storage
            .upload(
                &user("a"),
                "boundary",
                options(size as u64),
                Box::pin(input.chain(stream::iter([Ok(Bytes::new())]))),
                &context(),
            )
            .await
            .unwrap();
        let expected = if tail == 0 {
            vec![policy.part_size, policy.part_size]
        } else {
            vec![policy.part_size, policy.part_size, tail]
        };
        assert_eq!(*lock(&fake.part_sizes), expected);
        {
            let objects = lock(&fake.objects);
            let stored = &objects.values().next().unwrap().0;
            assert_eq!(stored.len(), size);
            assert!(stored.iter().all(|byte| *byte == 7));
        }
        assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
        assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);

        let (storage, fake) = fixture(policy);
        let extra = body(size).chain(stream::iter([Ok(Bytes::from_static(&[9]))]));
        assert_eq!(
            storage
                .upload(
                    &user("a"),
                    "too-long",
                    options(size as u64),
                    Box::pin(extra),
                    &context(),
                )
                .await
                .unwrap_err(),
            StorageError::LengthMismatch
        );
        assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
        assert!(lock(&fake.objects).is_empty());
        assert!(lock(&fake.uploads).is_empty());
        assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
        assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
        assert_eq!(storage.snapshot().uploaded_bytes, 0);
    }
}

#[tokio::test]
async fn dropped_tail_after_full_part_keeps_cleanup_credit_until_shutdown() {
    let policy = StoragePolicy::default();
    let part_size = policy.part_size;
    let size = part_size + 17;
    let (storage, fake) = fixture(policy);
    // The tail is supplied only after the complete first part was accepted
    // and the smaller replacement buffer was created. Block its native write
    // to exercise cancellation after the optimization, not at the first part.
    let tail = stream::once({
        let fake = fake.clone();
        async move {
            fake.part_block.store(true, Ordering::Relaxed);
            Ok(Bytes::from(vec![7; 17]))
        }
    });
    let input = Box::pin(body(part_size).chain(tail));
    let principal = user("a");
    let ctx = context();
    let mut upload = Box::pin(storage.upload(
        &principal,
        "abandoned-tail",
        options(size as u64),
        input,
        &ctx,
    ));
    tokio::select! {
        biased;
        result = &mut upload => panic!("unexpected completion: {result:?}"),
        _ = fake.part_started.notified() => {},
    }
    assert_eq!(*lock(&fake.part_sizes), [part_size, 17]);
    assert_eq!(fake.calls.load(Ordering::Relaxed), 3);
    {
        let uploads = lock(&fake.uploads);
        assert_eq!(uploads.len(), 1);
        let accepted_parts = uploads.values().next().unwrap();
        assert_eq!(accepted_parts.len(), 1);
        assert_eq!(accepted_parts[0].len(), part_size);
        assert!(accepted_parts[0].iter().all(|byte| *byte == 7));
    }
    let active = storage.snapshot();
    assert_eq!(active.active_operations, 1);
    assert_eq!(active.pending_multipart_uploads, 1);
    assert!(active.reserved_buffer_bytes >= 2 * part_size);

    drop(upload);
    let abandoned = storage.snapshot();
    assert_eq!(abandoned.active_operations, 0);
    assert_eq!(abandoned.pending_multipart_uploads, 1);
    assert_eq!(
        abandoned.reserved_buffer_bytes,
        active.reserved_buffer_bytes
    );
    assert_eq!(abandoned.uploaded_bytes, 0);
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 0);
    assert!(lock(&fake.objects).is_empty());

    storage.shutdown(&context()).await.unwrap();
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
    assert_eq!(fake.calls.load(Ordering::Relaxed), 3);
    assert!(lock(&fake.uploads).is_empty());
    assert!(lock(&fake.objects).is_empty());
    let stopped = storage.snapshot();
    assert_eq!(stopped.active_operations, 0);
    assert_eq!(stopped.pending_multipart_uploads, 0);
    assert_eq!(stopped.reserved_buffer_bytes, 0);
    assert_eq!(stopped.uploaded_bytes, 0);
}

#[tokio::test]
async fn initiation_cancellation_retains_id_before_postcheck_and_aborts() {
    let (storage, fake) = fixture(StoragePolicy::default());
    let cancellation = CancellationToken::new();
    *lock(&fake.begin_cancellation) = Some(cancellation.clone());
    let context = OperationContext::new(Instant::now() + Duration::from_secs(10), cancellation);
    let size = 5 * MIB + 1;
    assert_eq!(
        storage
            .upload(
                &user("a"),
                "large",
                options(size as u64),
                body(size),
                &context
            )
            .await
            .unwrap_err(),
        StorageError::Operation(OperationError::Cancelled)
    );
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
    assert!(lock(&fake.uploads).is_empty());
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.snapshot().unknown_multipart_outcomes, 0);
}

#[tokio::test]
async fn dropping_upload_retains_bounded_cleanup_for_shutdown() {
    let (storage, fake) = fixture(StoragePolicy::default());
    fake.part_block.store(true, Ordering::Relaxed);
    let size = 5 * MIB + 1;
    let principal = user("a");
    let ctx = context();
    let mut future =
        Box::pin(storage.upload(&principal, "large", options(size as u64), body(size), &ctx));
    tokio::select! {
        biased;
        result = &mut future => panic!("unexpected completion: {result:?}"),
        _ = fake.part_started.notified() => {},
    }
    drop(future);
    assert_eq!(storage.snapshot().pending_multipart_uploads, 1);
    assert_eq!(storage.snapshot().active_operations, 0);
    assert!(storage.snapshot().reserved_buffer_bytes >= 10 * MIB);
    storage.shutdown(&context()).await.unwrap();
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
    assert!(lock(&fake.uploads).is_empty());
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
    assert_eq!(storage.snapshot().uploaded_bytes, 0);
    assert_eq!(
        storage
            .metadata(&user("a"), "large", &context())
            .await
            .unwrap_err(),
        StorageError::Closed
    );
}

#[tokio::test]
async fn next_upload_reclaims_pending_native_memory_before_buffer_admission() {
    let policy = StoragePolicy {
        max_buffer_bytes: 10 * MIB
            + 256 * 1024
            + 2 * (MAX_TOKEN + 2 * std::mem::size_of::<String>()),
        ..StoragePolicy::default()
    };
    let (storage, fake) = fixture(policy.clone());
    fake.part_block.store(true, Ordering::Relaxed);
    let size = 5 * MIB + 1;
    let principal = user("a");
    let ctx = context();
    let mut future = Box::pin(storage.upload(
        &principal,
        "abandoned",
        options(size as u64),
        body(size),
        &ctx,
    ));
    tokio::select! {
        biased;
        result = &mut future => panic!("unexpected completion: {result:?}"),
        _ = fake.part_started.notified() => {},
    }
    drop(future);
    assert_eq!(
        storage.snapshot().reserved_buffer_bytes,
        policy.max_buffer_bytes
    );
    fake.part_block.store(false, Ordering::Relaxed);
    storage
        .upload(&principal, "next", options(3), body(3), &context())
        .await
        .unwrap();
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
}

#[tokio::test]
async fn failed_cleanup_keeps_evidence_and_bounds_future_multipart_admission() {
    let (storage, fake) = fixture(StoragePolicy {
        max_pending_uploads: 1,
        ..StoragePolicy::default()
    });
    fake.fail_abort.store(true, Ordering::Relaxed);
    let size = 5 * MIB + 1;
    assert_eq!(
        storage
            .upload(
                &user("a"),
                "broken",
                options(size as u64),
                Box::pin(stream::iter([Err(StorageError::Input)])),
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::Input
    );
    assert_eq!(storage.snapshot().pending_multipart_uploads, 1);
    assert_eq!(
        storage
            .upload(
                &user("a"),
                "other",
                options(size as u64),
                body(size),
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::Capacity
    );
    assert!(storage.snapshot().cleanup_failures >= 2);
    fake.fail_abort.store(false, Ordering::Relaxed);
    assert_eq!(storage.cleanup_pending(&context()).await.unwrap(), 1);
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
}

#[tokio::test]
async fn dropped_cleanup_retains_writer_and_memory_for_a_later_owner() {
    let (storage, fake) = fixture(StoragePolicy::default());
    fake.part_block.store(true, Ordering::Relaxed);
    let principal = user("a");
    let ctx = context();
    let size = 5 * MIB + 1;
    let mut upload = Box::pin(storage.upload(
        &principal,
        "abandoned",
        options(size as u64),
        body(size),
        &ctx,
    ));
    tokio::select! {
        biased;
        result = &mut upload => panic!("unexpected completion: {result:?}"),
        _ = fake.part_started.notified() => {},
    }
    drop(upload);
    let retained = storage.snapshot().reserved_buffer_bytes;
    assert!(retained >= 10 * MIB);

    fake.abort_block.store(true, Ordering::Relaxed);
    let cleanup_context = context();
    let mut cleanup = Box::pin(storage.cleanup_pending(&cleanup_context));
    tokio::select! {
        biased;
        result = &mut cleanup => panic!("unexpected cleanup: {result:?}"),
        _ = fake.abort_started.notified() => {},
    }
    // Another owner must not concurrently abort the same native writer.
    assert_eq!(storage.cleanup_pending(&context()).await.unwrap(), 0);
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
    drop(cleanup);
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(storage.snapshot().pending_multipart_uploads, 1);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, retained);

    fake.abort_block.store(false, Ordering::Relaxed);
    assert_eq!(storage.cleanup_pending(&context()).await.unwrap(), 1);
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 2);
    assert!(lock(&fake.uploads).is_empty());
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
    storage.shutdown(&context()).await.unwrap();
}

#[tokio::test]
async fn lost_multipart_completion_does_not_claim_rollback_or_retry_the_commit() {
    let (storage, fake) = fixture(StoragePolicy::default());
    fake.lost_completion.store(true, Ordering::Relaxed);
    let size = 5 * MIB + 1;
    assert_eq!(
        storage
            .upload(
                &user("a"),
                "committed",
                options(size as u64),
                body(size),
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::OutcomeUnknown
    );
    // One initiation, two parts and one completion; no replay after response loss.
    assert_eq!(fake.calls.load(Ordering::Relaxed), 4);
    assert_eq!(fake.aborts.load(Ordering::Relaxed), 1);
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
    assert_eq!(storage.snapshot().uploaded_bytes, 0);
    assert_eq!(
        storage
            .metadata(&user("a"), "committed", &context())
            .await
            .unwrap()
            .size,
        size as u64
    );
    // Abort cleans incomplete uploads; it cannot undo an already committed object.
    assert!(lock(&fake.uploads).is_empty());
    assert_eq!(lock(&fake.objects).len(), 1);
    storage.shutdown(&context()).await.unwrap();
}

#[tokio::test]
async fn invalid_small_put_receipt_preserves_the_unknown_committed_outcome() {
    let (storage, fake) = fixture(StoragePolicy::default());
    fake.invalid_put_receipt.store(true, Ordering::Relaxed);
    assert_eq!(
        storage
            .upload(&user("a"), "committed", options(3), body(3), &context())
            .await
            .unwrap_err(),
        StorageError::OutcomeUnknown
    );
    assert_eq!(fake.calls.load(Ordering::Relaxed), 1);
    assert_eq!(lock(&fake.objects).len(), 1);
    assert_eq!(storage.snapshot().uploaded_bytes, 0);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(
        storage
            .metadata(&user("a"), "committed", &context())
            .await
            .unwrap()
            .size,
        3
    );
    storage.shutdown(&context()).await.unwrap();
}

#[tokio::test]
async fn download_holds_capacity_until_eof_or_drop_and_counts_actual_bytes() {
    let metrics = Metrics::new(4).unwrap();
    let operation = metrics.operation(OperationKind::Outbound, "files").unwrap();
    let fake = Arc::new(Fake::default());
    let storage = ObjectStorage::new(
        fake,
        StoragePolicy {
            max_in_flight: 1,
            ..StoragePolicy::default()
        },
    )
    .unwrap()
    .with_metrics(operation.clone())
    .unwrap();
    storage
        .upload(&user("a"), "file", options(3), body(3), &context())
        .await
        .unwrap();
    let response = storage
        .download(&user("a"), "file", &context())
        .await
        .unwrap();
    assert_eq!(storage.snapshot().active_operations, 1);
    assert_eq!(operation.snapshot().active, 1);
    assert_eq!(
        storage
            .metadata(&user("a"), "file", &context())
            .await
            .unwrap_err(),
        StorageError::Capacity
    );
    drop(response);
    assert_eq!(storage.snapshot().active_operations, 0);
    let mut response = storage
        .download(&user("a"), "file", &context())
        .await
        .unwrap();
    assert_eq!(response.body.next().await.unwrap().unwrap().len(), 3);
    assert!(response.body.next().await.is_none());
    assert_eq!(storage.snapshot().downloaded_bytes, 3);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
    assert_eq!(operation.snapshot().active, 0);
}

#[tokio::test]
async fn overflow_download_fails_and_releases_permit_without_an_extra_poll() {
    let (storage, fake) = fixture(StoragePolicy::default());
    storage
        .upload(&user("a"), "file", options(3), body(3), &context())
        .await
        .unwrap();
    fake.download_overflow.store(true, Ordering::Relaxed);
    let mut response = storage
        .download(&user("a"), "file", &context())
        .await
        .unwrap();
    assert_eq!(
        response.body.next().await.unwrap().unwrap_err(),
        StorageError::LengthMismatch
    );
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(storage.snapshot().downloaded_bytes, 0);
}

#[tokio::test(start_paused = true)]
async fn retained_streams_make_shutdown_deadline_visible_and_can_be_released() {
    let (storage, _) = fixture(StoragePolicy::default());
    storage
        .upload(&user("a"), "file", options(3), body(3), &context())
        .await
        .unwrap();
    let mut response = storage
        .download(&user("a"), "file", &context())
        .await
        .unwrap();
    let result = storage
        .shutdown(&OperationContext::new(
            Instant::now() + Duration::from_secs(1),
            CancellationToken::new(),
        ))
        .await;
    assert_eq!(
        result,
        Err(StorageError::Operation(OperationError::Deadline))
    );
    assert_eq!(
        response.body.next().await.unwrap().unwrap_err(),
        StorageError::Closed
    );
    storage.shutdown(&context()).await.unwrap();
}

#[tokio::test]
async fn presigned_capabilities_require_share_permission_and_clip_identity_lifetime() {
    let (storage, _) = fixture(StoragePolicy::default());
    let opts = PresignOptions {
        method: PresignMethod::Get,
        expires_in: Duration::from_secs(900),
    };
    assert_eq!(
        storage
            .presign(
                &principal(Some("a"), &["objects:read"], None),
                "file",
                opts.clone(),
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::Denied
    );
    let expiry = SystemTime::now() + Duration::from_secs(10);
    let principal = principal(Some("a"), &["objects:read", "objects:share"], Some(expiry));
    let request = storage
        .presign(&principal, "file", opts, &context())
        .await
        .unwrap();
    assert!(request.expires_at() <= expiry);
    assert!(!format!("{request:?}").contains("SECRET"));
    let put = PresignOptions {
        method: PresignMethod::Put {
            content_length: 1,
            content_type: "text/plain".into(),
        },
        expires_in: Duration::from_secs(5),
    };
    // A custom adapter silently dropping the promised signed headers is rejected.
    assert_eq!(
        storage
            .presign(&user("a"), "file", put, &context())
            .await
            .unwrap_err(),
        StorageError::Integrity
    );
}

#[tokio::test]
async fn ambiguous_writes_are_never_retried_and_explicit_metadata_retry_is_bounded() {
    let fake = Arc::new(Fake::default());
    let manager = Arc::new(
        ResilienceManager::new(BTreeMap::from([(
            "storage".into(),
            DependencyPolicy {
                retry: RetryPolicy {
                    max_attempts: 2,
                    initial_backoff_ms: 1,
                    max_backoff_ms: 1,
                },
                ..Default::default()
            },
        )]))
        .unwrap(),
    );
    let storage = ObjectStorage::new(fake.clone(), StoragePolicy::default())
        .unwrap()
        .with_resilience(manager, "storage".into())
        .unwrap();
    fake.cancelled_put.store(true, Ordering::Relaxed);
    assert_eq!(
        storage
            .upload(&user("a"), "file", options(3), body(3), &context())
            .await
            .unwrap_err(),
        StorageError::OutcomeUnknown
    );
    assert_eq!(fake.calls.load(Ordering::Relaxed), 1);
    fake.fail_head.store(1, Ordering::Relaxed);
    assert_eq!(
        storage
            .metadata(&user("a"), "file", &context())
            .await
            .unwrap()
            .size,
        3
    );
    assert_eq!(fake.heads.load(Ordering::Relaxed), 2);
    assert_eq!(
        storage
            .metadata(&user("a"), "absent", &context())
            .await
            .unwrap_err(),
        StorageError::NotFound
    );
    assert_eq!(fake.heads.load(Ordering::Relaxed), 3);
    assert_ne!(
        StorageError::Resilience(ResilienceError::Capacity),
        StorageError::Capacity
    );
}

#[tokio::test]
async fn buffer_capacity_and_receipts_are_reserved_before_remote_initiation() {
    let policy = StoragePolicy {
        max_buffer_bytes: 5 * MIB + 256 * 1024,
        ..StoragePolicy::default()
    };
    let (storage, fake) = fixture(policy);
    let size = 5 * MIB + 1;
    assert_eq!(
        storage
            .upload(
                &user("a"),
                "large",
                options(size as u64),
                body(size),
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::Capacity
    );
    assert_eq!(fake.calls.load(Ordering::Relaxed), 0);
}
