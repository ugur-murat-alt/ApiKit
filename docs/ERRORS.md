# Errors in a form somebody else decided

An error is a problem document (RFC 9457) unless you ask for something else, and a
4xx or 5xx that a handler made without `ApiError` loses its body: it may come from a
library and quote input or say what went wrong inside. That is what you want for an
API of your own. It is wrong where others decided the form: OAuth
(`{"error": "invalid_grant"}`), XML of a store that speaks S3, a webhook sender that
reads your answer, a published API that must not change.

There are two parts, because two sides make errors.

## What your handler answers

`OwnError` sends an answer as it is: status, body, content type and headers.

```rust
async fn token(Json(asked): Json<Asked>) -> Result<Json<Token>, OwnError<impl IntoResponse>> {
    let refused = json!({"error": "invalid_grant"});
    find(asked).ok_or(OwnError((StatusCode::BAD_REQUEST, Json(refused))))
}
```

It is one answer, not a switch of the route: text of an extractor or a library does
not pass because of it. You answer for what is in it. Around an `ApiError` it changes
nothing. The package still adds `x-request-id` and `traceparent`, and what you asked
for elsewhere: `private_no_store`, a deprecation, cache and idempotency headers, and
the challenge of a protected route if your 401 has none.

An error for which you write `application/problem+json` yourself goes out unchanged
without `OwnError`, too.

## What the package answers

A wrong key, a body that is too large, input that does not fit, no free place, a
deadline, a handler's `ApiError`: these come from an `ErrorFormat`.

```rust
let format = ErrorFormat::new("application/json", schema, |error, request_id| {
    json!({"error": error.code(), "error_description": error.detail()}).to_string()
})
.status(422, 400);

Contract::default().errors(format) // one route
Api::new("tokens").errors(format)  // all, also unknown paths, 405 and refused hosts
```

- The function gets the public side of the error: status, code, detail, data, how long
  to wait. The cause of `ApiError::unexpected` or `with_source` is not there any more,
  so it cannot get out this way.
- `detail` and `data` can repeat input. XML and HTML need them escaped.
- `status` replaces a status by another one from 4xx or 5xx. `Allow`, `Retry-After`
  and `WWW-Authenticate` stay. Uploads and routes that answer with files keep their
  statuses, because tus clients and players act on 409, 412 and 416; only the body has
  your form.
- If the function panics the client gets the problem document, and
  `error_format_failed` is logged. A program built with `panic = "abort"` ends instead.
- OpenAPI and the CLI use the same value: the default answer, and each status declared
  with `problem(status)`, have the form and the status that are sent.

## Limits

- gRPC has its own form, and the report of `/health/ready` keeps its own.
- An answer that has begun cannot become an error: a stream that breaks ends early.
  Messages on a WebSocket and events of a stream have their own errors.
- A panic in a handler gives no answer at all, with a format or not. A typed operation
  that panics gives `internal_error`, in your form, without the text of the panic.
- What the HTTP server refuses before there is a request, such as a broken request
  line, has no body.
- With [`schema_validation`](CONTRACTS.md#opsiyonel-şema-denetimi) an `OwnError` has to
  be declared with `Contract::response(status, content_type, schema)`, or it becomes
  500 `response_contract_violation`. JSON, plain text, HTML and XML can be checked; the
  schema of the last three sees a string. Answers of an `ErrorFormat` are not checked.
  If the route declares only its own 400 and has no format, add `.problem(400)` for
  those of the package.
- With idempotency an `OwnError` leaves the outcome unknown, as every error does.

`examples/chat` answers build servers and other programs like this
(`POST /hooks/{room}`).
