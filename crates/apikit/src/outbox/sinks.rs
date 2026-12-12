//! Delivery evidence adapters. Volatile queue admission is never acknowledged.

use super::{Acknowledgement, DeliveryOutcome, OutboxDelivery, OutboxRecord};
use crate::events::{EventError, LocalEventBus};
use apikit_core::OperationContext;
use async_trait::async_trait;

/// Waits for every matching local handler to finish. Built-in recovery supports
/// system envelopes only: serialized actor/tenant attribution cannot recreate
/// an authenticated publisher. Applications needing authorization on recovery
/// must supply their own trusted delivery adapter and revalidate authority.
#[derive(Clone)]
pub struct LocalEventDelivery {
    bus: LocalEventBus,
}

impl LocalEventDelivery {
    pub fn new(bus: LocalEventBus) -> Self {
        Self { bus }
    }
}

#[async_trait]
impl OutboxDelivery for LocalEventDelivery {
    async fn deliver(&self, context: &OperationContext, record: &OutboxRecord) -> DeliveryOutcome {
        let event = record.event();
        if event.actor().is_some() || event.tenant().is_some() {
            return DeliveryOutcome::Rejected;
        }
        match self
            .bus
            .publish_message_and_wait(context, event.clone())
            .await
        {
            Ok(_) => DeliveryOutcome::Acknowledged(Acknowledgement::HandlerCompleted),
            Err(EventError::Capacity | EventError::Closed | EventError::NotStarted) => {
                DeliveryOutcome::Retryable
            }
            Err(
                EventError::NoSubscribers
                | EventError::Unauthorized
                | EventError::InvalidEnvelope
                | EventError::ContractMismatch
                | EventError::TooLarge
                | EventError::InvalidConfiguration,
            ) => DeliveryOutcome::Rejected,
            // Some handlers may already have committed effects. Callback
            // failure, waiter cancellation and lost completion are uncertain.
            Err(_) => DeliveryOutcome::Unknown,
        }
    }
}

/// Awaited Standard Webhooks transport over the existing managed HTTP client.
/// Acknowledgement means observed receiver HTTP 2xx, not its database commit.
/// The stable event ID and exact stored envelope bytes survive every restart.
#[cfg(feature = "webhooks")]
#[derive(Clone, Debug)]
pub struct WebhookOutboxDelivery {
    sender: crate::webhooks::WebhookSender,
}

#[cfg(feature = "webhooks")]
impl WebhookOutboxDelivery {
    pub fn new(sender: crate::webhooks::WebhookSender) -> Self {
        Self { sender }
    }
}

#[cfg(feature = "webhooks")]
#[async_trait]
impl OutboxDelivery for WebhookOutboxDelivery {
    async fn deliver(&self, context: &OperationContext, record: &OutboxRecord) -> DeliveryOutcome {
        use crate::webhooks::{DeliveryStatus, WebhookDelivery};
        let delivery =
            match WebhookDelivery::new(record.key().event_id(), record.event().as_bytes().to_vec())
            {
                Ok(delivery) => delivery,
                Err(_) => return DeliveryOutcome::Rejected,
            };
        let report = self.sender.send(&delivery, context).await;
        match report.status {
            DeliveryStatus::Delivered => {
                DeliveryOutcome::Acknowledged(Acknowledgement::RemoteAcknowledged)
            }
            DeliveryStatus::Unknown => DeliveryOutcome::Unknown,
            DeliveryStatus::NotSent => DeliveryOutcome::Retryable,
            DeliveryStatus::Rejected => {
                if report
                    .http_status
                    .is_some_and(|status| status == 408 || status == 429 || status >= 500)
                {
                    DeliveryOutcome::Retryable
                } else {
                    DeliveryOutcome::Rejected
                }
            }
        }
    }
}
