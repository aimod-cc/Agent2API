-- 覆盖 cache_report 的近 24 小时趋势查询（含流式输出速度测算列）与缓存窗口聚合。
-- 替换 v40 的旧定义，存量库与新库都通过 schema v48 执行一次。
-- 先匹配 is_test = 0，再按 ts 范围扫描，来源筛选与速度字段读取均可直接在索引内完成，避免逐行回表。
DROP INDEX IF EXISTS idx_requests_summary;
CREATE INDEX idx_requests_summary ON requests(
  is_test, ts, model, upstream_model, total_tokens, cache_read_tokens, prompt_tokens,
  completion_tokens, status, error, origin,
  is_stream, decode_tokens, decode_ms, decode_status, duration_ms, first_response_ms
);
