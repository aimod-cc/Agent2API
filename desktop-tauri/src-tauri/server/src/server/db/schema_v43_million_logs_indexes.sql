-- ── 版本 43：百万级「日志」与「请求日志」索引体系 ─────────────────────────────
-- 配合后端 SQL 下推、延迟关联与局部分项计数，确保百万行规模下首页首屏、翻页、
-- 自动刷新轮询与未读角标均为毫秒级索引命中，避免全表扫描与临时排序。
--
-- 注：`ALTER TABLE logs ADD COLUMN routine ...` 与存量行补齐由 Rust 迁移函数
-- `v43_upgrade_logs_and_indexes` 在执行本文件前完成，以便局部索引一次成型。

-- ── 1. 系统日志（logs）────────────────────────────────────────────────────────
DROP INDEX IF EXISTS idx_logs_ts;
DROP INDEX IF EXISTS idx_logs_level;
DROP INDEX IF EXISTS idx_logs_category;

-- 覆盖时间窗统计 / 保留期清理 / 按时间正倒序分页
CREATE INDEX IF NOT EXISTS idx_logs_ts_id
    ON logs(ts DESC, id DESC, level, routine);

-- 按级别倒序分页 / debug 保留期清理 / level_capacity 裁剪 / 级别+ID 未读统计
CREATE INDEX IF NOT EXISTS idx_logs_level_id
    ON logs(level, id DESC);
CREATE INDEX IF NOT EXISTS idx_logs_level_ts_id
    ON logs(level, ts DESC, id DESC);

-- 按分类（来源）倒序分页与时间窗过滤
CREATE INDEX IF NOT EXISTS idx_logs_category_id
    ON logs(category, id DESC);
CREATE INDEX IF NOT EXISTS idx_logs_category_ts_id
    ON logs(category, ts DESC, id DESC);

-- 全量 stats 覆盖索引（零回表统计各级别/分类及例行计数）
CREATE INDEX IF NOT EXISTS idx_logs_level_category_routine
    ON logs(level, category, routine);

-- 默认「重要事件」视图局部索引（跳过绝大多数 debug 与例行心跳日志，极小体积）
CREATE INDEX IF NOT EXISTS idx_logs_important_id
    ON logs(id DESC, level)
    WHERE level <> 'debug' AND routine = 0;
CREATE INDEX IF NOT EXISTS idx_logs_important_level_id
    ON logs(level, id DESC)
    WHERE level <> 'debug' AND routine = 0;
CREATE INDEX IF NOT EXISTS idx_logs_important_ts_id
    ON logs(ts DESC, id DESC, level)
    WHERE level <> 'debug' AND routine = 0;

-- ── 2. 模型请求日志（requests）────────────────────────────────────────────────
-- 时间倒序对齐 (ts DESC, row_id DESC)，避免 ORDER BY ts DESC, row_id DESC 反向或二次排序
DROP INDEX IF EXISTS idx_requests_ts;
CREATE INDEX IF NOT EXISTS idx_requests_ts
    ON requests(ts DESC, row_id DESC);

-- 客户端与网关 Key 筛选倒序对齐
DROP INDEX IF EXISTS idx_requests_client_ts;
CREATE INDEX IF NOT EXISTS idx_requests_client_ts
    ON requests(client, ts DESC, row_id DESC);

DROP INDEX IF EXISTS idx_requests_api_key_ts;
CREATE INDEX IF NOT EXISTS idx_requests_api_key_ts
    ON requests(api_key_source, api_key_id, ts DESC, row_id DESC);

-- 在途请求（status = 0）改为局部索引：从全量表缩减为极小热集，且避免 status='ok' 误用
DROP INDEX IF EXISTS idx_requests_status;
CREATE INDEX IF NOT EXISTS idx_requests_status
    ON requests(status, ts DESC, row_id DESC)
    WHERE status = 0;

-- 模型双字段（model / upstream_model）各自独立索引 + top-K UNION
CREATE INDEX IF NOT EXISTS idx_requests_model_ts
    ON requests(model, ts DESC, row_id DESC);
CREATE INDEX IF NOT EXISTS idx_requests_upstream_model_ts
    ON requests(upstream_model, ts DESC, row_id DESC);

-- 成功 / 失败局部索引（失败索引同时服务角标未读统计与 status=error 筛选）
CREATE INDEX IF NOT EXISTS idx_requests_ok_ts
    ON requests(ts DESC, row_id DESC)
    WHERE status >= 200 AND status < 300 AND error IS NULL;
CREATE INDEX IF NOT EXISTS idx_requests_failed_ts
    ON requests(ts DESC, row_id DESC)
    WHERE status <> 0 AND (status < 200 OR status >= 300 OR error IS NOT NULL);

-- 非流式与三类网关事件（重度稀疏特征）局部索引：服务筛选与分项统计秒级计数
CREATE INDEX IF NOT EXISTS idx_requests_non_stream_ts
    ON requests(ts DESC, row_id DESC)
    WHERE is_stream = 0;
CREATE INDEX IF NOT EXISTS idx_requests_retry_ts
    ON requests(ts DESC, row_id DESC)
    WHERE attempts > 1
       OR (attempt_details <> '' AND attempt_details <> '[]'
           AND (instr(attempt_details, '"retries":[{') > 0
             OR instr(attempt_details, '"notice":"') > 0));
CREATE INDEX IF NOT EXISTS idx_requests_sensitive_ts
    ON requests(ts DESC, row_id DESC)
    WHERE sensitive_hits <> '' AND sensitive_hits <> '[]';
CREATE INDEX IF NOT EXISTS idx_requests_privacy_ts
    ON requests(ts DESC, row_id DESC)
    WHERE privacy_hits <> '' AND privacy_hits <> '[]';
