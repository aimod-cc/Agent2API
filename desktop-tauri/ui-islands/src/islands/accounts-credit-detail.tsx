/**
 * 余额格上的「积分明细」入口 —— 逐份积分包（面额 / 已用 / 剩余 + 领取 → 到期）。
 *
 * ── 为什么单开一个入口，而不是把这些家也塞进 usageDetail ──────
 * `usageDetail` 是**整套两行形态**（套餐徽标 + 读数按钮 + token 平铺行，CodeArts）：
 * 启用它会替掉余额格现在的样子。主额度桶那格是「套餐名 + 进度条 + 剩 x / 共 y」，
 * 换过去等于把进度条丢掉 —— 那正是这一列最值钱的一眼读数。所以本形态只**加**
 * 一个入口，各行原有的排版一个字不动：读数、悬停提示、进度条、徽章都还是原来的。
 *
 * ── 入口就是读数本身（与 CodeArts 那格同一套交互）────────────
 * 不做「读数 + 一个小箭头按钮」那种两件式：箭头只有十来个像素，是这一列里最难点
 * 中的东西（余额格一百多像素宽，鼠标还得先瞄过去）。这里照 CodeArts 的办法 ——
 * **整行读数就是按钮**（`.usage-toggle`：占满格子宽度并向两侧出血、悬停有底色、
 * caret 绝对定位不占布局宽度、点哪儿都开），两种格形态各配一个变体：
 *   * `sum`  单行读数形态（WorkBuddy 那类）：`.val` 居中，与 CodeArts 那格逐字同款；
 *   * `pool` 主额度桶形态（ZCode 那类，`usagePool` 主导的格子）：进度条与读数一起
 *     住在按钮里，左对齐（左边有进度条，居中会让条与读数分家）。
 *
 * ── 数据来源（后端契约 `credits[]`）──────────────────────────
 * 一行一份上游的积分包，多家字段逐键对齐（各家的行构造各在自己模块里，如
 * Trae：`trae::usage::credit_rows`；WorkBuddy：`billing::credit_packs_from`）：
 * ```text
 *   name          这一份是什么（上游的套餐名 / 商品名）
 *   total/used/remain   面额 / 已用 / 剩余（缺键 = 上游没给，不补 0）
 *   grantAt       领取（发放）时刻，毫秒
 *   startAt       生效（抵扣开始）时刻，毫秒 —— 发放时刻缺失时顶上左边那一半
 *   expireAt      到期时刻，毫秒
 *   unit          与主读数不同单位时才在（Trae 的套餐包 vs 积分包）
 *   daily         每日重置的包（到期字段对它是「今天 24 点」的意思）
 *   grantReason   WorkBuddy 的发放原因（官方活动 / 拉新奖励…），可无
 *   snapshot      钱包余额 / 计数器读数，不参与积分包的耗尽 / 到期分组
 *   balance       snapshot 的钱包余额（调用计数用 used），数字缺失时为 null
 * ```
 * 这里只读不猜：谁缺键谁就不显示那一段。`null` 与 `0` 的区别在这一层就得守住 ——
 * `Number(null) === 0`，把"没读到"当 0 会画出「剩 0 / 共 0」这种看起来像读到了的
 * 假读数（后端 module 头那条纪律，前端这边是它的最后一站）。
 *
 * ── 时间显示分两级 ──────────────────────────────────────────
 * 行上统一 `YYYY-MM-DD HH:mm`，保留年份以区分跨年度积分包；精确到秒的完整时刻
 * 放在悬停的 title 里。已过期的包不给"到期倒计时"，
 * 直接标「已过期」并压成灰字：一个负数天数和一句「已过期」是同一件事，后者好读。
 *
 * ── 花不出去的收在末尾，且默认折叠 ──────────────────────────
 * 能花的在前（照后端给的顺序：最近到期的排在先），**剩余 0 与已过期的**收进末尾
 * 那组「已用完 / 已过期」，默认收起、点表头展开（判据在 `CreditRow.spent`）。
 * 上游发得勤时这一列几十份、大半是花完的，混排的结果是"打开弹层先看到一堆没用的"。
 * 弹层**每次打开都从最上面开始**（初始焦点落在容器上，理由见 `initialFocus`），展开
 * 那组时把第一行新行带进一眼（见那段 layout effect）。
 */

import * as React from 'react'
import { Meter, Popover, PopoverContent, PopoverTrigger, Button, cn } from '@ui'
import { t } from '../i18n'
import { formatTime, numberText, type UsageEntry } from './accounts-shared'
import { creditPacksOf, snapshotReadingOf, usageUnitLabel, type UsageAggregate } from '../../../ui-shared/usage-readings'
import {
  creditExpiryLabel, creditExpiryRatioOf, creditExpirySummaryOf, creditExpiryText, creditExpiryUnitOf,
  expiringCreditOf, isCreditExpiringToday, type ExpiringCredit,
} from '../../../ui-shared/credit-expiry'
import {
  UsageDeltaChip, UsageFailurePopover, UsageInlineRightStatus, type UsageFeedbackState,
} from './accounts-usage-feedback'

/** 明细里的一行（`creditRowsOf` 的产物；渲染输入与 `usageDetailOf` 的行同形） */
export type CreditRow = {
  name: string
  /** 右侧读数：『剩 x / y [单位]』；一个数都读不到时给「—」 */
  view: string
  tone: 'ok' | 'warn' | 'bad' | 'muted'
  /** **剩余**百分比（条画的是剩余，与其余几处同向）；null = 不画条 */
  percent: number | null
  /** 「领取 … · 到期 …」那一行（两边都没有就 null） */
  window: string | null
  /** 悬停全文（完整时刻、来源、为什么没条 —— 界面上不放长句的原因） */
  title: string
  /**
   * 这一份还能不能花。两条判据：**剩余读到 0**（或已用 ≥ 总量）算耗尽，
   * **到期时刻已过**算作废 —— 对看盘的人来说「花不出去」是同一件事，
   * 都收进弹层末尾那组（见 `CreditDetailButton`）。
   *
   * 两种"看着像用完、其实没完"的必须留在主列表：**每日重置**的包明天回满
   * （`remain` 现在就是 0），**不限量**的（`-1` 哨兵）本来就花不完。
   *
   * **流水行恒为 false**（见 {@link CreditRow.amount}）：一笔已经发生的收支没有
   * "还能不能花"可言，一条 `-0.96` 的消耗也不是"用完了的积分包"。
   */
  spent: boolean
  /** 钱包余额 / 计数器快照，不表示一份会被耗尽或过期的积分包。 */
  snapshot?: boolean
  /**
   * 这一行是**流水一笔**（`record: true`）而不是积分包：有它时右侧读数是带符号
   * 的金额（`+1000` / `-0.96`），没有「剩 / 共」那套措辞、也不画比例条。
   *
   * 判据走**后端给的标记**而不是「有没有 total」这类形状探测：上游给一笔
   * 没有剩余概念的记录，和给一份没写面额的包，在形状上可以长得一样，
   * 只有产出它的那一端知道它是哪一种。
   */
  amount: number | null
  expiry: ExpiringCredit | null
}

/**
 * 数值字段 → number 或 null。
 *
 * 与 `usagePool` 的 `numberOrNull` 同一口径且同样不能省：`Number(null)` 是 0，
 * 照直转换会把「上游没给」变成「这个数是 0」。后端的 `credits[]` 已经缺键不写，
 * 这里是第二道闸。
 */
function numberOrNull(value: unknown): number | null {
  if (value === null || value === undefined || value === '') return null
  const parsed = Number(value)
  return Number.isFinite(parsed) ? parsed : null
}

function detailTime(value: number): string {
  const date = new Date(value)
  if (Number.isNaN(date.getTime())) return ''
  const pad = (part: number): string => String(part).padStart(2, '0')
  return `${date.getFullYear()}-${pad(date.getMonth() + 1)}-${pad(date.getDate())} ${pad(date.getHours())}:${pad(date.getMinutes())}`
}

/**
 * 行单位 → 界面文案。
 *
 * 后端 `credits[].unit` 是**口径名**（积分 / 额度），不是界面文案；主读数那一路
 * （`usageSummary` 的「可用 {value} {unit}」）也照原样显示，中文界面下两者一致。
 * 这里只把能翻译的两个过一遍词典，别让英文界面里冒出「额度」两个汉字
 * （其余取值原样透出 —— 认不出的口径宁显原名，与各家 `quota_meter_label`
 * 的回落同一取向）。
 */
function unitLabel(unit: string): string {
  return usageUnitLabel(unit, t)
}

/**
 * 读数文档 → 明细行（没有 `credits` 数组、或数组为空 → 空数组）。
 *
 * 顺序**照后端给的那份**：各家都在后端排好了（如 Trae 按最近到期在前、WorkBuddy
 * 按套餐优先级 + 到期升序；排序口径与各自的聚合读数同源）。前端再排一次只会让两处
 * 的口径分叉。
 */
export function creditRowsOf(entry: UsageEntry, now = Date.now()): CreditRow[] {
  const packs = creditPacksOf(entry)
  const defaultUnit = creditExpiryUnitOf(entry)
  return packs.map(pack => {
    const snapshot = snapshotReadingOf(pack, t, numberText)
    if (snapshot) {
      const window = snapshot.daily ? t('每日重置') : null
      return {
        name: snapshot.name,
        view: snapshot.view,
        tone: snapshot.tone,
        percent: null,
        window,
        title: [snapshot.name, snapshot.view, window].filter(Boolean).join(' · '),
        spent: false,
        snapshot: true,
        amount: null,
        expiry: null,
      }
    }
    const name = String(pack?.name || '').trim() || t('积分包')

    // ── 流水一笔：另一套读法（见 CreditRow.amount）──────────────
    // 右侧读数是**带符号的金额**，不是「剩 x / y」：一笔已经发生的收支没有
    // 剩余可言。符号必须留着 —— 取掉绝对值后，「获得 1000」与「消耗 1000」
    // 在屏幕上长得一模一样，而这一列恰恰就是靠符号读的。
    if (pack?.record === true) {
      const amount = numberOrNull(pack?.amount)
      const unit = String(pack?.unit || '').trim()
      const at = numberOrNull(pack?.at)
      const expireAt = numberOrNull(pack?.expireAt)
      const value = amount === null ? '—' : `${amount > 0 ? '+' : ''}${numberText(amount)}`
      const view = unit && value !== '—' ? `${value} ${unitLabel(unit)}` : value
      const parts: string[] = []
      if (at !== null && at > 0) parts.push(detailTime(at))
      if (expireAt !== null && expireAt > 0) {
        parts.push(expireAt <= now ? t('已过期') : t('{time} 到期', { time: detailTime(expireAt) }))
      }
      const remark = String(pack?.remark || '').trim()
      return {
        name,
        view,
        // 获得是这一列的"进项"，消耗不该抢同样的注意力；两者都不用红
        tone: amount !== null && amount < 0 ? 'muted' : 'ok',
        percent: null,
        window: parts.length ? parts.join(' · ') : null,
        title: [
          name,
          view,
          at !== null && at > 0 ? formatTime(at) : '',
          expireAt !== null && expireAt > 0
            ? t('到期 {time}', { time: formatTime(expireAt) })
            : '',
          remark,
        ].filter(Boolean).join(' · '),
        // 流水恒不进「已用完 / 已过期」那组（见 CreditRow.spent）
        spent: false,
        amount,
        expiry: null,
      }
    }

    const unit = String(pack?.unit || '').trim()
    const total = numberOrNull(pack?.total)
    const used = numberOrNull(pack?.used)
    const remain = numberOrNull(pack?.remain)
    const unlimited = pack?.unlimited === true
    const grantAt = numberOrNull(pack?.grantAt)
    const startAt = numberOrNull(pack?.startAt)
    const expireAt = numberOrNull(pack?.expireAt)
    const daily = pack?.daily === true
    const rolling = pack?.rolling === true
    const resetAt = numberOrNull(pack?.resetAt)
    const declaredPercent = numberOrNull(pack?.remainingPercent)
    const reason = String(pack?.grantReason || '').trim()
    const expired = expireAt !== null && expireAt > 0 && expireAt <= now

    // ── 读数 ────────────────────────────────────────────────
    // 「不限」写在读数里而不是画一个数：-1 那种哨兵值摆上屏会被读成"欠费"。
    // 单位贴在整串末尾（「剩 400 / 500 额度」），不夹在中间 —— 中间那一版读起来
    // 像「剩 400 额度 / 共 500 额度」的省略写法，数字与单位的归属全靠猜。
    // 三个数都过 `numberText`：上游给的是高精度浮点（`39.430000335` 这种），
    // 照直拼会把小数尾巴铺满弹层（口径见 accounts-shared 那个函数）。
    const hasTotal = total !== null && total > 0
    const amount = unlimited
      ? t('不限')
      : remain !== null
        ? hasTotal
          ? t('剩 {remaining} / {total}', { remaining: numberText(remain), total: numberText(total) })
          : t('剩 {remaining}', { remaining: numberText(remain) })
        : used !== null
          ? t('已用 {used}', { used: numberText(used) })
          : declaredPercent !== null
            ? t('剩余 {percent}%', { percent: Math.round(declaredPercent) })
            : '—'
    const view = !unlimited && unit && amount !== '—' ? `${amount} ${unitLabel(unit)}` : amount
    const percent = hasTotal && remain !== null
      ? Math.max(0, Math.min(100, (remain / total) * 100))
      : declaredPercent === null ? null : Math.max(0, Math.min(100, declaredPercent))

    // ── 还能不能花（分组用，见 CreditRow.spent）────────────────
    // 「用完」认两个读数：剩余读到 0；剩余读不到但「已用 ≥ 总量」也认 ——
    // 上游只给 used/total 的那一档同样答得出这个问题，不该因为缺 remain 就漏判。
    // 两者都读不到时**不猜**（宁留在主列表让人看见，也不凭空的把它折叠起来）。
    const exhausted = (remain !== null && remain <= 0)
      || (remain === null && used !== null && hasTotal && used >= total)
    const spent = !unlimited && !daily && !rolling && (exhausted || expired)

    // ── 领取 → 到期 ─────────────────────────────────────────
    // 左边那一半两个来源，**名字必须跟着来源变**：`grantAt`（上游的发放时刻）
    // 才叫「领取」；只剩 `startAt`（抵扣开始）时写「生效」—— 这两件事不能混称，
    // 缺了发放时刻就标成「领取」等于替上游编一个到手时间。
    const parts: string[] = []
    if (grantAt !== null && grantAt > 0) {
      parts.push(t('{time} 领取', { time: detailTime(grantAt) }))
    } else if (startAt !== null && startAt > 0) {
      parts.push(t('{time} 生效', { time: detailTime(startAt) }))
    }
    if (daily) {
      // 日额度包的「到期」是今天 24 点（周期边界），不是这笔钱作废 ——
      // 照「到期」写会让人以为额度明天就没了（实际是重置回满）
      parts.push(t('每日重置'))
    } else if (rolling && resetAt !== null && resetAt > 0) {
      parts.push(t('重置 {date}', { date: detailTime(resetAt) }))
    } else if (expireAt !== null && expireAt > 0) {
      parts.push(expired ? t('已过期') : t('{time} 到期', { time: detailTime(expireAt) }))
    }
    if (reason) parts.push(reason)

    // ── 语义色与悬停 ────────────────────────────────────────
    const tone: CreditRow['tone'] = expired || remain === 0
      ? 'muted'
      : percent !== null && percent < 20
        ? 'warn'
        : remain === null && used === null && !unlimited
          ? 'muted'
          : 'ok'
    const title = [
      name,
      view,
      grantAt !== null && grantAt > 0
        ? t('领取 {time}', { time: formatTime(grantAt) })
        : startAt !== null && startAt > 0
          ? t('生效 {time}', { time: formatTime(startAt) })
          : '',
      expireAt !== null && expireAt > 0
        ? (expired
          ? t('已过期（{time}）', { time: formatTime(expireAt) })
          : t('到期 {time}', { time: formatTime(expireAt) }))
        : '',
      daily ? t('每日重置（额度按周期回满，不是作废）') : '',
      reason,
      percent === null && remain !== null ? t('上游未给总量，画不出剩余比例') : '',
      used !== null && total !== null ? t('已用 {used} / 共 {total}', { used: numberText(used), total: numberText(total) }) : '',
    ].filter(Boolean).join(' · ')
    return {
      name, view, tone, percent, window: parts.length ? parts.join(' · ') : null, title, spent, amount: null,
      expiry: expiringCreditOf(pack, defaultUnit, now),
    }
  })
}

/** 明细弹层里的一行（视觉与 CodeArts 那份明细同一套类名，观感一致） */
function CreditRowView({ row, now }: { row: CreditRow; now: number }) {
  const soonToday = row.expiry ? isCreditExpiringToday(row.expiry.expireAt, now) : false
  return (
    <div className='usage-pop-row' title={row.title}>
      <div className='usage-pop-line'>
        <span className='usage-pop-name'>{row.name}</span>
        {row.expiry ? (
          <span className={`usage-pop-soon-tag${soonToday ? ' is-today' : ''}`}>
            {creditExpiryLabel(row.expiry.expireAt, t, now)}
          </span>
        ) : null}
        <span className={`usage-pop-view ${row.tone}`}>{row.view}</span>
      </div>
      {row.window ? <div className='usage-pop-window'>{row.window}</div> : null}
      {row.percent !== null ? (
        <Meter value={row.percent} variant={row.tone === 'ok' ? 'success' : row.tone === 'warn' ? 'warning' : 'muted'}
          className='mt-1.5' trackClassName='h-[3px]' aria-label={t('剩余 {percent}%', { percent: Math.round(row.percent) })} />
      ) : null}
    </div>
  )
}

/**
 * 读数本体即入口：整行可点，点开就是这份明细（交互与 CodeArts 那格同款）。
 *
 * `variant` 决定这一行长什么样（见文件头）：`sum` 是单行读数的居中形态
 * （`.usage-toggle` + `.val`，与 CodeArts 逐字同款），`pool` 是「进度条 + 读数」
 * 的桶形态（同一个 `.usage-toggle` 加 `.usage-pool-line` 把间距与对齐改回桶那套）。
 * `children` 就是原来的那点读数 DOM —— 读数怎么渲染仍由调用方（`UsageCell`）决定，
 * 这里只负责"把它变成按钮"。
 *
 * `subscriptionLine` 由调用方用 `subscriptionText` 拼好递进来（套餐 / 到期 /
 * 余量那一行）：那份措辞是悬停提示的既有产物，两处各写一份迟早会漂。
 */
export function CreditDetailButton({ rows, now, expiryUnit, subscriptionLine, aggregate, variant, kind, title, feedback, children }: {
  rows: CreditRow[]
  now: number
  expiryUnit: string
  subscriptionLine: string
  aggregate: UsageAggregate | null
  variant: 'sum' | 'pool'
  /** 语义档（ok / warn / …）：`.usage-toggle` 按它上色，与读数本来的档同一套 */
  kind: string
  /** 悬停提示（读数那份摘要，与没挂入口时逐字相同） */
  title: string
  /** 余额查询实时反馈态（单行盒内融合：查询中 / 排队 / 刚更新 / 失败右侧分栏） */
  feedback?: UsageFeedbackState
  children: React.ReactNode
}) {
  const [open, setOpen] = React.useState(false)
  const [spentOpen, setSpentOpen] = React.useState(false)
  const liveRows = rows.filter(row => !row.spent)
  const spentRows = rows.filter(row => row.spent)
  const detailLabel = rows.length > 0 && rows.every(row => row.snapshot) ? t('余额详情') : t('积分明细')
  const soonRows = liveRows.filter(row => row.expiry !== null)
  const restRows = liveRows.filter(row => row.expiry === null)
  const expiring = creditExpirySummaryOf(soonRows.flatMap(row => row.expiry ? [row.expiry] : []), now)
  const expiryText = creditExpiryText(expiring, t, numberText, expiryUnit)
  const hasSumSoon = variant === 'sum' && Boolean(expiryText.badge)
  const soonRatio = hasSumSoon
    ? creditExpiryRatioOf(expiring, aggregate && !aggregate.unlimited ? aggregate.remaining : null, expiryUnit)
    : null
  const soonToday = expiring.todayCount > 0
  // 细条至少保留 6% 可见暖色段，避免小额快到期在 3px 轨道上肉眼消失；无法算真比例时不画条。
  const visualSoonPercent = soonRatio === null ? null : Math.max(6, Math.min(100, soonRatio))
  const safePercent = visualSoonPercent === null ? null : Math.max(0, 100 - visualSoonPercent)
  const className = variant === 'pool'
    ? `usage-toggle usage-pool-line ${kind}`
    : hasSumSoon
      ? `usage-toggle usage-toggle-has-soon${visualSoonPercent !== null ? ' has-ratio' : ''} ${kind}`
      : `usage-toggle ${kind}`

  const boxRef = React.useRef<HTMLDivElement | null>(null)
  const attachBox = React.useCallback((node: HTMLDivElement | null) => {
    boxRef.current = node
    if (node) node.scrollTop = 0
  }, [])

  const initialFocus = React.useCallback(() => boxRef.current ?? null, [])

  React.useLayoutEffect(() => {
    if (!spentOpen) return
    const first = boxRef.current?.querySelector('.usage-pop-spent .usage-pop-row')
    if (first instanceof HTMLElement) first.scrollIntoView({ block: 'nearest' })
  }, [spentOpen])

  const popoverBody = (
    <PopoverContent align='center' sideOffset={6} className='w-[320px]' initialFocus={initialFocus}>
      <div className='usage-pop-credit' ref={attachBox} tabIndex={-1}>
        {subscriptionLine ? <div className='usage-pop-sub'>{subscriptionLine}</div> : null}
        {aggregate ? <div className='usage-pop-total'>
          <span className='k'>{aggregate.label}</span>
          <span className='v'>{aggregate.unlimited ? t('不限') : numberText(aggregate.remaining)}
            {!aggregate.unlimited && aggregate.unit ? <> <small>{aggregate.unit}</small></> : null}
          </span>
        </div> : null}
        <div className='usage-pop-group'>{detailLabel}</div>
        {expiring.count > 0 ? (
          <>
            <div className='usage-pop-soon'>
              <span>{expiryText.summary}</span>
              {expiryText.today ? <span>{expiryText.today}</span> : null}
            </div>
            {soonRows.map((row, index) => <CreditRowView key={`soon-${row.name}-${index}`} row={row} now={now} />)}
          </>
        ) : null}
        {restRows.map((row, index) => <CreditRowView key={`${row.name}-${index}`} row={row} now={now} />)}
        {spentRows.length > 0 ? (
          <div className='usage-pop-spent'>
            <Button size='default' variant='ghost'
              type='button'
              className='usage-pop-spent-head'
              aria-expanded={spentOpen}
              title={t('展开或收起（默认收起）')}
              onClick={() => setSpentOpen(value => !value)}
            >
              <span className='caret' aria-hidden />
              <span>{t('已用完 / 已过期')}</span>
              <span className='n'>{t('{count} 份', { count: spentRows.length })}</span>
            </Button>
            {spentOpen
              ? spentRows.map((row, index) => (
                <CreditRowView key={`spent-${row.name}-${index}`} row={row} now={now} />
              ))
              : null}
          </div>
        ) : null}
        {feedback?.lastSuccessAt ? (
          <div className='mt-2 border-t border-hairline pt-2 text-[10.5px] text-subtle'>
            {t('上次成功查询：{time}', { time: formatTime(feedback.lastSuccessAt) })}
          </div>
        ) : null}
      </div>
    </PopoverContent>
  )

  // 带查询反馈态的「单行盒内融合」形态（固定 36px 高度，零跳动）
  if (feedback && variant === 'sum') {
    const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
    const isQueued = feedback.phase === 'queued'
    const hasDelta = feedback.flashOk && feedback.settlement?.outcome === 'updated'
      && feedback.settlement.delta !== null && feedback.settlement.delta !== 0
    return (
      <div
        className={cn(
          'uq-pill-shell',
          hasSumSoon && visualSoonPercent !== null && 'has-soon-bar',
          isRunning && 'is-running',
          isQueued && 'is-queued',
          feedback.hasFailure && 'is-failed',
          feedback.flashOk && 'is-flash-ok',
          feedback.flashErr && 'is-flash-err',
        )}
      >
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger
            render={
              <button
                type='button'
                className='uq-pill-main'
                title={title}
                aria-label={detailLabel}
              />
            }
          >
            <span className={cn('uq-pill-val', kind)}>{children}</span>
            <UsageDeltaChip feedback={feedback} />
            {hasSumSoon && !hasDelta ? (
              <span className={cn('uq-pill-soon', soonToday && 'is-today')}>{expiryText.badge}</span>
            ) : null}
            <UsageInlineRightStatus feedback={feedback} showCaret />
            {hasSumSoon && visualSoonPercent !== null ? (
              <span className='uq-pill-soon-bar' aria-hidden='true'>
                {safePercent !== null && safePercent > 0 ? (
                  <span className='usage-soon-safe' style={{ width: `${safePercent}%` }} />
                ) : null}
                <span
                  className={cn('usage-soon-risk', soonToday && 'is-today', safePercent === 0 && 'is-full')}
                  style={{ width: `${visualSoonPercent}%` }}
                />
              </span>
            ) : null}
          </PopoverTrigger>
          {popoverBody}
        </Popover>
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
    )
  }

  // 带查询反馈态的「主额度桶」形态（零跳动，失败分栏内联于右侧）
  if (feedback && variant === 'pool') {
    const isRunning = feedback.phase === 'running' || feedback.phase === 'starting'
    return (
      <div
        className={cn(
          'uq-pool-shell',
          isRunning && 'is-running',
          feedback.hasFailure && 'is-failed',
          feedback.flashOk && 'is-flash-ok',
          feedback.flashErr && 'is-flash-err',
        )}
      >
        <Popover open={open} onOpenChange={setOpen}>
          <PopoverTrigger
            render={
              <button
                type='button'
                className='uq-pool-main'
                title={title}
                aria-label={detailLabel}
              />
            }
          >
            {children}
          </PopoverTrigger>
          {popoverBody}
        </Popover>
        {feedback.hasFailure ? (
          <UsageFailurePopover feedback={feedback} variant='segment' hasReading />
        ) : null}
        {isRunning ? (
          <div className='uq-shimmer-track' aria-hidden='true'>
            <div className='uq-shimmer-bar' />
          </div>
        ) : null}
      </div>
    )
  }

  return (
    <Popover open={open} onOpenChange={setOpen}>
      <PopoverTrigger
        render={<Button size='default' variant='ghost' type='button' className={className} title={title}
          aria-label={detailLabel} />}
      >
        {variant === 'pool' ? children : hasSumSoon ? (
          <span className='usage-soon-body'>
            <span className='usage-soon-head'>
              <span className='val'>{children}</span>
              <span className={`usage-toggle-soon${soonToday ? ' is-today' : ''}`}>{expiryText.badge}</span>
            </span>
            {visualSoonPercent !== null ? (
              <span className='usage-soon-track' aria-hidden='true'>
                {safePercent !== null && safePercent > 0 ? (
                  <span className='usage-soon-safe' style={{ width: `${safePercent}%` }} />
                ) : null}
                <span
                  className={`usage-soon-risk${soonToday ? ' is-today' : ''}${safePercent === 0 ? ' is-full' : ''}`}
                  style={{ width: `${visualSoonPercent}%` }}
                />
              </span>
            ) : null}
          </span>
        ) : <span className='val'>{children}</span>}
        <span className='caret' aria-hidden>▾</span>
      </PopoverTrigger>
      {popoverBody}
    </Popover>
  )
}
