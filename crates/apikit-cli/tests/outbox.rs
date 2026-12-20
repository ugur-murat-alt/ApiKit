#![cfg(feature = "outbox")]

use apikit::prelude::*;
use apikit::{
    core::OperationContext,
    outbox::{
        ClaimRequest, DeliveryOutcome, Outbox, OutboxDelivery, OutboxError, OutboxKey, OutboxLease,
        OutboxPolicy, OutboxRecord, OutboxStatus, OutboxStore, Settlement,
    },
};
use apikit_rs_cli::run_from;
use async_trait::async_trait;
use std::sync::{
    atomic::{AtomicUsize, Ordering},
    Arc,
};
use std::time::Duration;

struct CountStarts(Arc<AtomicUsize>);

#[async_trait]
impl Resource for CountStarts {
    type Handle = ();

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        Ok(())
    }
}

fn app(starts: &Arc<AtomicUsize>) -> Api {
    Api::new("Outbox CLI contracts")
        .resource(ResourceSpec::new("owned", CountStarts(starts.clone())))
}

#[tokio::test]
async fn discovery_and_static_outbox_listing_do_not_start_resources() {
    let starts = Arc::new(AtomicUsize::new(0));
    for command in [
        vec!["app", "outbox", "list", "--json"],
        vec!["app", "discover", "--json"],
        vec!["app", "check", "--json"],
    ] {
        assert_eq!(run_from(app(&starts), command).await, 0);
    }
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn absent_outbox_and_invalid_status_bounds_are_rejected_before_startup() {
    let starts = Arc::new(AtomicUsize::new(0));
    for extra in [
        vec![],
        vec!["--limit", "0"],
        vec!["--limit", "257"],
        vec!["--timeout-ms", "0"],
        vec!["--timeout-ms", "60001"],
    ] {
        let mut command = vec!["app", "outbox", "status", "--json"];
        command.extend(extra);
        assert_eq!(run_from(app(&starts), command).await, 2);
    }
    assert_eq!(starts.load(Ordering::SeqCst), 0);
}

#[derive(Default)]
struct StoreCounts {
    starts: AtomicUsize,
    stops: AtomicUsize,
    reads: AtomicUsize,
    claims: AtomicUsize,
    deliveries: AtomicUsize,
}

struct InspectionStore {
    counts: Arc<StoreCounts>,
    fail_read: bool,
}

#[async_trait]
impl OutboxStore for InspectionStore {
    async fn claim(
        &self,
        _: &OperationContext,
        _: &ClaimRequest,
    ) -> Result<Vec<OutboxLease>, OutboxError> {
        self.counts.claims.fetch_add(1, Ordering::SeqCst);
        Ok(Vec::new())
    }

    async fn settle(
        &self,
        _: &OperationContext,
        _: &OutboxLease,
        _: DeliveryOutcome,
    ) -> Result<Settlement, OutboxError> {
        Err(OutboxError::LeaseLost)
    }

    async fn renew(
        &self,
        _: &OperationContext,
        _: &OutboxLease,
        _: Duration,
    ) -> Result<OutboxLease, OutboxError> {
        Err(OutboxError::LeaseLost)
    }

    async fn get(
        &self,
        _: &OperationContext,
        _: &OutboxKey,
    ) -> Result<Option<OutboxStatus>, OutboxError> {
        Ok(None)
    }

    async fn list(&self, _: &OperationContext, _: usize) -> Result<Vec<OutboxStatus>, OutboxError> {
        self.counts.reads.fetch_add(1, Ordering::SeqCst);
        if self.fail_read {
            Err(OutboxError::Storage)
        } else {
            Ok(Vec::new())
        }
    }
}

struct InspectionResource {
    counts: Arc<StoreCounts>,
    fail_read: bool,
    fail_stop: bool,
}

#[async_trait]
impl Resource for InspectionResource {
    type Handle = InspectionStore;

    async fn start(&self, _: &Registry) -> Result<Self::Handle, ResourceError> {
        self.counts.starts.fetch_add(1, Ordering::SeqCst);
        Ok(InspectionStore {
            counts: self.counts.clone(),
            fail_read: self.fail_read,
        })
    }

    async fn stop(&self, _: Arc<Self::Handle>) -> Result<(), ResourceError> {
        self.counts.stops.fetch_add(1, Ordering::SeqCst);
        if self.fail_stop {
            Err(ResourceError)
        } else {
            Ok(())
        }
    }

    async fn health(&self, _: Arc<Self::Handle>) -> Result<Option<()>, ResourceError> {
        Ok(Some(()))
    }
}

struct InspectionDelivery(Arc<StoreCounts>);

#[async_trait]
impl OutboxDelivery for InspectionDelivery {
    async fn deliver(&self, _: &OperationContext, _: &OutboxRecord) -> DeliveryOutcome {
        self.0.deliveries.fetch_add(1, Ordering::SeqCst);
        DeliveryOutcome::Unknown
    }
}

fn configured(counts: &Arc<StoreCounts>, fail_read: bool, fail_stop: bool) -> Api {
    const STORE: ResourceKey<InspectionStore> = ResourceKey::new("outbox-store");
    Api::new("Read-only outbox observation")
        .resource_key(
            &STORE,
            InspectionResource {
                counts: counts.clone(),
                fail_read,
                fail_stop,
            },
        )
        .outbox(
            Outbox::new(&STORE, OutboxPolicy::default())
                .destination("observed", Arc::new(InspectionDelivery(counts.clone())))
                .unwrap(),
        )
}

#[tokio::test]
async fn configured_static_inventory_status_and_doctor_never_claim_or_deliver() {
    let counts = Arc::new(StoreCounts::default());
    for command in [
        vec!["app", "outbox", "list", "--json"],
        vec!["app", "discover", "--json"],
        vec!["app", "check", "--json"],
    ] {
        assert_eq!(
            run_from(configured(&counts, false, false), command).await,
            0
        );
    }
    assert_eq!(counts.starts.load(Ordering::SeqCst), 0);
    assert_eq!(
        run_from(
            configured(&counts, false, false),
            ["app", "outbox", "status", "--limit", "1", "--json"],
        )
        .await,
        0
    );
    assert_eq!(
        run_from(
            configured(&counts, false, false),
            ["app", "doctor", "--json"]
        )
        .await,
        0
    );
    assert_eq!(counts.starts.load(Ordering::SeqCst), 2);
    assert_eq!(counts.stops.load(Ordering::SeqCst), 2);
    assert_eq!(counts.reads.load(Ordering::SeqCst), 1);
    assert_eq!(counts.claims.load(Ordering::SeqCst), 0);
    assert_eq!(counts.deliveries.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn failed_status_read_or_cleanup_stays_nonzero_and_always_stops_resources() {
    for (fail_read, fail_stop) in [(true, false), (false, true), (true, true)] {
        let counts = Arc::new(StoreCounts::default());
        assert_eq!(
            run_from(
                configured(&counts, fail_read, fail_stop),
                ["app", "outbox", "status", "--json"],
            )
            .await,
            3
        );
        assert_eq!(counts.starts.load(Ordering::SeqCst), 1);
        assert_eq!(counts.stops.load(Ordering::SeqCst), 1);
        assert_eq!(counts.reads.load(Ordering::SeqCst), 1);
        assert_eq!(counts.claims.load(Ordering::SeqCst), 0);
        assert_eq!(counts.deliveries.load(Ordering::SeqCst), 0);
    }
}
