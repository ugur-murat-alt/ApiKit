# Security policy

The first public release is being prepared as **1.0.0-beta**; it is not a
stable or production-accepted release. No APIKit package has previously been
published. Only current main and actively reviewed changes receive security
fixes; there is no supported historical release/LTS line or response-time SLA.

## Reporting a vulnerability

Use the repository's **Security → Advisories → Report a vulnerability** private
reporting option when available. If that option is unavailable, request a
private reporting channel from the repository owner without publishing
credentials, exploit details, customer data or sensitive logs in a public issue.
This document does not assert that GitHub private reporting has been enabled.

Include the affected commit/version/features, impact, relevant source paths and
minimal sanitized evidence from an owned isolated environment. Do not test
third-party or production systems to demonstrate a report. Maintainers should
confirm scope, assess supported versions, prepare the fix and regression,
coordinate disclosure and record release/migration advice. Rotate credentials
through their existing provider if disclosure is suspected; do not copy them
into an issue or diagnostic attachment.

## Engineering policy and evidence

- [Security and operational boundaries](docs/SECURITY.md)
- [Threat model and reviewed surfaces](docs/THREAT-MODEL.md)
- [Dependency, license and MSRV gates](docs/SUPPLY-CHAIN.md)
- [Public API and release policy](docs/RELEASE-POLICY.md)
- [P0–P3 production acceptance and remaining blockers](docs/PRODUCTION-READINESS.md)
- [ADR 0018](docs/adr/0018-security-release-stability.md)
- [ADR 0031: production acceptance and failure evidence](docs/adr/0031-production-readiness.md)
- [Exact revision verification](VERIFICATION.md)

Passing source/dependency checks is not a production-security guarantee. Real
TLS/proxy/identity-provider, data isolation, persistence and operational
acceptance remain application/deployment gates documented above. Existing
MIT OR Apache-2.0 licensing is unchanged.
