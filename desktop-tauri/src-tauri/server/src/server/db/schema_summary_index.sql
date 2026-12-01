-- 覆盖 cache_report 的趋势查询与缓存窗口聚合，包括来源筛选。
-- 替换旧定义，存量库与新库都通过 schema v40 执行一次。
-- 先匹配 is_test = 0，再按 ts 范围扫描，来源筛选也可直接在索引内完成。
DROP INDEX IF EXISTS idx_requests_summary;
CREATE INDEX idx_requests_summary ON requests(
  is_test, ts, model, upstream_model, total_tokens, cache_read_tokens, prompt_tokens,
  completion_tokens, status, error, origin
);
