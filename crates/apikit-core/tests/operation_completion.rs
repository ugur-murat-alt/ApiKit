use apikit_core::{CancellationToken, OperationContext, OperationError};
use std::{
    cell::Cell,
    future::{poll_fn, Future},
    marker::PhantomPinned,
    pin::Pin,
    sync::{
        atomic::{AtomicUsize, Ordering},
        Arc,
    },
    task::{Context, Poll},
    time::Duration,
};
use tokio::time::Instant;

struct DropCount(Arc<AtomicUsize>);

impl Drop for DropCount {
    fn drop(&mut self) {
        self.0.fetch_add(1, Ordering::SeqCst);
    }
}

#[test]
fn operation_output_does_not_constrain_send_or_sync_of_its_future() {
    fn assert_send(_: impl Send) {}
    fn assert_sync(_: impl Sync) {}

    let context = OperationContext::new(
        Instant::now() + Duration::from_secs(30),
        CancellationToken::new(),
    );
    assert_send(context.run(async { std::rc::Rc::new(()) }));
    assert_sync(context.run(async { Cell::new(()) }));
    assert_send(context.run(async {
        tokio::task::yield_now().await;
        std::rc::Rc::new(())
    }));
    assert_sync(context.run(async {
        tokio::task::yield_now().await;
        Cell::new(())
    }));
}

#[tokio::test]
async fn invalid_budget_never_polls_even_an_immediately_ready_operation() {
    for cancelled in [false, true] {
        let token = CancellationToken::new();
        let deadline = if cancelled {
            token.cancel();
            Instant::now() + Duration::from_secs(30)
        } else {
            Instant::now()
        };
        let context = OperationContext::new(deadline, token);
        let polls = Cell::new(0);
        let drops = Arc::new(AtomicUsize::new(0));
        let owned = DropCount(drops.clone());
        let operation = async {
            let _owned = owned;
            polls.set(polls.get() + 1);
            7
        };
        assert_eq!(
            context.run(operation).await,
            Err(if cancelled {
                OperationError::Cancelled
            } else {
                OperationError::Deadline
            })
        );
        assert_eq!(polls.get(), 0);
        assert_eq!(drops.load(Ordering::SeqCst), 1);
    }
}

#[tokio::test]
async fn synchronous_cancellation_rejects_and_drops_the_ready_result_once() {
    let token = CancellationToken::new();
    let context = OperationContext::new(Instant::now() + Duration::from_secs(30), token.clone());
    let drops = Arc::new(AtomicUsize::new(0));
    let result = context
        .run(async {
            token.cancel();
            DropCount(drops.clone())
        })
        .await;
    assert!(matches!(result, Err(OperationError::Cancelled)));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn synchronous_work_cannot_return_a_result_after_the_original_deadline() {
    let context = OperationContext::new(
        Instant::now() + Duration::from_millis(5),
        CancellationToken::new(),
    );
    let drops = Arc::new(AtomicUsize::new(0));
    let result = context
        .run(async {
            // Deliberately non-yielding work: timeout cannot preempt it, but
            // the completion check must reject and release its late result.
            std::thread::sleep(Duration::from_millis(20));
            DropCount(drops.clone())
        })
        .await;
    assert!(matches!(result, Err(OperationError::Deadline)));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

struct PinnedOperation {
    address: Cell<Option<*const Self>>,
    polls: Cell<usize>,
    drops: Arc<AtomicUsize>,
    _pinned: PhantomPinned,
}

impl Future for PinnedOperation {
    type Output = usize;

    fn poll(self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = self.as_ref().get_ref();
        let address = std::ptr::from_ref(this);
        if let Some(first) = this.address.get() {
            assert_eq!(first, address, "a pending operation must stay pinned");
        } else {
            this.address.set(Some(address));
        }
        let polls = this.polls.get() + 1;
        this.polls.set(polls);
        if polls == 1 {
            cx.waker().wake_by_ref();
            Poll::Pending
        } else {
            Poll::Ready(29)
        }
    }
}

impl Drop for PinnedOperation {
    fn drop(&mut self) {
        self.drops.fetch_add(1, Ordering::SeqCst);
    }
}

#[tokio::test]
async fn pending_operation_keeps_its_original_pin_state_and_drop_owner() {
    let context = OperationContext::new(
        Instant::now() + Duration::from_secs(30),
        CancellationToken::new(),
    );
    let drops = Arc::new(AtomicUsize::new(0));
    let operation = PinnedOperation {
        address: Cell::new(None),
        polls: Cell::new(0),
        drops: drops.clone(),
        _pinned: PhantomPinned,
    };
    assert_eq!(context.run(operation).await, Ok(29));
    assert_eq!(drops.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn pending_operation_can_wake_from_an_external_owner() {
    let context = OperationContext::new(
        Instant::now() + Duration::from_secs(30),
        CancellationToken::new(),
    );
    let (sender, receiver) = tokio::sync::oneshot::channel();
    let operation = context.run(async { receiver.await.unwrap() });
    tokio::pin!(operation);
    assert!(futures_util::poll!(&mut operation).is_pending());
    sender.send(41).unwrap();
    assert_eq!(operation.await, Ok(41));
}

#[tokio::test(start_paused = true)]
async fn pending_operation_retains_original_deadline_and_cancellation_priority() {
    let token = CancellationToken::new();
    let deadline = Instant::now() + Duration::from_secs(5);
    let context = OperationContext::new(deadline, token.clone());
    let drops = Arc::new(AtomicUsize::new(0));
    let owned = DropCount(drops.clone());
    let operation = context.run(async {
        let _owned = owned;
        std::future::pending::<()>().await
    });
    tokio::pin!(operation);
    assert!(futures_util::poll!(&mut operation).is_pending());
    tokio::time::advance(Duration::from_secs(5)).await;
    token.cancel();
    assert_eq!(operation.await, Err(OperationError::Cancelled));
    assert_eq!(drops.load(Ordering::SeqCst), 1);

    let deadline = Instant::now() + Duration::from_secs(3);
    let context = OperationContext::new(deadline, CancellationToken::new());
    assert_eq!(
        context.run(std::future::pending::<()>()).await,
        Err(OperationError::Deadline)
    );
    assert_eq!(Instant::now(), deadline);
}

#[tokio::test]
async fn cancellation_during_initial_pending_poll_is_not_repolled() {
    let token = CancellationToken::new();
    let context = OperationContext::new(Instant::now() + Duration::from_secs(30), token.clone());
    let polls = Cell::new(0);
    let operation = poll_fn(|_| {
        polls.set(polls.get() + 1);
        token.cancel();
        Poll::<()>::Pending
    });
    assert_eq!(context.run(operation).await, Err(OperationError::Cancelled));
    assert_eq!(polls.get(), 1);
}

#[tokio::test]
async fn ready_operations_respect_exhausted_cooperative_budget_and_recheck_on_resume() {
    tokio::spawn(async {
        let token = CancellationToken::new();
        let context =
            OperationContext::new(Instant::now() + Duration::from_secs(30), token.clone());
        while tokio::task::coop::has_budget_remaining() {
            tokio::task::consume_budget().await;
        }
        let polls = AtomicUsize::new(0);
        let operation = context.run(async {
            polls.fetch_add(1, Ordering::SeqCst);
            17
        });
        tokio::pin!(operation);
        assert!(futures_util::poll!(&mut operation).is_pending());
        assert_eq!(polls.load(Ordering::SeqCst), 0);
        token.cancel();
        assert_eq!(operation.await, Err(OperationError::Cancelled));
        assert_eq!(polls.load(Ordering::SeqCst), 0);
    })
    .await
    .unwrap();
}
