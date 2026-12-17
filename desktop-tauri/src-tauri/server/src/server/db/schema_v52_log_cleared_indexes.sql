-- ── 版本 52：请求日志索引纳入 log_cleared 消除全表回表 ─────────────────────────
-- v49 引入 `log_cleared` 列后，所有请求日志查询（总数、分页、分项计数、5 组下拉筛选
-- GROUP BY）均附带 `WHERE log_cleared = 0`，但 v41/v43 建立的请求表索引均未包含该列，
-- 导致 SQLite 退化为整表扫描（count_all）或非覆盖索引全量随机回表（filters_options）。
--
-- 将 `log_cleared` 作为尾列补入 13 个请求日志索引：
--   1. 所有带 `log_cleared = 0` 的计数与 GROUP BY 恢复为纯覆盖索引扫描（USING COVERING INDEX）；
--   2. 不带 `log_cleared` 的既有查询（如保留期裁剪、在途超时回收、路由流）仍保持完全兼容；
--   3. `log_cleared` 默认为 0，在 SQLite 中不占额外载荷字节（仅 1 字节类型头），体积增量极小。

DROP INDEX IF EXISTS idx_requests_ts;
CREATE INDEX IF NOT EXISTS idx_requests_ts
    ON requests(ts DESC, row_id DESC, log_cleared);

DROP INDEX IF EXISTS idx_requests_status;
CREATE INDEX IF NOT EXISTS idx_requests_status
    ON requests(status, ts DESC, row_id DESC, log_cleared)
    WHERE status = 0;

DROP INDEX IF EXISTS idx_requests_provider_ts;
CREATE INDEX IF NOT EXISTS idx_requests_provider_ts
    ON requests(provider, ts DESC, row_id DESC, log_cleared);

DROP INDEX IF EXISTS idx_requests_model_ts;
CREATE INDEX IF NOT EXISTS idx_requests_model_ts
    ON requests(model, ts DESC, row_id DESC, log_cleared);

DROP INDEX IF EXISTS idx_requests_upstream_model_ts;
CREATE INDEX IF NOT EXISTS idx_requests_upstream_model_ts
    ON requests(upstream_model, ts DESC, row_id DESC, log_cleared);

DROP INDEX IF EXISTS idx_requests_client_ts;
CREATE INDEX IF NOT EXISTS idx_requests_client_ts
    ON requests(client, ts DESC, row_id DESC, log_cleared);

DROP INDEX IF EXISTS idx_requests_api_key_ts;
CREATE INDEX IF NOT EXISTS idx_requests_api_key_ts
    ON requests(api_key_source, api_key_id, ts DESC, row_id DESC, log_cleared);

DROP INDEX IF EXISTS idx_requests_ok_ts;
CREATE INDEX IF NOT EXISTS idx_requests_ok_ts
    ON requests(ts DESC, row_id DESC, log_cleared, status, error)
    WHERE status >= 200 AND status < 300 AND error IS NULL;

DROP INDEX IF EXISTS idx_requests_failed_ts;
CREATE INDEX IF NOT EXISTS idx_requests_failed_ts
    ON requests(ts DESC, row_id DESC, log_cleared, status, error IS NOT NULL)
    WHERE status <> 0 AND (status < 200 OR status >= 300 OR error IS NOT NULL);

DROP INDEX IF EXISTS idx_requests_non_stream_ts;
CREATE INDEX IF NOT EXISTS idx_requests_non_stream_ts
    ON requests(ts DESC, row_id DESC, log_cleared)
    WHERE is_stream = 0;

DROP INDEX IF EXISTS idx_requests_retry_ts;
CREATE INDEX IF NOT EXISTS idx_requests_retry_ts
    ON requests(ts DESC, row_id DESC, log_cleared)
    WHERE attempts > 1
       OR (attempt_details <> '' AND attempt_details <> '[]'
           AND (instr(attempt_details, '"retries":[{') > 0
             OR instr(attempt_details, '"notice":"') > 0));

DROP INDEX IF EXISTS idx_requests_sensitive_ts;
CREATE INDEX IF NOT EXISTS idx_requests_sensitive_ts
    ON requests(ts DESC, row_id DESC, log_cleared)
    WHERE sensitive_hits <> '' AND sensitive_hits <> '[]';

DROP INDEX IF EXISTS idx_requests_privacy_ts;
CREATE INDEX IF NOT EXISTS idx_requests_privacy_ts
    ON requests(ts DESC, row_id DESC, log_cleared)
    WHERE privacy_hits <> '' AND privacy_hits <> '[]';
