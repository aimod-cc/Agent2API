-- 定时任务插件增加结构化安装来源（防串源劫持与第三方更新路由）
ALTER TABLE task_plugins ADD COLUMN source_info_json TEXT NOT NULL DEFAULT '';
