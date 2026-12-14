# Read-only provider quota API

`GET /v1/quota` exposes provider-level summaries of usage snapshots that Agent2API has already collected. It never refreshes accounts or queries an upstream balance service.

## Enable access

The endpoint is disabled by default. The management API is protected in the same way as the other `/api/*` settings endpoints:

```bash
curl -X PUT "$AGENT2API_ORIGIN/api/quota" \
  -H "Authorization: Bearer $AGENT2API_ADMIN_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"quotaApiEnabled":true}'
```

Use `GET /api/quota` with the same management authentication to read the setting. Both return the normal management envelope with `data.quotaApiEnabled`. A Boolean value is required; persistence failures are logged.

Enabling this endpoint does not enable browser cross-origin access. Browser clients that need it must separately use the existing **Security → Gateway CORS** switch.

## Read cached snapshots

```bash
curl "$AGENT2API_ORIGIN/v1/quota" -H "Authorization: Bearer $AGENT2API_KEY"
# x-api-key is also accepted.
```

A gateway API key is required even before checking whether this feature is enabled. When disabled, a valid key receives HTTP 403 with the machine-readable code `quota_api_disabled`. Results are filtered by both the provider and account permissions of the key. Unscoped environment keys have no provider filter, but `quotaApiEnabled` still defaults to off.

Reading this endpoint does not consume the key's model-call limit or occupy model-call capacity. Only configured, enabled, credential-bearing, non-guest, routable accounts contribute to the response.

## Response

```json
{
  "providers": {
    "provider-a": {
      "remaining": 150,
      "total": 200,
      "unit": "积分",
      "ratio": 0.75,
      "updatedAt": 1797100000000,
      "accounts": 2,
      "accountsWithReading": 2,
      "stale": false
    }
  }
}
```

| Field | Meaning |
|---|---|
| `remaining` | Sum only when every included account has a finite reading with a compatible unit. Otherwise `null`; no partial sum is presented as a complete balance. |
| `total` | Sum of positive finite capacities only when every included reading has a reliable capacity from the same unambiguous primary source. Otherwise `null`. |
| `unit` | Shared unit when available. Only `credit`/`credits`/`积分` are treated as aliases; other units must match exactly. |
| `ratio` | `remaining / total` clamped to [0, 1]. Always `null` without reliable aggregate `remaining` and `total`. |
| `updatedAt` | Latest successful reading time among usable inputs, in Unix milliseconds, or `null`. |
| `accounts` | Number of enabled, credential-bearing, non-guest, visible accounts included by the key. |
| `accountsWithReading` | Number with a usable finite cached reading. |
| `stale` | True for a missing/invalid reading, a latest failed query retaining older data, or a changed usage-query configuration. No arbitrary time-based expiry is applied. |

Credit packs, rolling windows, overlapping sources, unlimited balances, local estimates, and explicit null readings are not combined to invent a capacity or percentage. Missing values are never converted to zero.

Responses contain only provider-level numbers and metadata. Account IDs/names, credentials, subscription IDs, raw provider responses, request IDs, diagnostics, and upstream error text are never returned.
