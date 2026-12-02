-- 1. 签到记录：移除已冗余的旧单列索引，补齐按提供商 / 结果 / 来源筛选并按时间倒序分页的索引。
DROP INDEX IF EXISTS idx_checkin_records_ts;
DROP INDEX IF EXISTS idx_checkin_records_outcome;
DROP INDEX IF EXISTS idx_checkin_records_provider;
CREATE INDEX IF NOT EXISTS idx_checkin_records_provider_ts
  ON checkin_records(provider, ts DESC, row_id DESC);
CREATE INDEX IF NOT EXISTS idx_checkin_records_outcome_ts
  ON checkin_records(outcome, ts DESC, row_id DESC);
CREATE INDEX IF NOT EXISTS idx_checkin_records_source_ts
  ON checkin_records(source, ts DESC, row_id DESC);

-- 2. 请求日志：补齐按提供商筛选并按时间倒序分页的复合索引。
CREATE INDEX IF NOT EXISTS idx_requests_provider_ts
  ON requests(provider, ts DESC, row_id DESC);

-- 3. 网关 Key 用量台账：升级为覆盖索引，避免列表批量汇总与请求准入查询回表。
DROP INDEX IF EXISTS idx_api_key_usage_events_key_ts;
CREATE INDEX IF NOT EXISTS idx_api_key_usage_events_key_ts
  ON api_key_usage_events(key_id, ts, tokens, requests);

-- 4. 路由页实时流向 / 指标 / 回放：
--    - 升级 idx_requests_status 为复合倒序索引，覆盖在途请求筛选、陈旧在途清理与时间倒序；
--    - 补齐结束时间表达式索引，让近 5~60 分钟流向时间窗走范围查找而非全表扫描；
--    - 补齐含路由决策快照（route IS NOT NULL）的部分索引，加速路由回放与特殊路由最近命中。
DROP INDEX IF EXISTS idx_requests_status;
CREATE INDEX IF NOT EXISTS idx_requests_status
  ON requests(status, ts DESC, row_id DESC);
CREATE INDEX IF NOT EXISTS idx_requests_finished_ts
  ON requests(ts + CASE WHEN duration_ms > 0 THEN duration_ms ELSE 0 END, row_id DESC);
CREATE INDEX IF NOT EXISTS idx_requests_route_ts
  ON requests(ts DESC, row_id DESC) WHERE route IS NOT NULL;
CREATE INDEX IF NOT EXISTS idx_requests_route_model_ts
  ON requests(model COLLATE NOCASE, ts DESC, row_id DESC) WHERE route IS NOT NULL;
