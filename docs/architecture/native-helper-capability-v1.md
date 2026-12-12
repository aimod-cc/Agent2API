# Muse Browser Helper Integration: Existing Host Contract and Remaining Gaps

- Status: Integration design correction; existing host capability is implemented in Agent2API.
- Existing capability: `native.helpers.v1`
- Initial helper ID: `muse.browser.v1`
- Consumer: Muse2API WASM Provider (`muse`)

## 1. Executive summary

Agent2API already implements a constrained Native Helper bridge for third-party WASM Providers. The earlier draft of this document incorrectly described `native.helpers.v1` as a capability that still needed to be invented.

The current host implementation provides:
- WASM manifest declaration through `wasm.json` (`requires` and `helpers`);
- helper discovery through the native Provider RPC method `native.helpers`;
- explicit helper selection/grant, with caller package identity and digest binding;
- operation allowlisting against both the helper declaration and the persisted grant;
- invocation through `native.call`, with a bounded JSON request/response and deadline;
- host-side checks for enabled/loaded helper package, package version/digest, provider ownership and caller package identity.

The Agent2Providers SDK already exposes `Provider::native_helpers()` and `Provider::native_call()`. Therefore a separate native helper Provider can be implemented in Agent2Providers and called by the Muse WASM Provider. No new generic shell API or new host-side helper transport is required for the first browser-runtime milestone.

**Important:** this bridge is a bounded JSON RPC. It is not a browser runtime, does not automatically inject Muse account secrets or account proxy settings, and does not provide large binary media streaming or durable video jobs. Those are the actual remaining engineering gaps.

## 2. Existing call flow

1. Muse WASM declares `native.helpers.v1` and helper ID `muse.browser.v1` in its WASM manifest.
2. A native helper Provider advertises `muse.browser.v1` and a finite operation list through `native.helpers`.
3. Agent2API displays the available helper and persists explicit authorization bound to the caller package and selected helper package/version/digests.
4. Muse WASM calls the host `native.call` operation with helper ID, operation, and structured payload.
5. The host validates the caller grant, package ownership, helper version/digest and operation allowlist before forwarding the request to the native Provider process.

The native helper process is a normal Agent2Providers native Provider package. It is not a WASM module and must not be confused with arbitrary process execution exposed to a WASM package.

## 3. What the current bridge does not do

### 3.1 Account identity, secret and proxy handoff

The Muse integration branch now changes the `native.call` forwarding path for `muse.browser.v1` account-scoped operations:
- For `context.ensure`, `context.dispose` and `context.set_cookies`, the host removes the WASM-supplied `account_key` and injects `host_account_id` from the host invocation's selected account field.
- The native Muse helper accepts only `host_account_id`; it no longer treats an arbitrary WASM-provided account key as authoritative.
- The helper receives the minimum required cookie map for `context.set_cookies`; Cookie values must never be logged or returned.

This host-account binding is committed on the integration branch but is not yet merged or cross-repository end-to-end verified. The focused host account/proxy binding tests pass (run 48933273341); the matching Agent2Providers real Chrome tests pass for two-account Cookie isolation and per-context proxy routing (run 48932949210).

The host now also injects the current invocation's selected proxy projection plus the explicit-direct and system-proxy flags for `context.ensure`. The helper applies the proxy to the matching BrowserContext through CDP `Target.createBrowserContext.proxyServer`; a real Chrome test verifies that a page created in that context reaches the selected local HTTP proxy. The native Provider CI also compiles the full package successfully (run 48932949210).

Current limitations are deliberately fail-closed:
- only unauthenticated HTTP/SOCKS5 proxy endpoints and explicit direct mode are supported;
- authenticated proxies (including the host's authenticated local chain bridge) are rejected until CDP proxy-auth handling is implemented;
- system-proxy mode is rejected until the host can provide a stable, trusted system-egress endpoint;
- cookie writeback/CAS from real Muse responses is not implemented.

Therefore complete account network isolation is not yet achieved for every supported Agent2API proxy mode. Never log payloads containing cookies, authorization values, proxy passwords, or CDP websocket tokens.
### 3.2 Per-account browser isolation

The native helper owns Chromium and must enforce:
- one isolated BrowserContext per active provider/account session;
- independent cookie/storage partitions and download/temp directories;
- proxy binding before navigation;
- no shared default browser profile;
- deterministic cleanup on cancel, timeout, helper shutdown and crash;
- no arbitrary CDP or JavaScript passthrough from the WASM caller.

Use the host-injected `host_account_id` as the account-context binding, never a cookie value or caller-supplied account key. Context reuse is allowed only for the same caller package, Muse provider and host account ID, and must be serialized. This binding is implemented in the integration branch and its focused host tests pass; cross-repository end-to-end verification remains pending.

### 3.3 Media resource streaming

The existing `native.call` request and response are bounded JSON messages (the host currently caps each side at 256 KiB). Do not return base64-encoded image/video files through this channel.

The first browser milestone may return only metadata and a short-lived opaque media reference. A production media path still needs a host-managed resource API with:
- bounded chunk reads or a streaming resource handle;
- caller/account/task ownership;
- byte, lifetime, idle-time and disk quotas;
- cancellation and cleanup on helper unload/crash;
- safe filename and verified MIME metadata.

### 3.4 Durable asynchronous video tasks

Muse video generation needs submit, poll, cancel and content retrieval. Existing scheduled plugin tasks and MonkeyCode managed conversation tasks are not generic video jobs.

A separate Provider-level durable media-task contract (tentatively `provider.media-tasks.v1`) is still required. It must persist host task ID, provider/account identity, upstream task ID, state and timestamps; use idempotency on submit; recover after host restart; and never blindly replay an uncertain side-effecting submission.

## 4. Proposed fixed helper protocol

Helper ID: `muse.browser.v1`

Initial operations:
- `runtime.check`: report Chromium/runtime availability and version; no browser launch.
- `browser.start`: start or attach to the helper-owned browser supervisor.
- `context.open`: create an isolated account context using validated cookies and proxy settings.
- `context.close`: close one opaque context handle.
- `chat.start`: start a Muse chat workflow and return an opaque operation ID.
- `chat.read`: read a bounded text/event chunk for that operation.
- `operation.cancel`: cancel an active workflow and release its page/session.
- `media.describe`: return media metadata and an opaque media reference only.

Do not add generic `cdp.send`, `page.evaluate`, shell, arbitrary path, or arbitrary URL operations. Each operation needs a strict input/output schema, size limits, deadline and cancellation behavior. The helper must reject unknown fields.

The first vertical slice should be `runtime.check`, `context.open`, `context.close` and a small authenticated Muse session probe. Chat remains disabled in the WASM manifest until the helper passes multi-account isolation and cancellation tests.

## 5. Authorization and security

The current host grant mechanism already binds authorization to package identity/digests and declared operations. The Muse integration must preserve that mechanism:
- require explicit user grant before calling the helper;
- pin helper version and digest through the host grant;
- require renewed authorization after helper package content changes;
- keep helper operations narrowly scoped and independently validated;
- redact secrets from logs, errors, traces and public account views;
- do not claim a helper is trusted merely because it is installed or loaded.

Tests must cover undeclared helper/operation rejection, revoked grants, caller/helper digest changes, cross-account context isolation, proxy fail-closed behavior, cancellation cleanup, and secret redaction.

## 6. Cross-platform runtime

The native helper is responsible for locating or provisioning a compatible Chromium runtime on Windows, macOS and Linux. Docker uses the Linux runtime path and must document required shared libraries, sandbox constraints and writable temp/cache directories.

Do not silently download an unpinned browser binary at runtime. Browser provisioning must use a versioned, integrity-checked distribution or a user-supplied executable selected through a trusted host setting. The helper must report missing dependencies clearly.

## 7. Rollout

1. Implement the native `muse.browser.v1` helper in Agent2Providers using the existing `native_helpers` / `native_call` SDK methods.
2. Add a fake helper conformance test and verify discovery, explicit grant, digest pinning and operation rejection against Agent2API.
3. Add Chromium runtime detection and isolated BrowserContext lifecycle.
4. Add Muse session validation, cookie injection/writeback and proxy fail-closed tests.
5. Implement one minimal chat flow; enable chat only after end-to-end tests pass.
6. Add host-managed media resources and then the durable video-task contract.
7. Validate Windows, macOS, Linux and Docker before marking the provider verified.

## 8. License and distribution

Muse2API is MIT. Agent2Providers uses AGPL-3.0-only in the current repository. Preserve upstream notices and review distribution obligations before publishing combined binaries or modified packages.
