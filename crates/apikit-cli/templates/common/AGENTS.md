# {{project_name}} application development

Use Rust **1.95.0 or newer**. APIKit is unpublished; `Cargo.toml` names the
application's local source checkout or immutable Git revision. Read the public
guides at that exact dependency revision, not documentation for a different
release. Domain rules and domain assertions belong to this application.

## Discover, change, verify

1. Run `apikit build --json` for the first build, commit the resulting
   `Cargo.lock`, and use `apikit build --locked --json` on later builds.
2. Reuse the successful build report's `executable` for commands until Rust
   source or dependencies change. Use `discover --section endpoints,tests --json`
   for local contracts, then `discover --section guides,features --json` to find
   the needed public guide and related feature choices. Omit `--section` for the
   full inventory; `--section schemas` includes its complete OpenAPI root.
3. Use `check --json`, `test --list --json` and `test --case ID --json` on that
   same executable. Discovery/check are static. `doctor --json` starts, probes
   and stops configured resources; it is not a replacement for business tests.
4. Add modules with `apikit add module NAME` and registered endpoints with
   `apikit generate endpoint NAME --module MODULE --method GET --route /path
   --access public`. Generated handlers return 501 until implemented. Keep the
   intended protected access on authenticated routes and install a real verifier.
5. Add positive, domain-failure and authorization assertions, then build and run
   the relevant cases. Do not treat HTTP status alone as business-rule proof.

The full inventory validates all contracts even when only selected sections are
returned. A missing section in a filtered result does not mean the capability is
absent. Guide feature lists contain related alternatives, not a set to enable
together. Optional features must be selected explicitly in `Cargo.toml` for
`apikit` and, when the chosen runner needs it, `apikit-cli`. Compilation never
installs credentials, resources, plugins, background workers or dispatchers.

## Public fixture builders

Use `RequestSpec::new(method, path).json_body(value)` and
`.header(name, HeaderSource::Env { env })` for requests. Sensitive headers require
a provider/environment reference. `TestFixture::new(id, request, status)` accepts
`.assert_json(pointer, value)`, `.assert_header(name, value)`,
`.checks(ResponseChecks::new().schema(schema))`, `.depends_on(path)`, and ordered
`.setup(step)` / `.teardown(step)`. Existing field access stays available.
These builders use the same bounded validation, credential redaction, assertions
and lifecycle as JSON fixture files. They do not authorize writes or bypass auth.

Keep resource ownership, timeout/cancellation and bounded queues explicit.
Write tests require both `--allow-write` and genuinely disposable resources
selected by the application. An in-memory sample's isolation attestation must be
removed before using shared storage. Do not add fake success, secret literals,
automatic migrations/retries, implicit outbox dispatch or a second task owner.
Skipped/empty tests and cleanup failures remain incomplete or failed. Read
`docs/AGENT-GUIDE.md` plus only the focused guides identified by discovery; a
whole-framework source scan is not a prerequisite for application work.
