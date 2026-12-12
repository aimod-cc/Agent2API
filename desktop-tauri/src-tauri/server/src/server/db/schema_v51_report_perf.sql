-- 升级报表覆盖索引：将 v49 引入的 stats_cleared 与热力图读取的 cost_usd 纳入 idx_requests_summary，
-- 并将 (is_test, stats_cleared, ts) 置于联合前缀，确保缓存命中率四窗口、近 24 小时趋势及
-- 区间热力图全部走纯索引范围扫描（USING COVERING INDEX），彻底避免回表。
DROP INDEX IF EXISTS idx_requests_summary;
CREATE INDEX idx_requests_summary ON requests(
  is_test, stats_cleared, ts, model, upstream_model, total_tokens, cache_read_tokens, prompt_tokens,
  completion_tokens, status, error, origin, cost_usd,
  is_stream, decode_tokens, decode_ms, decode_status, duration_ms, first_response_ms
);
