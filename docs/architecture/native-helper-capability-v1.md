# RFC: Native Helper Host Capability for Third-Party WASM Providers

- Status: Proposal
- Capability ID: `native.helpers.v1`
- Initial consumer: Muse2API Provider (`muse.browser.v1`)
- Target: Agent2API host + `agent2api-wasm-sdk`

## 1. Summary

Expose a constrained, explicitly user-authorized native helper facility to third-party WASM Providers. A helper is a host-managed executable capability, not a general-purpose process API. WASM invokes declared operations through the host; it never receives shell, arbitrary filesystem, arbitrary JavaScript, or unrestricted process access.

This RFC is a prerequisite for browser-driven Providers such as Muse2API. It does not claim the capability already exists.

## 2. Goals

- Permit a WASM Provider to request a fixed helper by manifest ID.
- Require an explicit user grant before any helper starts or receives secrets.
- Bind grants to provider ID, helper ID, package version and cryptographic package digest.
- Give each operation bounded input/output, deadlines, cancellation and concurrency limits.
- Keep account selection and secret/proxy resolution in the host.
- Support large media through host-managed resource handles and bounded reads.
- Work on Windows, macOS, Linux and Docker with a common contract.

## 3. Non-goals

- Arbitrary shell or command execution.
- Arbitrary executable paths supplied by a WASM package.
- Arbitrary JavaScript or raw CDP passthrough.
- Arbitrary local file access.
- A generic network proxy or unrestricted URL fetch service.
- Passing large media blobs through WASM JSON messages.
- Giving one provider access to another provider's accounts.

## 4. Manifest declaration

A provider declares only the helper identifiers and operation names it needs. The host resolves the installed helper package; the WASM manifest cannot supply an executable path.

Illustrative declaration:

```json
{
  "native_helpers": [
    {
      "id": "muse.browser.v1",
      "operations": [
        "runtime.check", "browser.start", "browser.stop",
        "context.create", "context.close",
        "muse.chat.start", "muse.chat.read", "muse.chat.cancel",
        "media.open", "media.read", "media.release"
      ]
    }
  ]
}
```

Unknown helper IDs, unknown operations, undeclared operations and incompatible protocol versions must fail closed.

## 5. Authorization and identity

The host must display a permission screen before first use, including provider/publisher, helper package/version/digest, operation names, account-cookie/proxy access and data classes that may leave the machine.

Persist a grant tuple:

```
(provider_id, provider_version, provider_digest,
 helper_id, helper_version, helper_digest, granted_operations)
```

A provider or helper digest change invalidates the grant and requires renewed consent. Revocation prevents new calls and cancels active operations. No secret is delivered before authorization.

## 6. Host call contract

The WASM SDK should expose a typed call, not a generic host syscall:

```rust
pub async fn native_call(
    helper_id: &str,
    operation: &str,
    account_id: &str,
    input: serde_json::Value,
    cancellation: CancellationToken,
) -> Result<NativeCallResult, NativeHelperError>;
```

This is illustrative; align naming and async model with the existing SDK.

The host must verify caller identity and digest from the loaded module, exact grant and operation allowlist, and account ownership within the calling provider namespace. Secrets and normalized proxy configuration travel over a private helper channel, never public JSON arguments. Enforce message size, deadline, concurrency and per-account quotas. Redact credentials, cookies, authorization headers and sensitive metadata from logs.

The helper cannot enumerate accounts or request another provider's account. Errors must distinguish permission denial, invalid account/input, proxy failure, browser failure, timeout, cancellation and upstream failure.

## 7. Helper process lifecycle

The host owns helper startup, health checks, restart policy and shutdown. The helper package is installed and verified independently from the WASM package.

- Start lazily on the first authorized operation.
- Negotiate protocol version before accepting work.
- Enforce process-level budgets and per-account context limits.
- Track every browser child process and CDP endpoint.
- On cancellation, close page, BrowserContext, CDP session, proxy relay and temporary files.
- On host shutdown or helper crash, terminate orphan browser processes and clean temporary state.
- Never fall back to direct networking if a configured proxy cannot be established.

## 8. Muse browser isolation contract

For each provider/account pair:
- Isolated Chromium BrowserContext, not a shared default profile.
- Separate cookie jar and storage partition.
- Separate download/temp directory with restrictive permissions.
- Proxy egress bound before navigation; proxy credentials never enter logs.
- No cross-account reuse of tabs, storage, cookies or downloaded assets.
- Only Muse-specific, versioned workflow operations; no arbitrary CDP/JavaScript operation exposed to WASM.
- Cookie updates returned only when actually observed upstream and persisted with compare-and-swap semantics.

Proxy connection/authentication failure is a proxy error, not evidence of an invalid Muse cookie.

## 9. Media resource contract

Large images and videos must not be encoded into one JSON response.

The host should provide opaque resource handles:
- `media.open` returns a handle, content type, known length if available and safe filename.
- `media.read(handle, offset, max_bytes)` returns no more than the configured chunk size and next offset.
- `media.release(handle)` releases the resource and temporary storage.
- Handles are scoped to caller, account, task and process lifetime.
- Enforce total bytes, idle timeout, lifetime, content-type allowlist and disk quota.
- Clean up on provider unload, helper crash and host shutdown.

## 10. Async media task contract

Video generation is a durable task, not a long-running synchronous helper call. The host needs a separate provider-level contract (tentatively `provider.media-tasks.v1`):
- Submit with an idempotency key and persist host task ID before returning.
- Persist provider, account, upstream task ID, state, timestamps and safe metadata.
- Poll status without re-submitting generation.
- Cancel and represent terminal states explicitly.
- Recover tasks after host restart.
- Never blindly replay a side-effecting submit when upstream state is unknown.
- Expose result bytes only through media resource handles / bounded Range reads.

Scheduled plugin tasks and MonkeyCode managed conversation tasks are not substitutes.

## 11. Stable error codes

`permission_denied`, `helper_unavailable`, `protocol_mismatch`, `operation_not_declared`, `account_not_found`, `invalid_input`, `resource_limit`, `proxy_unavailable`, `browser_unavailable`, `upstream_rejected`, `timeout`, `cancelled`, `resource_expired`.

Errors must not contain raw cookies, proxy credentials, tokenized CDP websocket URLs or full local paths.

## 12. Security and integration tests

A host implementation is incomplete until automated tests demonstrate:
1. A third-party test WASM module is denied before explicit authorization.
2. A grant for digest A does not authorize digest B.
3. Undeclared operations and helper IDs are rejected.
4. Provider A cannot resolve Provider B's account or secret.
5. Two Muse accounts do not share BrowserContext, cookies, downloads or proxy egress.
6. Proxy auth/connection failure never results in direct egress.
7. Cancellation terminates browser work and releases resources.
8. Host restart/helper crash leaves no orphan Chromium processes.
9. Media reads obey chunk, lifetime, byte and disk quotas.
10. Revocation blocks new calls and cancels active work.
11. Logs/errors contain no cookies, proxy passwords or authorization headers.
12. CI covers Windows, macOS, Linux and Docker-compatible Linux.

## 13. Rollout

1. Add manifest parsing, grant storage/UI and typed SDK interface behind an experimental feature flag.
2. Add a fake helper and host integration tests.
3. Add helper verification, process supervision and cancellation.
4. Add Muse Chromium helper and per-account isolation tests.
5. Add media resource handles.
6. Add durable provider media tasks.
7. Enable Muse text chat only after end-to-end tests; images/videos stay disabled until their acceptance suites pass.

## 14. Compatibility

The capability is opt-in. Existing WASM Providers continue unchanged. No legacy native Provider is implicitly exposed as a helper. Unsupported or undeclared capabilities are rejected.
