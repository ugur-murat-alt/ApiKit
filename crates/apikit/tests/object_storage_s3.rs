//! Real S3 service contracts. The owned fixture runner provisions the bucket.
#![cfg(feature = "object-storage-s3")]

use apikit_rs::{
    core::{
        identity::{AuthenticationMethod, IssuerId, Permission, PrincipalId, SubjectId, TenantId},
        secrets::{EnvironmentSecretProvider, SecretRef},
        CancellationToken, OperationContext, OperationError, ResourceGraph, ResourceSpec,
        RunningResources,
    },
    object_storage::{
        s3::{S3Config, S3Credentials, S3Resource},
        ByteStream, Bytes, ObjectStorage, PresignMethod, PresignOptions, StorageError,
        StoragePolicy, UploadOptions,
    },
    PrincipalContext,
};
use futures_util::{stream, StreamExt};
use std::{future::pending, net::IpAddr, sync::Arc, time::Duration};
use tokio::{sync::oneshot, time::Instant};

const MIB: usize = 1024 * 1024;
const CHUNK: usize = 32 * 1024;

/// The native fixture controller invokes these stages explicitly and requires
/// SIGKILL at the upload boundary. Running only this test is never a passing
/// crash-cleanup acceptance: the controller independently inspects S3 state.
#[tokio::test]
#[ignore = "requires the process-death controller in run-object-storage-tests.py"]
async fn real_s3_process_death_boundary() {
    let directory = std::path::PathBuf::from(
        std::env::var_os("APIKIT_S3_DEATH_CONTROL")
            .expect("the parent-owned S3 process-death controller is required"),
    );
    assert!(directory.is_absolute() && directory.is_dir());
    assert!(directory
        .file_name()
        .unwrap()
        .to_string_lossy()
        .starts_with("death-control-"));
    let mode = std::env::var("APIKIT_S3_DEATH_STAGE").unwrap();
    assert!(matches!(mode.as_str(), "upload" | "reopen" | "cleanup"));
    let mut limits = policy();
    if mode == "upload" {
        std::fs::write(directory.join("namespace"), &limits.namespace).unwrap();
    } else {
        limits.namespace = std::fs::read_to_string(directory.join("namespace")).unwrap();
        assert!(limits.namespace.starts_with("fixture-") && limits.namespace.len() == 40);
    }
    let (running, storage) = fixture(limits).await;
    let owner = principal("tenant-a");
    if mode == "upload" {
        storage
            .upload(
                &owner,
                "committed.bin",
                options(CHUNK),
                body(CHUNK),
                &context(),
            )
            .await
            .unwrap();
        let partial = Box::pin(body(10 * MIB + CHUNK).chain(stream::once(async move {
            // Bytes have passed through the native multipart writer. The parent
            // additionally waits for native mc to observe exactly one upload.
            std::fs::write(directory.join("ready.tmp"), std::process::id().to_string()).unwrap();
            std::fs::rename(directory.join("ready.tmp"), directory.join("ready")).unwrap();
            pending::<Result<Bytes, StorageError>>().await
        })));
        let result = storage
            .upload(
                &owner,
                "abandoned.bin",
                options(11 * MIB),
                partial,
                &context(),
            )
            .await;
        panic!("the controller must kill the process before upload completion: {result:?}");
    }
    // A newly constructed journal cannot find the old process's provider ID.
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.cleanup_pending(&context()).await.unwrap(), 0);
    let mut saved = storage
        .download(&owner, "committed.bin", &context())
        .await
        .unwrap();
    let mut length = 0;
    while let Some(chunk) = saved.body.next().await {
        let chunk = chunk.unwrap();
        assert!(chunk.iter().all(|byte| *byte == b's'));
        length += chunk.len();
    }
    drop(saved);
    assert_eq!(length, CHUNK);
    if mode == "cleanup" {
        storage
            .delete(&owner, "committed.bin", &context())
            .await
            .unwrap();
    }
    assert!(running.shutdown().await.is_empty());
}

fn context() -> OperationContext {
    OperationContext::new(
        Instant::now() + Duration::from_secs(20),
        CancellationToken::new(),
    )
}

fn principal(tenant: &str) -> PrincipalContext {
    PrincipalContext::from_verified(
        PrincipalId::new(
            IssuerId::new("isolated-storage-fixture").unwrap(),
            SubjectId::new("verified-fixture-user").unwrap(),
        ),
        Some(TenantId::new(tenant).unwrap()),
        [],
        [
            "objects:read",
            "objects:write",
            "objects:delete",
            "objects:share",
        ]
        .into_iter()
        .map(|name| Permission::new(name).unwrap()),
        AuthenticationMethod::Custom,
        None,
    )
    .unwrap()
}

fn policy() -> StoragePolicy {
    let mut policy = StoragePolicy::default();
    policy.namespace = format!("fixture-{}", uuid::Uuid::new_v4().simple());
    policy.max_object_bytes = 16 * MIB as u64;
    policy.max_upload_bytes = policy.max_object_bytes;
    policy.max_download_bytes = policy.max_object_bytes;
    policy.max_in_flight = 2;
    policy.max_buffer_bytes = 16 * MIB;
    policy.max_chunk_bytes = 64 * 1024;
    policy.max_list_entries = 2;
    policy.timeout = Duration::from_secs(20);
    policy.max_presign_ttl = Duration::from_secs(60);
    policy
}

async fn fixture(policy: StoragePolicy) -> (RunningResources, Arc<ObjectStorage>) {
    assert_eq!(
        std::env::var("APIKIT_OBJECT_TEST")
            .expect("run scripts/run-object-storage-tests.py --allow-write"),
        "1",
        "explicit isolated-service write opt-in is required"
    );
    let endpoint = std::env::var("APIKIT_S3_ENDPOINT").expect("isolated endpoint is required");
    let url = reqwest013::Url::parse(&endpoint).unwrap();
    assert_eq!(url.scheme(), "http");
    assert!(url
        .host_str()
        .and_then(|host| host.trim_matches(['[', ']']).parse::<IpAddr>().ok())
        .is_some_and(|address| address.is_loopback()));
    let bucket = std::env::var("APIKIT_S3_BUCKET").expect("owned temporary bucket is required");
    assert!(bucket.starts_with("apikit-test-"));
    let resource = S3Resource::new(
        S3Config::new(bucket, "us-east-1")
            .with_endpoint(endpoint)
            .allow_http_loopback_test(),
        S3Credentials::new(
            SecretRef::parse("env:APIKIT_S3_ACCESS_KEY").unwrap(),
            SecretRef::parse("env:APIKIT_S3_SECRET_KEY").unwrap(),
        ),
        Arc::new(EnvironmentSecretProvider),
        policy,
    );
    let mut graph = ResourceGraph::default();
    graph.add(ResourceSpec::new("files", resource));
    let running = graph.start().await.unwrap();
    let storage = running.registry().get::<ObjectStorage>("files").unwrap();
    (running, storage)
}

/// Lazy fixed-size chunks: the test never materializes the complete large file.
fn body(length: usize) -> ByteStream {
    Box::pin(stream::iter((0..length.div_ceil(CHUNK)).map(
        move |index| {
            let size = CHUNK.min(length - index * CHUNK);
            Ok(Bytes::from(vec![b's'; size]))
        },
    )))
}

fn options(length: usize) -> UploadOptions {
    UploadOptions {
        content_length: length as u64,
        content_type: Some("application/octet-stream".into()),
    }
}

#[tokio::test]
#[ignore = "requires the explicitly opted-in, disposable S3 service fixture runner"]
async fn real_s3_streaming_metadata_pagination_tenant_and_presigned_download() {
    let (running, storage) = fixture(policy()).await;
    let owner = principal("tenant-a");
    let other = principal("tenant-b");
    let length = 11 * MIB + 13;
    let receipt = storage
        .upload(
            &owner,
            "files/large.bin",
            options(length),
            body(length),
            &context(),
        )
        .await
        .unwrap();
    assert!(receipt.etag.is_some());
    let metadata = storage
        .metadata(&owner, "files/large.bin", &context())
        .await
        .unwrap();
    assert_eq!(metadata.key, "files/large.bin");
    assert_eq!(metadata.size, length as u64);
    assert_eq!(
        metadata.content_type.as_deref(),
        Some("application/octet-stream")
    );
    assert_eq!(metadata.etag, receipt.etag);
    assert!(metadata.last_modified.is_some());

    let mut download = storage
        .download(&owner, "files/large.bin", &context())
        .await
        .unwrap();
    let mut received = 0;
    while let Some(chunk) = download.body.next().await {
        let chunk = chunk.unwrap();
        assert!(chunk.len() <= 64 * 1024);
        assert!(chunk.iter().all(|byte| *byte == b's'));
        received += chunk.len();
    }
    assert_eq!(received, length);
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(storage.snapshot().downloaded_bytes, length as u64);

    assert_eq!(
        storage
            .metadata(&other, "files/large.bin", &context())
            .await
            .unwrap_err(),
        StorageError::NotFound
    );
    assert!(storage
        .list(&other, "files/", 1, None, &context())
        .await
        .unwrap()
        .objects
        .is_empty());
    // The same relative name is scoped to the verified tenant even for delete.
    storage
        .delete(&other, "files/large.bin", &context())
        .await
        .unwrap();
    assert_eq!(
        storage
            .metadata(&owner, "files/large.bin", &context())
            .await
            .unwrap()
            .size,
        length as u64
    );

    for key in ["files/a.bin", "files/z.bin"] {
        storage
            .upload(&owner, key, options(17), body(17), &context())
            .await
            .unwrap();
    }
    let mut keys = Vec::new();
    let mut cursor = None;
    loop {
        let page = storage
            .list(&owner, "files/", 1, cursor.as_ref(), &context())
            .await
            .unwrap();
        assert!(page.objects.len() <= 1);
        keys.extend(page.objects.into_iter().map(|object| object.key));
        cursor = page.next;
        if let Some(cursor) = &cursor {
            assert_eq!(
                storage
                    .list(&other, "files/", 1, Some(cursor), &context())
                    .await
                    .unwrap_err(),
                StorageError::Denied
            );
        } else {
            break;
        }
    }
    assert_eq!(keys, ["files/a.bin", "files/large.bin", "files/z.bin"]);

    let signed = storage
        .presign(
            &owner,
            "files/a.bin",
            PresignOptions {
                method: PresignMethod::Get,
                expires_in: Duration::from_secs(30),
            },
            &context(),
        )
        .await
        .unwrap();
    assert!(!format!("{signed:?}").contains("X-Amz"));
    let client = reqwest013::Client::builder()
        .no_proxy()
        .redirect(reqwest013::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .build()
        .unwrap();
    let mut request = client.get(signed.url());
    for (name, value) in signed.required_headers() {
        request = request.header(name, value);
    }
    let response = request.send().await.unwrap();
    assert!(response.status().is_success());
    // This capability test is deliberately a 17-byte object, not a whole-file collector.
    assert_eq!(
        response.bytes().await.unwrap(),
        Bytes::from_static(b"sssssssssssssssss")
    );
    assert_eq!(
        storage
            .presign(
                &owner,
                "files/upload.bin",
                PresignOptions {
                    method: PresignMethod::Put {
                        content_length: 17,
                        content_type: "application/octet-stream".into()
                    },
                    expires_in: Duration::from_secs(30),
                },
                &context(),
            )
            .await
            .unwrap_err(),
        StorageError::Unsupported
    );

    for key in keys {
        storage.delete(&owner, &key, &context()).await.unwrap();
    }
    assert!(storage
        .list(&owner, "", 2, None, &context())
        .await
        .unwrap()
        .objects
        .is_empty());
    assert!(running.shutdown().await.is_empty());
    assert_eq!(
        storage
            .metadata(&owner, "files/a.bin", &context())
            .await
            .unwrap_err(),
        StorageError::Closed
    );
}

#[tokio::test]
#[ignore = "requires the explicitly opted-in, disposable S3 service fixture runner"]
async fn real_s3_input_failure_cancellation_and_dropped_upload_cleanup() {
    let (running, storage) = fixture(policy()).await;
    let owner = principal("tenant-a");
    let partial =
        Box::pin(body(10 * MIB + CHUNK).chain(stream::once(async { Err(StorageError::Input) })));
    assert_eq!(
        storage
            .upload(
                &owner,
                "input-failed.bin",
                options(11 * MIB),
                partial,
                &context()
            )
            .await
            .unwrap_err(),
        StorageError::Input
    );
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(
        storage
            .metadata(&owner, "input-failed.bin", &context())
            .await
            .unwrap_err(),
        StorageError::NotFound
    );

    let cancelled = CancellationToken::new();
    let operation =
        OperationContext::new(Instant::now() + Duration::from_secs(20), cancelled.clone());
    let (observed, waiting) = oneshot::channel();
    let partial = Box::pin(body(10 * MIB + CHUNK).chain(stream::once(async move {
        observed.send(()).unwrap();
        pending::<Result<Bytes, StorageError>>().await
    })));
    let task_storage = storage.clone();
    let task_owner = owner.clone();
    let task = tokio::spawn(async move {
        task_storage
            .upload(
                &task_owner,
                "cancelled.bin",
                options(11 * MIB),
                partial,
                &operation,
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    cancelled.cancel();
    assert_eq!(
        task.await.unwrap().unwrap_err(),
        StorageError::Operation(OperationError::Cancelled)
    );
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(
        storage
            .metadata(&owner, "cancelled.bin", &context())
            .await
            .unwrap_err(),
        StorageError::NotFound
    );

    let (observed, waiting) = oneshot::channel();
    let partial = Box::pin(body(10 * MIB + CHUNK).chain(stream::once(async move {
        observed.send(()).unwrap();
        pending::<Result<Bytes, StorageError>>().await
    })));
    let task_storage = storage.clone();
    let task_owner = owner.clone();
    let task = tokio::spawn(async move {
        task_storage
            .upload(
                &task_owner,
                "abandoned.bin",
                options(11 * MIB),
                partial,
                &context(),
            )
            .await
    });
    tokio::time::timeout(Duration::from_secs(10), waiting)
        .await
        .unwrap()
        .unwrap();
    task.abort();
    assert!(task.await.unwrap_err().is_cancelled());
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(storage.snapshot().pending_multipart_uploads, 1);
    assert_eq!(storage.snapshot().unknown_multipart_outcomes, 0);
    // Resource Lifecycle owns recovery of the known ID left by a dropped caller.
    assert!(running.shutdown().await.is_empty());
    assert_eq!(storage.snapshot().pending_multipart_uploads, 0);
    assert_eq!(storage.snapshot().cleanup_failures, 0);
    // The runner independently checks the native server for incomplete uploads.
}

#[tokio::test]
#[ignore = "requires the explicitly opted-in, disposable S3 service fixture runner"]
async fn real_s3_zero_byte_put_and_download_drop_release_capacity() {
    let mut policy = policy();
    policy.max_in_flight = 1;
    let (running, storage) = fixture(policy).await;
    let owner = principal("tenant-a");
    storage
        .upload(&owner, "empty.bin", options(0), body(0), &context())
        .await
        .unwrap();
    assert_eq!(
        storage
            .metadata(&owner, "empty.bin", &context())
            .await
            .unwrap()
            .size,
        0
    );
    let mut empty = storage
        .download(&owner, "empty.bin", &context())
        .await
        .unwrap();
    while let Some(chunk) = empty.body.next().await {
        assert!(chunk.unwrap().is_empty());
    }
    assert_eq!(storage.snapshot().active_operations, 0);
    storage
        .upload(&owner, "small.bin", options(CHUNK), body(CHUNK), &context())
        .await
        .unwrap();
    let held = storage
        .download(&owner, "small.bin", &context())
        .await
        .unwrap();
    assert_eq!(storage.snapshot().active_operations, 1);
    assert!(storage.snapshot().reserved_buffer_bytes > 0);
    assert_eq!(
        storage
            .metadata(&owner, "small.bin", &context())
            .await
            .unwrap_err(),
        StorageError::Capacity
    );
    drop(held);
    assert_eq!(storage.snapshot().active_operations, 0);
    assert_eq!(storage.snapshot().reserved_buffer_bytes, 0);
    assert_eq!(
        storage
            .metadata(&owner, "small.bin", &context())
            .await
            .unwrap()
            .size,
        CHUNK as u64
    );
    for key in ["empty.bin", "small.bin"] {
        storage.delete(&owner, key, &context()).await.unwrap();
    }
    assert!(running.shutdown().await.is_empty());
}
