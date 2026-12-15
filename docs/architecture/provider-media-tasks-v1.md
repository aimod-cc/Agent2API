# Provider Media Tasks v1 (RFC)

Status: provider-neutral contract implemented; public routes still fail-closed. Durable task/resource schema, host-owned persistent media storage, provider-facing media asset bridge, protected management endpoints, API-key-owned task persistence, provider-neutral video model capability lookup, provider-neutral public task ownership/content routing, and adapter-based cancellation dispatch are implemented. Public video handlers are deliberately fail-closed (HTTP 503) until the fake-provider lifecycle acceptance suite passes. Provider-specific scheduled workers still own upstream submission/polling and must obey the shared host task state machine; restart polling orchestration and live Muse acceptance remain separate gates.

## Generic Provider contract (implemented)

The host contract now lives in `core/video_task_contract.rs` and mirrors the
shared definitions in Agent2Providers `provider-protocol/src/video.rs`. Every
provider is selected by declared model capability (`supports_video_generation`
plus the independent submission/polling/cancel flags); no provider id is
hard-coded in routing, submission, polling, cancellation or content handling.
Errors are classified as capability/retryable/permanent/protocol before the
host decides whether to re-queue, fail or report an unsupported operation.

The durable lifecycle adds `submitting`: the host claims a queued task with a
CAS before calling provider create, binds the returned upstream ID with another
CAS, and releases the claim only for retryable errors. A restart with
`submitting` and no upstream ID fails the task instead of replaying create.
Cancellation is legal locally for `queued` work but requires the explicit
cancel capability once upstream work exists.

Fake-provider acceptance lives in `core/video_task_fake_tests.rs`: two distinct
fake adapters drive the production worker through submit/poll/seal, capability
rejection, idempotent upstream binding, retryable/permanent errors, cancel-vs-
completion races and restart recovery. These tests do not start Muse, a browser
or a real network service. `PUBLIC_VIDEO_API_ENABLED` stays false.

## Why this contract is needed

Agent2API's existing scheduled/plugin task endpoints model scheduled work and plugin-defined automation. They are not a durable lifecycle for a user-requested image/video generation job. The WASM `tasks.v1` helper and MonkeyCode `http.managed-task.v1` likewise do not provide a general Provider media-job contract.

Muse video generation is asynchronous and may take several minutes. A request must be accepted once, survive desktop/server restarts, be polled without resubmitting generation, support cancellation, and expose the finished media without moving large byte arrays through the 256 KiB native-helper JSON-RPC envelope.

## Capability boundary

A WASM Provider must explicitly declare `provider.media-tasks.v1`. The host owns:
- task identity and durable task metadata;
- account/provider binding and authorization on every operation;
- idempotency and monotonic status transitions;
- resource handles, chunk storage, retention and download URLs;
- restart recovery and cancellation state.

The Provider owns:
- upstream submission and upstream task identifiers;
- mapping upstream status to the common state machine;
- polling/cancel behavior;
- producing validated media resources and metadata.

The native helper remains a narrowly scoped browser runtime. It must not become a general filesystem or arbitrary network API.

## ProviderAdapter integration (partial)

The gateway now treats video generation as an explicit provider model capability rather than a Muse-only route:

- A plugin model descriptor must include `supports_video_generation: true` on the model record. Missing or false metadata means unsupported.
- `RpcAdapter` snapshots the declared video model IDs from the provider handshake; `ProviderAdapter::supports_video_generation(model)` is the common capability check.
- `POST /v1/videos` resolves the requested model to an installed provider that declares the capability, applies API-Key provider/model/account scope, and stores that provider ID on the durable task.
- Public task lookup and cancellation are API-Key-owned across providers. Content retrieval uses the provider ID persisted on the task, not a hard-coded Muse identifier.
- Cancellation dispatch goes through `ProviderAdapter::cancel_video_async`, which maps to the standard `media.cancel_video_generation` plugin action.
- The adapter contract exposes `generate_video_async` (`media.generate_video`),
`poll_video_async` (`media.poll_video_generation`) and bounded
`read_video_chunk_async` (`media.read_video_generation_chunk`) hooks. The generic
host worker submits only queued tasks whose model explicitly opts into
`supports_video_task_submission`, passes the stable host task ID as the provider
idempotency key, and stores the returned upstream ID with revision/CAS protection.
Polling and chunk reads remain separately gated by
`supports_video_task_polling`. The host validates chunk metadata and seals output
before completion.
- The HTTP request only creates the host-owned durable task and returns acceptance.
The host submission worker handles only models with explicit durable-idempotency
opt-in; other providers keep their account-scoped workers. The generic poller handles
only tasks whose model separately opts into polling. Both paths use the persisted
upstream identity and the host asset bridge; a provider must not mark a task complete
before its output resource is sealed.

This does not claim that arbitrary plugins already implement video generation. They must declare model capability and implement a worker that honors the host task/resource contract before their models become eligible.

## Common task state

Allowed states:

- `queued`: accepted by the host, upstream submission may still be pending;
- `processing`: Muse has accepted the generation and is working;
- `completed`: output resource is sealed and available;
- `failed`: terminal failure with a sanitized error;
- `canceled`: terminal cancellation confirmed or locally stopped.

Transitions are monotonic. `completed`, `failed`, and `canceled` are terminal. An unknown Muse state must map to `processing` with an explanatory status note; it must never trigger another generation submission.

## Provider-facing operations

The exact wire names are subject to review, but the v1 behavior is fixed:

### Host-managed submission opt-in

A provider model may declare `supports_video_task_submission: true` only when its
submission implementation durably binds the host `task_id` to exactly one upstream
job and returns that same upstream ID for every repeated create call, including
after provider process restarts. The host passes the host task ID as both
`task_id` and `idempotency_key`; the provider must not substitute a random key.

This opt-in is independent of `supports_video_generation` and
`supports_video_task_polling`. Missing metadata is unsupported. Providers with
account-scoped/browser workers must leave this flag unset unless they explicitly
implement the same durable idempotency contract. The host records the returned
upstream ID with a revision-checked transaction. A provider that cannot guarantee
stable idempotent create must not use the generic submission worker or automatic
submission retries.

The host cannot atomically commit its SQLite row and a remote provider's job
creation. The provider-side idempotency record is therefore the required recovery
boundary for the network/DB crash window; host-side CAS alone is not sufficient.

### `media.task.create`

Input: media kind (`image` or `video`), normalized request, account context, optional idempotency key.

Behavior:
1. Host validates the capability, account ownership, limits, and idempotency key.
2. Provider submits exactly one upstream generation request.
3. Host persists a new task ID, provider ID, account ID, upstream task ID, status, request digest, timestamps, and revision.
4. The call returns `202` semantics with the host task ID. Repeating the same idempotency key and request returns the same task; reusing the key with a different digest returns conflict.

### `media.task.get`

Input: host task ID and expected revision (optional).

Behavior:
1. Host loads the task and verifies provider/account scope.
2. Provider polls the existing upstream task; it must not submit a new generation.
3. Host validates and persists the next monotonic state and returns a sanitized task view.
4. A poll timeout does not change the task to failed; transient errors are retryable and recorded separately.

### `media.task.cancel`

Input: host task ID.

Behavior:
1. Host marks cancellation requested before invoking the Provider.
2. Provider attempts a fixed upstream stop/cancel action for the associated browser task.
3. Host records `canceled` only after local execution is stopped or upstream cancellation is confirmed. If the upstream cannot confirm, report a distinct cancellation-pending state/note without pretending the job is canceled.

## Media resource contract

Large media must never be returned in one helper JSON response.

- Provider asks the host to create a write-only resource handle with a declared media kind, MIME type, and maximum byte budget.
- Provider writes ordered chunks (recommended 64 KiB; hard maximum 128 KiB per call) with an expected offset and revision.
- Host rejects gaps, overlaps, duplicate writes with different bytes, size overruns, invalid MIME/kind combinations, and writes after sealing.
- Provider seals the resource with final byte length and SHA-256. Host verifies the digest and atomically makes the resource readable.
- Task completion is valid only when the referenced resource is sealed and belongs to that task/account/provider.
- Host serves the resource via an authenticated, range-capable content route. Video content must support HTTP Range and HEAD.
- Resource handles are opaque and scoped; the Provider cannot choose arbitrary host filesystem paths or read another task's resource.

Initial per-resource limits are enforced before and during writes (image 32 MiB, video 2 GiB). The host additionally enforces an 8 GiB committed-byte quota per provider/account across writing and sealed resources; expired assets do not consume quota. Quota checks run in the serialized append transaction, so parallel uploads for one account cannot race past the ceiling and another account is unaffected. Temporary partial resources are cleaned on task failure, cancellation, expiry, and startup recovery.

## Initial host persistence slice (implemented)

Schema migration v49 initially added the task/resource tables. Schema migration v50 adds nullable `api_key_id` ownership and replaces the idempotency uniqueness scope with provider + account + API Key identity. Existing management tasks remain unowned (`NULL`) and are not assigned to a gateway key.

Schema migration v49 adds:

- `provider_media_tasks`: provider/account-scoped task identity, normalized request and digest, idempotency key, upstream task ID, status, cancellation intent, revision, poll count, timestamps, and expiry.
- `provider_media_resources`: opaque host storage key, task ownership, media/MIME constraints, bounded byte budget, sequential write offset, revision, and sealed digest metadata.
- A partial unique index for provider + account + API Key identity + idempotency key (v50), and a recovery index for queued/processing/cancel-pending tasks.
- `db::provider_media_tasks::Store`: transactional create/idempotency, scoped lookup, revision-checked state advancement, cancellation intent persistence, and a bounded recovery query. Recovery returns existing tasks only; it does not replay provider submission.

Task creation rejects an expiry timestamp that is not later than its creation time. Repeating a cancellation request for a task already in `cancel_pending` is idempotent and does not advance its revision or timestamp. The store deliberately refuses to mark a task completed unless a sealed resource owned by that task already exists. The first private file-backed resource writer, SHA-256 sealing, scoped list/read/delete operations, expiry pruning, orphan cleanup, and protected management asset routes are now implemented. The management download route supports HEAD and bounded (up to 1 MiB per request) HTTP Range reads. `GET /api/media/assets/usage?provider=&account=` exposes the account's committed bytes, quota, remaining bytes, asset count, and active writing count without exposing storage paths. The Muse account-scoped worker and management task queue are implemented. Public HTTP route handlers now exist in `api::video_api` and are registered behind the gateway API-key and capacity middleware, but a constant fail-closed gate returns 503 until fake-provider lifecycle acceptance passes. Automatic cleanup scheduling and restart recovery exist for interrupted local jobs; durable upstream polling for a generic provider task protocol remains incomplete.

## Persistence and concurrency

Persist tasks/resources in the host database, not WASM memory or the native helper process. Every mutation uses a revision/CAS check. Account operations are serialized per account; independent accounts may proceed concurrently. The host must preserve the account binding captured at task creation even if the user later switches the active account or changes its proxy.

On restart:
- queued/processing tasks are restored;
- the Provider is polled using the persisted upstream task identity;
- no create/submission call is replayed automatically;
- resources in writing state are either resumed from a verified offset or marked incomplete and cleaned;
- terminal tasks remain queryable until retention expiry.

## Security requirements

- No Cookie, proxy password, raw page text, or arbitrary remote URL is exposed in task views/logs.
- Reference media is validated by MIME, size, file signature, and safe URL policy before upload.
- Account Cookie jars, browser contexts, proxy egress, and download/resource directories remain isolated.
- Proxy failure is fail-closed and must never be translated into authentication failure.
- Cancellation and polling are bounded and cannot execute arbitrary CDP methods or JavaScript from the WASM caller.

## HTTP API mapping

The host should expose provider-neutral routes for clients:
- `POST /v1/videos` and `POST /v1/images/tasks` -> `media.task.create`;
- `GET /v1/videos/{id}` and `GET /v1/images/tasks/{id}` -> `media.task.get`;
- `POST /v1/videos/{id}/cancel` -> `media.task.cancel`;
- `GET|HEAD /v1/videos/{id}/content` -> sealed resource stream with Range support.

The route must not be enabled for providers that do not declare the capability. Existing scheduled/plugin tasks remain unchanged.

## Current public video API slice (implemented but gated)

The current branch registers the following routes behind the ordinary gateway bearer-key middleware:

- `POST /v1/videos`
- `GET /v1/videos/{id}`
- `POST /v1/videos/{id}/cancel`
- `GET|HEAD /v1/videos/{id}/content`

The handlers currently implement a Muse-only adapter, not the final generic Provider dispatch abstraction. Creation accepts multipart fields `model=muse-video`, `prompt`, optional `seconds` (default 8), and optional `size` (mapped to Muse aspect-ratio hints). `input_reference` is explicitly rejected until reference-file upload is supported. Eligible enabled Muse accounts are selected on the host, respecting the authenticated Key's provider/model/account restrictions; callers cannot submit a provider or account ID.

The authenticated API Key identity is persisted as a namespaced stable owner (`key:{id}`; environment Key uses `env`). Status, cancellation, and content operations query by that owner and return indistinguishable not-found responses for foreign tasks. These management-style operations authenticate the Key but do not reserve a generation usage lease or capacity ticket. The create route uses the normal generation authentication and capacity admission. Content is available only for completed tasks with a sealed asset; downloads support HEAD, ETag revalidation, and bounded single byte ranges (maximum 1 MiB per response).

**Safety gate:** `PUBLIC_VIDEO_API_ENABLED` is currently `false`. All public video handlers return 503 until fake-provider acceptance covers create/idempotency, cross-Key isolation, cancellation races, restart behavior, and range downloads. Do not switch this gate on merely because the Rust code compiles. A live Muse account end-to-end test is still required after the fake-provider suite passes.

## Acceptance tests

1. Idempotent create returns one host task and does not double-submit.
2. Polling never calls upstream create.
3. Task status transitions are monotonic and terminal states cannot regress.
4. Account binding survives active-account switches and proxy edits.
5. Restart recovery polls existing upstream IDs without resubmitting.
6. Chunk writes reject gaps, overlap, cross-task handles, and byte-budget overflow.
7. Sealed resources pass digest verification and support Range/HEAD.
8. Cancel races with completion safely; only one terminal state wins.
9. Cookie/proxy secrets never appear in logs or public task views.
10. A fake Provider exercises the complete lifecycle before Muse is enabled.
11. The current DB-backed fake-provider acceptance test covers single-submit idempotency, account-stable retry, preservation of an existing upstream ID across startup recovery, sealed MP4 resource completion, bounded range reads, and API-Key owner isolation. This is a persistence/lifecycle foundation, not yet the final plugin-RPC acceptance suite; the public gate stays closed until the provider adapter and HTTP route are exercised together.

## Provider-facing persistent media asset bridge (implemented)

WASM providers that declare `provider.media-assets.v1` can call the host-only helper `agent2api.media-assets.v1`. The host takes provider identity from the loaded package and account identity from the active call context; neither is accepted from the provider payload. Every operation is additionally checked against the account store's actual provider ownership.

Supported operations:

- `media.asset.begin`: host creates an image task and an opaque, task-owned write handle.
- `media.asset.append`: accepts one ordered Base64 chunk of at most 48 KiB and commits only at the expected offset.
- `media.asset.seal`: verifies the staged file length, calculates SHA-256, atomically seals the asset, and completes its task.
- `media.asset.list`: returns at most 50 sealed assets for the active provider/account.
- `media.asset.read`: reads at most 48 KiB from a sealed asset by offset.
- `media.asset.delete`: deletes only the scoped asset; a non-terminal associated task is marked failed rather than left in startup recovery.
- `media.asset.clear_all`: deletes at most 1,000 assets for the active provider/account per call, returns deleted IDs for history-index reconciliation, and reports whether another bounded cleanup pass is needed.

The operation is implemented inside the host and does not dispatch to the native browser helper. It accepts no filesystem path, and the existing 256 KiB native-helper envelope is avoided for image bytes through 48 KiB chunks. Muse now streams each generated image into this store while also producing the normal one-call SDK image resource for the API response. Muse image history records the durable asset ID; its management history response also returns the sealed asset metadata. This is persistent image storage, not the unfinished asynchronous video task API.

## Persistent asset management slice (implemented)

db::provider_media_assets::Store stores bytes below the host database directory using opaque generated names; provider code never supplies a path. It validates provider/account/task ownership, image/video MIME allowlists, byte budgets, ordered append offsets, sealed file length, and SHA-256 metadata. The private directory is 0700 on Unix.

Protected management routes are registered under /api/media/assets:
- GET /api/media/assets?provider=&account=&limit=&before=&before_id= lists a bounded newest-first page scoped to one provider/account. Responses include `has_more` and `next_cursor`; the composite `(created_at, resource_id)` cursor prevents same-millisecond records from being skipped. `limit` is strictly 1–200 (default 50); malformed limits, timestamps, missing timestamp components, and empty/oversized resource cursors are rejected as HTTP 400 rather than silently defaulted or reported as server errors.
- GET /api/media/assets/{id}?provider=&account= reads a small asset or a bounded Range slice (maximum 1 MiB per request).
- GET /api/media/tasks?provider=&account=&limit=&before=&before_id= and GET /api/media/tasks/{id}?provider=&account= expose protected, account-scoped task inspection. List pages use composite `(created_at, task_id)` cursors, default 50, strict limit 1–200; responses omit raw request JSON, request digests, and idempotency keys; provider failure details are redacted and truncated before display.
- HEAD /api/media/assets/{id}?provider=&account= returns MIME, total length, and Range metadata without reading the bytes.
- DELETE /api/media/assets/{id}?provider=&account= deletes only the scoped resource and clears the task output pointer.

The store also exposes bounded expiry pruning and orphan-file reconciliation. An hourly host maintenance worker runs both operations in bounded batches; fresh orphan candidates are retained for 24 hours to avoid racing another process during file creation. The endpoints are authenticated management routes, not the public /v1/videos task lifecycle.
## Current implementation status (2026-12)

The current branch now includes the following host/management slice:

- The provider-facing host helper is agent2api.media-tasks.v1, gated by provider.media-tasks.v1. The manifest capability requires accounts.cas.v1 and native.helpers.v1.
- task.create, task.get, task.advance, task.request_cancel, and account-scoped task.list_recoverable are implemented. The host generates task IDs, computes the idempotency digest over media kind plus normalized request, and injects provider/account ownership from the active invocation. Only the provider's own account-scoped recovery worker receives its request payload.
- media.asset.begin may attach a new persistent media upload to an existing processing task. media.asset.seal seals the resource and completes that same task.
- Protected management routes support POST /api/media/tasks (currently Muse video only), GET /api/media/tasks, GET /api/media/tasks/{id}, and POST /api/media/tasks/{id}/cancel, in addition to /api/media/assets history/content routes.
- The existing Tools page includes a Muse video task panel for account selection, queue submission, status refresh, cancellation requests, error display, and persistent video download.
- A provider-neutral host recovery ## Provider-neutral polling opt-in

Video generation and provider-neutral task polling are separate capabilities.
A model is eligible for the host recovery poller only when its model metadata
explicitly declares both `supports_video_generation: true` and
`supports_video_task_polling: true`. The latter is a contract for both
`media.poll_video_generation` and `media.read_video_generation_chunk`.
Missing, malformed, or false metadata is treated as unsupported. Providers
that manage their own account-scoped task lifecycle must not opt in merely
because they can generate video.

poller now scans installed providers for durable video tasks that already have an upstream task ID. It polls through `ProviderAdapter::poll_video_async`, maps non-terminal/failed/canceled states with cancellation-intent protection, and never resubmits a create operation. For provider-reported completion it retrieves bounded Base64 chunks through `read_video_chunk_async`, validates offsets, MIME, total size, and MP4/WebM signatures, then seals the task-owned host asset before completion.
- Interrupted generic chunk downloads are discarded task-scoped before a retry; this leaves the durable task eligible for another poll without accumulating partial output resources.
- A separate generic submission worker now handles explicitly opted-in queued tasks that lack an upstream ID. Provider-side idempotent create keyed by the host task ID and fake-provider RPC acceptance remain outstanding.
- Startup maintenance resolves interrupted local browser tasks with no upstream task ID: queued tasks remain queued, a cancellation requested before work starts becomes canceled, and interrupted local work becomes failed without replay. Tasks with a persisted upstream ID remain available for a provider poller.
- The Muse provider currently supplies an account-scoped maintenance worker that creates and processes queued video tasks, persists video bytes in 48 KiB chunks, and uses a conservative 64 MiB worker upload cap. The current Chromium generation call is not interruptible mid-call; cancellation is checked at safe boundaries.

These management endpoints remain separate from the public OpenAI-compatible video API. The first Muse-specific `/v1/videos` create/status/cancel/content handlers are now registered behind the normal API-key middleware, but `PUBLIC_VIDEO_API_ENABLED` remains false. Multipart text fields are read incrementally with a shared 40 KiB aggregate payload budget; unsupported `input_reference` uploads are rejected before their file contents are read. Create uses API-Key-owned task records; idempotency lookup is stable across account rerouting and the SQLite create transaction serializes owner-scoped retries. The public handler resolves provider video capability metadata and the adapter contract exposes submit/cancel/poll/chunk-read hooks. Generic host-side submission, polling, bounded chunk retrieval, and sealed-asset completion workers are implemented behind separate model capability gates; end-to-end Fake Provider RPC acceptance remains incomplete. Real Muse account acceptance is also pending.

## Public video API implementation contract (next implementation slice)

The public video API is a gateway protocol surface, not an alias for the protected management queue. It must use the same gateway bearer-key middleware, key model allowlist, model resolution, provider/account routing, capacity admission, request telemetry, and usage accounting conventions as the existing public image/chat endpoints.

### Public routes and semantics

- `POST /v1/videos`: accept a video-generation request and return HTTP 202 with the host task ID and initial `queued` state. The initial implementation accepts the OpenAI-style multipart text fields `model`, `prompt`, `seconds`, and `size`. All fields share a 40 KiB aggregate payload budget and are read incrementally; duplicate and unknown fields are rejected, and `input_reference` is explicitly rejected before reading file contents until bounded reference-file support is implemented. A JSON request may be supported only as a documented extension; it must not silently reinterpret multipart input.
- `GET /v1/videos/{id}`: return the task representation for the authenticated owner. Unknown IDs and IDs owned by another API-key/account scope must have indistinguishable not-found responses.
- `POST /v1/videos/{id}/cancel`: request cancellation. Return 200 only when already terminal or cancellation is confirmed; return 202 while the provider/browser has not confirmed the stop. This is an explicit gateway extension until a common upstream cancellation contract exists.
- `GET|HEAD /v1/videos/{id}/content`: serve only a sealed output resource. Support standard single byte ranges, 206/416, strong SHA-256 ETag, If-None-Match, and If-Range. Do not expose host filesystem paths or internal resource IDs.

The management endpoints under `/api/media/*` remain separate, protected by the panel credential and retain their current response shape.

### Authentication, scope, and routing

1. Register all public task routes in the guarded gateway router behind `require_api_key` and the existing capacity-admission layer. Never place create/status/cancel behind the open `/v1/models` probe.
2. Read the resolved `KeyScope` and API-key identity from request extensions. Apply the same model allowlist check as `/v1/chat/completions` and `/v1/images/generations`; do not trust a provider or account ID from multipart/body fields.
3. Resolve the requested public model through the existing model catalog and routing policy. Select a provider/account using the normal routing groups, provider availability, account health, and key scope. Muse is eligible only when its installed manifest declares the asynchronous media-task capability.
4. Persist the selected provider/account binding before returning 202. Subsequent GET, cancel, recovery, and content operations must use that persisted binding, not the currently selected account or current routing policy.
5. Scope public task IDs to the creating API-key identity as well as provider/account. The host database may retain its provider/account ownership model; a separate owner binding or a cryptographically opaque public ID lookup must prevent one key from reading another key's task even when both keys can route to the same account.

### Task representation and status mapping

Return a stable, provider-neutral object with at least `id`, `object: "video"`, `model`, `status`, `created_at`, `completed_at` when terminal-successful, `expires_at` when present, and a sanitized `error` object on failure. Do not return raw request JSON, idempotency material, Cookies, proxy details, browser diagnostics, upstream task IDs, or internal resource IDs.

Map host states as follows: `queued` -> `queued`; `processing` -> `in_progress`; `cancel_pending` -> `canceling`; `completed` -> `completed`; `failed` -> `failed`; `canceled` -> `canceled`. Unknown provider states remain nonterminal and must not be treated as completion.

### Idempotency, limits, and accounting

- Honor the standard `Idempotency-Key` header with provider/media-kind/API-Key/model/request digest binding for public tasks. Resolve an existing owner-scoped task before selecting a current account, and repeat the lookup transactionally during insert so concurrent retries or account rerouting cannot double-submit. A repeated key and identical normalized request returns the original task; a changed request returns 409.
- Validate prompt length, supported duration and output dimensions before selecting an account. Reject unsupported fields instead of implying that prompt hints are native controls.
- Bound multipart body size, reference-file count, reference-file size, MIME and file signatures before the upload reaches the provider helper.
- Record one request-started and one terminal usage outcome. Do not charge again for polling, cancellation, content download, or retrying an idempotent create.
- The host must never automatically replay a video create operation after restart. It may resume polling only when a durable upstream task identity exists; a local browser task without one must become a sanitized terminal failure or remain queued only if it is provably never submitted.

### Acceptance gates before enabling the route

1. A fake asynchronous Provider exercises create -> poll -> complete -> Range download without Muse or a real account.
2. Key A cannot read, cancel, or download Key B's task, including when both keys share one provider account.
3. Model allowlists and normal provider routing apply identically to create requests.
4. Repeated Idempotency-Key requests cannot double-submit; digest mismatch returns 409.
5. Cancellation racing completion produces exactly one terminal state and never deletes a completed output silently.
6. Multipart limits and reference signature validation happen before native helper calls.
7. Restart recovery never repeats upstream creation and does not leak upstream identifiers.
8. Content supports HEAD, single byte ranges, ETag revalidation, and rejects malformed or oversized ranges.
9. API errors and task views redact bearer keys, Cookie values, proxy credentials, raw prompts where not required, and internal paths.

The public routes must remain disabled until the fake-provider acceptance suite passes. The first Muse live-account test is a separate release gate; no route should claim live Muse support based only on a mocked browser helper.

## Upstream submission idempotency boundary

A future provider-neutral submit worker must pass the durable host `task_id` to
the provider as its stable create idempotency key. Provider-side create must
return the same upstream task for repeated calls with that key, including after
provider process restart. A provider that cannot guarantee this must keep its
own account-scoped submission worker and must not opt in to generic submission.

The host now exposes `Store::record_submission` to bind a successful upstream
response to a queued task using an immediate SQLite transaction and revision
CAS. It accepts a replay of the same upstream ID as a no-op, rejects a different
upstream ID, and rejects stale, canceled, or already-dispatched tasks. This
protects the host record against competing workers, but it does not pretend to
solve the external side-effect crash window: if upstream creation succeeds and
the host crashes before persisting the response, only provider-side idempotent
create (or a provider lookup-by-host-task-id operation) can safely recover.
Without that guarantee, the host must not automatically repeat create.


## Current generic worker boundary (2026-12-14)

The host now has two separately gated generic worker capabilities:

- **Submission** is opt-in only when the selected model metadata declares both `supports_video_generation=true` and `supports_video_task_submission=true`. The worker considers only queued tasks without an upstream task ID and passes the durable host task ID as both `task_id` and `idempotency_key` to the provider. A successful response must contain a trimmed, non-empty upstream task ID no longer than 512 bytes and containing no control characters; the host binds it with `Store::record_submission` using revision compare-and-swap.
- **Polling and chunk retrieval** are independently opt-in only when model metadata declares both `supports_video_generation=true` and `supports_video_task_polling=true`. Recovery never replays a create operation; it can only poll tasks that already have a durable upstream task ID.
- The two opt-ins are intentionally independent. A provider may submit without being ready for host polling, or poll externally-created tasks without allowing host submission. Missing, malformed, or incomplete metadata fails closed.
- The host-side CAS prevents stale workers from replacing a task's upstream ID, and replaying the same ID is idempotent. It cannot close the external side-effect crash window. Providers must deduplicate create by the supplied host task ID across process restarts (or provide a durable lookup by that ID) before enabling generic submission.
- **Muse remains opted out of both generic submission and generic polling.** Its account-scoped Chromium worker creates and processes browser tasks itself; the returned identifier is a host task ID, not a separately durable upstream task ID. Do not add either opt-in until a real host-ID-to-upstream-ID mapping, replay-safe create, poll, cancel, and restart recovery have been implemented and accepted.

### Verification boundary

The worker helper unit tests and SQLite store tests cover payload identity, capability gating, strict upstream-ID validation, and compare-and-swap binding. They do not by themselves prove a complete fake-provider RPC lifecycle through Wasmtime/native helper and the public HTTP router. The public `/v1/videos` feature flag therefore remains disabled. Keep the route disabled until the full fake-provider acceptance matrix above runs against the actual host/provider RPC path, including key isolation, restart recovery, cancellation races, and range downloads. A green workflow on an older commit is not evidence for the current branch head.
