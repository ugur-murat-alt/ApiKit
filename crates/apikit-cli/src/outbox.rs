//! Read-only outbox observation through the application's registered adapter.
//! Building an application does not activate durable delivery workers.
use crate::{emit, fail, fail_diagnostics};
use apikit::{
    core::{CancellationToken, OperationContext},
    discovery::Diagnostic,
    Api,
};
use clap::{Args, Subcommand};
use serde_json::json;
use std::time::Duration;

#[derive(Args, Debug)]
pub(crate) struct OutboxArgs {
    #[command(subcommand)]
    command: OutboxCommand,
}

#[derive(Subcommand, Debug)]
enum OutboxCommand {
    /// Inspect static configuration without starting resources or delivery.
    List {
        #[arg(long)]
        json: bool,
    },
    /// Read a bounded snapshot from the registered store without claiming work.
    Status {
        #[arg(long, default_value_t = 50)]
        limit: usize,
        #[arg(long, default_value_t = 5_000)]
        timeout_ms: u64,
        #[arg(long)]
        json: bool,
    },
}

pub(crate) async fn execute(api: Api, args: OutboxArgs) -> u8 {
    match args.command {
        OutboxCommand::List { json: machine } => {
            let document = match api.inventory() {
                Ok(document) => document,
                Err(error) => {
                    return fail_diagnostics(
                        machine,
                        "outbox.list",
                        "invalid application configuration",
                        1,
                        error.diagnostics(),
                    )
                }
            };
            emit(
                machine,
                "outbox.list",
                0,
                json!({
                    "outbox": document["outbox"],
                    "executed": false,
                    "runtime_started": false,
                    "delivery_started": false,
                }),
                "Static outbox configuration; no resources or delivery workers started. Use discover --json for the complete inventory.",
            )
        }
        OutboxCommand::Status {
            limit,
            timeout_ms,
            json: machine,
        } => status(api, limit, timeout_ms, machine).await,
    }
}

async fn status(api: Api, limit: usize, timeout_ms: u64, machine: bool) -> u8 {
    if !(1..=256).contains(&limit) || !(1..=60_000).contains(&timeout_ms) {
        return fail(
            machine,
            "outbox.status",
            "limit must be 1..=256 and timeout must be 1..=60000 ms",
            2,
        );
    }
    let inventory = match api.inventory() {
        Ok(inventory) => inventory,
        Err(error) => {
            return fail_diagnostics(
                machine,
                "outbox.status",
                "invalid application configuration",
                1,
                error.diagnostics(),
            )
        }
    };
    if inventory["outbox"].is_null() {
        return fail_diagnostics(
            machine,
            "outbox.status",
            "no outbox is registered in this application",
            2,
            vec![Diagnostic::new(
                "AK_OUTBOX_NOT_CONFIGURED",
                "The application has no registered outbox storage adapter.",
                "docs/OUTBOX.md",
                "Register Api::outbox with the application-owned storage resource; status never accepts an arbitrary database URL.",
            )],
        );
    }
    let running = match api.build().await {
        Ok(running) => running,
        Err(error) => {
            return fail_diagnostics(
                machine,
                "outbox.status",
                "application startup failed",
                3,
                error.diagnostics(),
            )
        }
    };
    let operation = OperationContext::new(
        tokio::time::Instant::now() + Duration::from_millis(timeout_ms),
        CancellationToken::new(),
    );
    let mut diagnostics = Vec::new();
    let mut snapshots = None;
    if let Some(outbox) = running.outbox() {
        match operation.run(outbox.status(&operation, limit)).await {
            Ok(Ok(status)) if status.len() <= limit => snapshots = Some(status),
            _ => diagnostics.push(Diagnostic::new(
                "AK_OUTBOX_STATUS_UNAVAILABLE",
                "Persisted outbox status could not be read within the observation budget.",
                "docs/OUTBOX.md",
                "Check storage availability, explicitly applied migrations and redacted resource diagnostics; no delivery was attempted by this command.",
            )),
        }
    } else {
        diagnostics.push(Diagnostic::new(
            "AK_OUTBOX_STATUS_UNAVAILABLE",
            "The registered outbox is unavailable after application startup.",
            "docs/OUTBOX.md",
            "Inspect the outbox resource registration and application startup diagnostics.",
        ));
    }
    let shutdown_error = running.shutdown().await.err();
    let shutdown_failed = shutdown_error.is_some();
    if let Some(error) = shutdown_error {
        diagnostics.extend(error.diagnostics());
    }
    let exit = if diagnostics.is_empty() { 0 } else { 3 };
    emit(
        machine,
        "outbox.status",
        exit,
        json!({
            "outbox_status": snapshots,
            "source": "registered_store",
            "live": true,
            "snapshot": true,
            "limit": limit,
            "complete_inventory": false,
            "delivery_started": false,
            "executed": false,
            "diagnostics": diagnostics,
            "shutdown_failed": shutdown_failed,
        }),
        if exit == 0 {
            "Read a bounded persisted outbox snapshot. Delivery workers were not activated; the snapshot can change after observation."
        } else {
            "Outbox observation or application cleanup failed; inspect --json for redacted diagnostics."
        },
    )
}
