# E2 authorized reference and native-client evidence

> Evidence location after the #47–#49 integration: raw files and large detail
> exports referenced here are retained at their original commit and in the
> [historical archive](../../../evidence/README.md). The restore helper returns the 605 archived
> members. Restore the complete original package, including its original
> Markdown/metadata, before running any historical `SHA256SUMS` command.

The completed [acceptance report](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/frozen/acceptance.json) records five passing
steps against the real reference application: configuration check, discovery,
in-process HTTP fixtures, native loopback CLI fixtures and an independent
Hyper/tokio-tungstenite client. Each executable's SHA-256 is included. These
are local working-tree observations rebuilt after the final ownership
correction and Rust source freeze; final-commit CI repeats the same script.

| Execution | Observed result | Raw report |
|---|---|---|
| In-process HTTP through the real router and middleware | 6 passed, no failures, skipped cases or runtime errors | [in-process.stdout.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/frozen/in-process.stdout.json) |
| CLI native loopback HTTP and binary WebSocket | 8 passed, no failures, skipped cases or runtime errors | [loopback.stdout.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/frozen/loopback.stdout.json) |
| Native Hyper HTTP/1.1 | 6 cases passed | [native-client.stdout.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/frozen/native-client.stdout.json) |
| Native Hyper HTTP/2 | 6 cases passed | [native-client.stdout.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/frozen/native-client.stdout.json) |
| Native tokio-tungstenite binary WebSocket | 4 scenario groups passed | [native-client.stdout.json](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/frozen/native-client.stdout.json) |

Known-length and unknown-length uploads must produce the complete byte count,
expected SHA-256 and the correct observed declaration. Downloads must match
the full expected sequence/digest and content-length behavior. The binary
client covers empty, short and maximum-size echo messages, Ping/Pong, a
three-record feed and acknowledgement, wrong-tenant closure and rejection of
text on the binary codec.

Authorization uses native `ApiKeyAuthenticator` and `EnvironmentSecretProvider`.
The runner generates two independent credentials only for its child processes.
Both authenticated identities hold the same permissions, but different verified
tenant identities. Missing credentials return 401. The other verified tenant
cannot access the primary tenant's resource even when it forges a tenant
header. Resource authorization is repeated for binary messages. The runner
checks that neither credential appears in retained output.

The upload example computes an incremental receipt with `persisted: false`;
it does not claim a storage commit. Every listener, connection driver and
application instance has an owned bounded shutdown path. The generated
download carries 64 KiB through 4 KiB chunks and an 8 KiB retained-byte buffer,
so successful delivery requires releasing consumed frames during collection.

## Real failed attempts retained

The first attempt selected realtime fixtures for in-process execution. The
existing CLI guard correctly rejected this with exit 2. Its original output
is retained in [initial-mode-failure](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/initial-mode-failure/acceptance.json).
The runner now selects only HTTP for that mode and uses `--local` for the full
suite; the mode guard was not weakened.

The second attempt exposed a real ownership composition error: the CLI's body
collector kept managed byte owners alive while trying to read a response
larger than the declared retained-byte buffer. The original CLI exit 3 and
runtime failures remain in
[managed-buffer-failure](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/managed-buffer-failure/acceptance.json). The collector
now copies a frame into its existing bounded result buffer and drops the source
frame before polling again. The fixture's total/chunk/buffer limits and digest
assertions were preserved; the passing retry exercises the same narrow buffer.
Both in-process and native regression tests cover this case.

The historical failed reports retain their original `running` step state with
a terminal top-level `failed` status and nonzero exit. The runner now finalizes
an interrupted/failed current step explicitly; historical output was not
rewritten. A bounded native `/usr/bin/false` subprocess control verifies that
the final reporter records a terminal failed step with exit 1; its report is
retained in [reporter-failure-control](https://github.com/ugur-murat-alt/ApiKit/blob/048c72eb772340e30ffacb13a93f8cd639ad15c4/docs/verification/e2/reference-client/reporter-failure-control/acceptance.json).
This negative reporter control is distinct from reference-client acceptance.
[SHA256SUMS](SHA256SUMS) covers all retained raw files.

## Reproduction and limits

```sh
cargo build --locked -p quickstart --features byte-streams \
  --example byte_streams --example byte_streams_client
python3 scripts/verify-byte-streams.py \
  --binary target/debug/examples/byte_streams \
  --client target/debug/examples/byte_streams_client \
  --output target/e2-byte-acceptance
```

The output directory must be fresh, so existing failure evidence is never
overwritten. Windows uses the corresponding `.exe` paths in CI. The runner
supplies temporary credential environment variables automatically. To run the
reference manually, provide `APIKIT_BYTE_KEY` and, for the complete negative
suite, `APIKIT_BYTE_OTHER_KEY` as independent secret values.

The native client binds only its own ephemeral loopback listener and does not
accept a remote test target. These observations do not establish deployment TLS,
browser CORS, proxy buffering, network-failure tolerance outside the retained
lifecycle tests or online revocation. The reports explicitly preserve
`online_revocation: false` and `tls_deployment_acceptance: false`.
