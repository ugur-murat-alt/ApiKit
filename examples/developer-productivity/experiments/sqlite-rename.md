# Task: conditional item rename, version 1

Starting from the supplied application, add `POST /v1/items/{id}/rename`.
Implement only the selected consumer and its shared domain crate. The initial
checkout is an existing working CRUD service, not an implementation of this
new task. Do not fetch another trial's implementation or use prior task answers.

The request is JSON `{"expected_name":"alpha","new_name":"beta"}` with
unknown fields rejected. Both names use the existing name rule: nonempty after
trimming, at most 64 UTF-8 bytes. IDs must be positive. A successful conditional
rename returns status 200 and the existing item JSON. The comparison and update
must be atomic in native SQLite, with no read-then-unconditional-write window.
Return 409 when the current name differs or the new name already belongs to
another item; return 404 for a missing valid ID, 422 for invalid input. Failure
must preserve the original item. Repeating the already consumed expected name
returns 409. No automatic mutation retry is allowed.

Keep the existing request body/concurrency/deadline bounds, bounded responses,
parameterized SQL, safe problem responses and owned pool cleanup. Keep all five
original CRUD operations and their acceptance behavior. Native SQLx remains
available; do not add an ORM, dependency, background service or persistent DB.
This fixture is intentionally public and exists only in-process. The task does
not add an authentication or production deployment claim.

The frozen evaluator runs the original 161 SQLite assertions on one fresh
fixture, then the 20 new task assertions on another fresh fixture. It checks
success, stale preconditions, uniqueness, missing/invalid IDs, validation,
failed-update preservation and two competing conditional renames. All required
checks and cleanup must pass. Editing evaluator/framework source is disallowed.
Use the controller's `check` command for every required verification attempt.
Record documentation searches, failed tools, edits/configuration and provider
usage through the trial collector. A successful build alone is incomplete.
