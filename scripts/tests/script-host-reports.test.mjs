import assert from "node:assert/strict"
import test from "node:test"
import { usageReport } from "../../desktop-tauri/src-tauri/server/src/server/core/plugin_host/script/host/reports.mjs"

test("usageReport extracts available and unit from formatted balance strings", () => {
  const meoo = usageReport({
    balance: "5,300 积分",
    windows: [
      { name: "订阅赠送", balance: 5000, unit: "积分" },
      { name: "登录赠送", balance: 300, unit: "积分" },
    ],
  }, "meoo")
  assert.equal(meoo.available, 5300)
  assert.equal(meoo.unit, "积分")
  assert.equal(meoo.availableView, "5,300 积分")
  assert.equal(meoo.balanceView, "5,300 积分")

  const plainPoints = usageReport({ balance: "5500 积分" }, "meoo")
  assert.equal(plainPoints.available, 5500)
  assert.equal(plainPoints.unit, "积分")

  const negative = usageReport({ balance: "-34 积分" }, "meoo")
  assert.equal(negative.available, -34)
  assert.equal(negative.unit, "积分")

  const usdPrefix = usageReport({ balance: "$12.50" }, "custom")
  assert.equal(usdPrefix.available, 12.5)
  assert.equal(usdPrefix.unit, "$")

  const negativeCurrency = usageReport({ balance: "-$12.50" }, "custom")
  assert.equal(negativeCurrency.available, -12.5)
  assert.equal(negativeCurrency.unit, "$")

  const usdSuffix = usageReport({ balance: "$12.50 USD" }, "custom")
  assert.equal(usdSuffix.available, 12.5)
  assert.equal(usdSuffix.unit, "USD")

  const numericString = usageReport({ balance: "1,234.5" }, "custom")
  assert.equal(numericString.available, 1234.5)
  assert.equal("unit" in numericString, false)
})

test("usageReport keeps numeric balance and explicit top-level unit behavior", () => {
  const bareNumber = usageReport({ balance: 5500 }, "meoo")
  assert.equal(bareNumber.available, 5500)
  assert.equal(bareNumber.availableView, "5500")
  assert.equal("unit" in bareNumber, false)

  const withExplicitUnit = usageReport({ balance: 5500, unit: "积分" }, "meoo")
  assert.equal(withExplicitUnit.available, 5500)
  assert.equal(withExplicitUnit.unit, "积分")

  const percentOnly = usageReport({ windows: [{ name: "5h", used: 20 }] }, "codex")
  assert.equal(percentOnly.available, null)
  assert.equal(percentOnly.unit, "%")
})

test("usageReport refuses ambiguous, ratio, percent, or magnitude-abbreviated balance strings", () => {
  const rejected = [
    "80%",
    "100 %",
    "50 percent",
    "50 / 100",
    "50/100 次",
    "5000 积分 · 500 赠送",
    "1亿 token",
    "5.2万 积分",
    "10k tokens",
    "2M credits",
    "无额度",
    "不限",
    "—",
    "",
    "+-$12",
    "1,2 积分",
  ]
  for (const balance of rejected) {
    const report = usageReport({ balance }, "test")
    assert.equal(report.available, null, `expected null available for ${JSON.stringify(balance)}`)
    assert.equal("unit" in report, false, `expected no unit for ${JSON.stringify(balance)}`)
    if (balance) assert.equal(report.availableView, balance)
  }
})
