# 提供商额度快照只读 API

`GET /v1/quota` 按提供商汇总 Agent2API **已经采集的**额度快照。调用它不会刷新账号，也不会向上游发起余额查询。

## 开启接口

该接口默认关闭。管理配置走与其他 `/api/*` 设置接口相同的管理鉴权：

```bash
curl -X PUT "$AGENT2API_ORIGIN/api/quota" \
  -H "Authorization: Bearer $AGENT2API_ADMIN_KEY" \
  -H 'Content-Type: application/json' \
  -d '{"quotaApiEnabled":true}'
```

使用相同的管理鉴权调用 `GET /api/quota` 可读取开关。两者均返回标准管理端信封，状态在 `data.quotaApiEnabled` 中；值必须是布尔值，写盘失败会记录日志。

接口开启并不等于浏览器跨域访问也开启。需要跨域的浏览器客户端仍须单独使用现有的「安全 → 网关跨域访问」开关。

## 读取缓存快照

```bash
curl "$AGENT2API_ORIGIN/v1/quota" -H "Authorization: Bearer $AGENT2API_KEY"
# 也支持 x-api-key 请求头。
```

无论功能是否启用，都必须先通过网关 API Key 鉴权。持有有效 Key 但未开启功能时返回 HTTP 403，机器可读错误码为 `quota_api_disabled`。返回内容同时受 Key 的提供商和账号权限过滤。环境变量 Key 若没有范围限制，则不按提供商过滤，但 `quotaApiEnabled` 仍默认关闭。

读取本接口不消耗 Key 的模型调用次数，也不占用模型并发名额。只有已配置、已启用、持有凭据、非访客且可路由的账号才进入统计。

## 返回格式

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

| 字段 | 含义 |
|---|---|
| `remaining` | 仅当纳入统计的每个账号都有量纲兼容的有限读数时才求和；否则为 `null`，不把部分账号之和冒充完整余量。 |
| `total` | 仅当每个读数都有来自同一明确主来源的可靠正数总量时才求和；否则为 `null`。 |
| `unit` | 可确定的共享单位。仅 `credit`/`credits`/`积分` 按同义词处理，其他单位必须完全相同。 |
| `ratio` | `remaining / total` 并限制在 [0, 1]。缺少可靠的聚合余量或总量时为 `null`。 |
| `updatedAt` | 有效输入中最近一次成功读数的时间，Unix 毫秒时间戳；没有则为 `null`。 |
| `accounts` | Key 可见范围内，已启用、持有凭据、非访客且可见的账号数。 |
| `accountsWithReading` | 有可用有限缓存读数的账号数。 |
| `stale` | 缺少/无效读数、最近查询失败并保留旧读数，或额度查询配置已变更时为 true。不单独按时间设置过期阈值。 |

不会把积分包、滚动窗口、重叠来源、无限额、本地估算或显式空读数拼起来臆造总量或百分比。缺失值绝不按零处理。

响应只含提供商级别的数字与元数据，不返回账号 ID/名称、凭据、订阅 ID、原始上游响应、请求 ID、诊断信息或上游错误文本。
