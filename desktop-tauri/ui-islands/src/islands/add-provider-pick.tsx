/**
 * Agent2API · 「添加账号」弹窗第 1 步：选提供商（账号类型分段 + 搜索 + 卡片网格）。
 *
 * 替换旧 add-provider-forms.js 的 providerCards / cardHtml / logoHtml / cardMeta /
 * renderProviderCards / newCardHtml 与 mountAddProviderUi 里注入的那段骨架。
 *
 * 卡片网格与卡片的类名（.add-provider-grid / .add-provider-card / .add-provider-logo…）
 * 原样保留：那是布局性的成套样式（四列网格 + 固定高度滚动 + 卡片三行排版），
 * 组件库没有对应件，重写成 Tailwind 只会把一份已经调好的像素预算再抄一遍。
 * 控件（分段、搜索框）走组件库。
 *
 * ── 「全部」段 ──────────────────────────────────────────────
 * 分段栏最前面一档「全部」（也是打开弹窗的默认段）：它把四个分类的卡片按
 * 分组带拼在同一屏里，搜索一次跨全部分类。解决的痛点很具体 —— 搜索框只过滤
 * 当前分段，用户在「API 模板」段搜 Cline、搜 Qoder 只会看到「没有匹配」，
 * 而要找的那家就在隔壁那段里。单分类段照旧保留：知道找哪一类时它才是最短
 * 路径，「全部」段每组的「只看这一类」就是把用户收回那条路径的入口。
 */

import * as React from 'react'
import { Alert, SearchInput, SegmentedControl, Button, Item } from '@ui'

import { isAddAccountProviderHidden } from '../../../ui-shared/provider-availability'
import { useAdvertisements, type Advertisement } from '../../../ui-shared/advertisements'
import { ProviderSponsorCards } from './add-provider-sponsor'
import { shared, accountProviderAvailable, type RuntimeProviderRecord } from './add-account-bridge'
import { presetOfProvider, providerPresetIcon, providerSiteLabel } from './add-provider-metadata'
import { useProviderIcon } from './provider-icon'
import { WORKBUDDY_PROVIDER } from './add-account-constants'
import { DIALOG_SEG_CLASS } from './dialog-segmented'
import { AddGroup } from './add-account-kit'
import { t } from '../i18n'
import { Empty } from '@ui'

/** 第 1 步的账号类型：全部 / Agent / Web / API 模板 / 已建 API / 导入 */
export type AccountType = 'all' | 'proxy' | 'web' | 'preset' | 'custom' | 'import'

export const TYPE_ALL: AccountType = 'all'
export const TYPE_PROXY: AccountType = 'proxy'
export const TYPE_WEB: AccountType = 'web'
export const TYPE_PRESET: AccountType = 'preset'
export const TYPE_CUSTOM: AccountType = 'custom'
export const TYPE_IMPORT: AccountType = 'import'

/**
 * 「全部」段里按顺序列出的分类：与分段栏一一对应（Agent / Web / API 模板 /
 * 已建 API），顺序也照抄分段栏 —— 两处顺序不一致的话，用户看到的「第几类」
 * 就对不上，读起来像两套分类。
 */
const GROUPED_TYPES: AccountType[] = [TYPE_PROXY, TYPE_WEB, TYPE_PRESET, TYPE_CUSTOM]

/**
 * 「导入」分段是否露出。当前 **false**：这一屏还没做完整，先从界面上收起来。
 *
 * 收的是入口、不是实现 —— 导入面板、后端 `/api/import/cc-switch` 与配套 CSS
 * 全部原样留着（见 add-provider-import.tsx），等这一屏补齐把这里改回 true 即可。
 * 关掉之后：分段不生成 → 到不了 TYPE_IMPORT → 面板不挂载、底部「导入所选」
 * 也不会被点亮，走的就是「用户从没点过这个分段」那条路径。
 */
export const IMPORT_SEGMENT_ENABLED = false

/** 预置家卡片的取值前缀（不是 provider id，只是卡片自己的标记） */
export const PRESET_CARD_PREFIX = 'preset:'
/** 「新建自定义提供商」那张卡片的取值（不是 provider id，只是卡片自己的标记） */
export const NEW_PROVIDER_CARD_ID = '__new__'

/** 分段值归一：未知取值按「Agent」处理。 */
export function typeValueOf(value: string): AccountType {
  if (value === TYPE_ALL) return TYPE_ALL
  if (value === TYPE_PRESET || value === TYPE_CUSTOM || value === TYPE_WEB) return value
  if (IMPORT_SEGMENT_ENABLED && value === TYPE_IMPORT) return TYPE_IMPORT
  return TYPE_PROXY
}

/**
 * 分类的展示名：分段栏的分段与「全部」段的分组带**共用这一份**。
 * 两处必须是同一个词 —— 带子上写着「API 模板」而分段里是别的叫法，用户就
 * 对不上「这是刚才那一档」。Agent / Web 是客户端自己的叫法（专名），不进词典。
 */
function typeLabelOf(type: AccountType): string {
  if (type === TYPE_ALL) return t('全部')
  if (type === TYPE_WEB) return 'Web'
  if (type === TYPE_PRESET) return t('API 模板')
  if (type === TYPE_CUSTOM) return t('已建 API')
  if (type === TYPE_IMPORT) return t('导入')
  return 'Agent'
}

const API_SUBSCRIPTION_PROVIDERS = ['claude-subscription', 'chatgpt-subscription', 'codex-subscription', 'copilot-subscription']

function isApiSubscriptionProvider(id: string): boolean {
  return API_SUBSCRIPTION_PROVIDERS.includes(id)
}

type CardItem = {
  id: string
  label: string
  count: number
  preset?: boolean
  sponsored?: boolean
  custom?: boolean
  icon?: string
  site?: string
  template?: string
  keywords?: string[]
}

/** 订阅入口只调整展示分类，继续使用真实提供商 ID 和原有登录流程。 */
function providerCards(accountType: AccountType, runtime: RuntimeProviderRecord[], counts: ReadonlyMap<string, number>, ads: readonly Advertisement[]): CardItem[] {
  const providers = shared().wbProviders
  if (accountType === TYPE_PRESET) {
    const liveAds = new Map(ads.filter(ad => ad.category === 'provider' && ad.presetKey).map(ad => [ad.presetKey, ad]))
    const presets = (shared().wbPresetProviders?.list || []).filter(preset => !preset.sponsored || liveAds.has(preset.key))
    const promoted = presets.filter(preset => liveAds.has(preset.key))
      .sort((left, right) => liveAds.get(left.key)!.order - liveAds.get(right.key)!.order)
    const ordinary = presets.filter(preset => !liveAds.has(preset.key))
    const cardsOf = (list: typeof presets): CardItem[] => list.map(preset => ({
      id: PRESET_CARD_PREFIX + preset.key,
      label: preset.name,
      count: 0,
      preset: true,
      sponsored: liveAds.has(preset.key),
      keywords: [preset.key, ...(preset.aliases || [])].filter(Boolean),
    }))
    const subscriptions: CardItem[] = API_SUBSCRIPTION_PROVIDERS.flatMap(id => {
      const item = runtime.find(item => item.id === id && item.loginAvailable !== false)
      return item ? [{ id, label: t(String(item.label || id)), count: Number(item.count) || 0 }] : []
    })
    return [...cardsOf(promoted), ...subscriptions, ...cardsOf(ordinary)]
  }
  if (accountType === TYPE_CUSTOM) {
    return (providers?.customList?.() || []).map(provider => {
      const preset = presetOfProvider(provider)
      return {
        id: provider.id,
        label: provider.name || provider.id,
        count: counts.get(provider.id) || 0,
        custom: true,
        icon: providerPresetIcon(provider),
        site: providerSiteLabel(provider.baseUrl),
        template: preset?.name,
        keywords: preset ? [preset.key, ...(preset.aliases || [])].filter(Boolean) : undefined,
      }
    })
  }
  const list = runtime
    .filter(item => !isAddAccountProviderHidden(String(item?.id || '')) && accountProviderAvailable(item.id || ''))
    .filter(item => !isApiSubscriptionProvider(String(item.id || '')))
    .filter(item => (item.category === 'web') === (accountType === TYPE_WEB))
  const labelOf = (id: string, fallback: string): string => {
    if (id === 'minimax-code') return t('MiniMax Code 国内版')
    if (id === 'minimax-code-global') return t('MiniMax Code 国际版')
    // 千问办公两版已由「提供商增强」插件实现，名字与插件注册表的 meta 逐字一致
    // （`千问办公 国内版` / `千问办公 国际版`）。这里仍然要覆盖一次：插件给的
    // label 是中文源串，只有走 t() 才会被词典翻成其余五种语言。
    if (id === 'qwenwork') return t('千问办公 国内版')
    if (id === 'qwenwork-intl') return t('千问办公 国际版')
    if (id === 'qwenwork-enterprise') return t('QwenWork 千问办公企业版')
    return t(fallback)
  }
  // 摘要为空**不再兜底放 WorkBuddy 一张**（2026-10 改）：
  // 以前那张兜底卡的理由是「弹窗不能因为一次状态未就绪就空着」，但本版本
  // 转发与账号实现全在插件里，没装插件时它点了必然 503 —— 兜底一张点不动的卡
  // 比空着更糟（用户以为功能坏了）。空列表的处置交给渲染处：显示
  // 「先去安装提供商插件包」，并给一个跳转入口。
  //
  // 目录未就绪时由 useAddAccountCatalog 补读；没有可用插件时不生成可点击的兜底家。
  const cards: CardItem[] = list.map(item => {
    const id = String(item.id || '')
    return {
      id,
      label: labelOf(id, String(item.label || item.id || '')),
      count: Number(item.count) || 0,
    }
  })
  const visible = cards
  for (const [primary, secondary] of [['workbuddy', 'workbuddy-intl'], ['autoclaw', 'autoclaw-intl']]) {
    const from = visible.findIndex(item => item.id === secondary)
    const to = visible.findIndex(item => item.id === primary)
    if (to >= 0 && from >= 0 && from !== to + 1) {
      const secondary = visible.splice(from, 1)[0]
      visible.splice(visible.findIndex(item => item.id === primary) + 1, 0, secondary)
    }
  }
  return visible
}

/** 卡片图标：收录过的家出真实图标（预置家问预置目录要），其余用首字母徽章 */
function Logo({ item }: { item: CardItem }): React.ReactElement {
  const fallback = item.id.startsWith(PRESET_CARD_PREFIX)
    ? shared().wbPresetProviders?.iconOf?.(item.id.slice(PRESET_CARD_PREFIX.length)) || ''
    : item.icon
  const { src: icon, onError } = useProviderIcon(item.id, fallback)
  if (icon) {
    return (
      <span className='add-provider-logo has-icon'>
        <img src={icon} alt='' loading='lazy' onError={onError} />
      </span>
    )
  }
  const initial = String(item.label || '?').trim().slice(0, 1).toUpperCase() || '?'
  return <span className='add-provider-logo'>{initial}</span>
}

function cardMeta(item: CardItem): string {
  if (item.preset) return t('使用模板新建提供商')
  if (item.custom) return item.count ? t('{n} 个账号，点击添加', { n: item.count }) : t('点击添加账号')
  return item.count ? t('{n} 个账号', { n: item.count }) : t('还没有账号')
}

const ProviderCard = React.memo(function ProviderCard({ item, onPick }: { item: CardItem; onPick: (id: string) => void }): React.ReactElement {
  return (
    <Item render={<Button variant='outline' />} variant='outline'
      className={`add-provider-card h-auto whitespace-normal text-left${item.sponsored ? ' is-sponsored' : ''}`}
      data-provider={item.id}
      title={[item.label, item.site, item.template].filter(Boolean).join(' · ')}
      role='option'
      onClick={() => onPick(item.id)}
    >
      <Logo item={item} />
      <span className='add-provider-info'>
        <span className='add-provider-name'>{item.label}</span>
        {item.site ? <span className='add-provider-meta'>{[item.site, item.template].filter(Boolean).join(' · ')}</span> : null}
        <span className='add-provider-meta'>{cardMeta(item)}</span>
      </span>
      <span className='add-provider-go'>›</span>
    </Item>
  )
})

/**
 * 「新建自定义提供商」卡：落在自定义块上，由那个块切到「新建」模式。
 * 说明文案短到一行（与其它卡片同宽）：「OpenAI / Anthropic 兼容」那层约束留给表单页去讲。
 */
function NewProviderCard({ onPick }: { onPick: (id: string) => void }): React.ReactElement {
  return (
    <Item render={<Button variant='dashed' />} variant='outline'
      className='add-provider-card is-new h-auto whitespace-normal text-left'
      data-provider={NEW_PROVIDER_CARD_ID}
      role='option'
      onClick={() => onPick(NEW_PROVIDER_CARD_ID)}
    >
      <span className='add-provider-logo is-new'>＋</span>
      <span className='add-provider-info'>
        <span className='add-provider-name'>{t('新建自定义提供商')}</span>
        <span className='add-provider-meta'>{t('接入一个兼容上游')}</span>
      </span>
      <span className='add-provider-go'>›</span>
    </Item>
  )
}

export type PickStepProps = {
  accountType: AccountType
  onAccountTypeChange: (value: AccountType) => void
  search: string
  onSearchChange: (value: string) => void
  onPick: (id: string) => void
  /** 摘要 / 自定义目录异步到位后的重画信号（值本身不参与渲染） */
  version: number
  /** 导入段：卡片网格与搜索整块收起（导入面板占同一块区域） */
  importing: boolean
  /** 导入面板（分段收起时不存在）：与卡片网格互斥显隐，占同一块位置 */
  importPanel?: React.ReactNode
}

export function PickStep({
  accountType,
  onAccountTypeChange,
  search,
  onSearchChange,
  onPick,
  version,
  importing,
  importPanel,
}: PickStepProps): React.ReactElement {
  const ads = useAdvertisements()
  const catalog = React.useMemo(() => {
    const counts = new Map<string, number>()
    for (const account of shared().wbApp?.getState?.()?.accounts?.accounts || []) {
      const provider = account.provider || WORKBUDDY_PROVIDER
      counts.set(provider, (counts.get(provider) || 0) + 1)
    }
    const runtime = shared().wbProviders?.all?.() || []
    return new Map(GROUPED_TYPES.map(type => [type, providerCards(type, runtime, counts, ads)]))
  }, [version, ads])
  const hasAgentCards = Boolean(catalog.get(TYPE_PROXY)?.length)
  const hasWebCards = Boolean(catalog.get(TYPE_WEB)?.length)
  const hiddenType = (accountType === TYPE_PROXY && !hasAgentCards)
    || (accountType === TYPE_WEB && !hasWebCards)
  const effectiveType = hiddenType ? (hasWebCards ? TYPE_WEB : TYPE_PRESET) : accountType
  const keyword = search.trim().toLowerCase()
  const filtered = React.useMemo(() => new Map(GROUPED_TYPES.map(type => [type,
    (catalog.get(type) || []).filter(item => !keyword
      || [item.label, item.site, item.template, ...(item.keywords || [])].filter(Boolean).join(' ').toLowerCase().includes(keyword)),
  ])), [catalog, keyword])
  // 有关键词时「新建」那张卡收起来 —— 用户在找的是一家。
  // 「全部」段里它住在「已建 API」组里当第一张（与单分类段的位置一致）
  const newCard = !keyword && (effectiveType === TYPE_CUSTOM || effectiveType === TYPE_ALL)
  const grouped = effectiveType === TYPE_ALL
  /** 这一屏的分组：单分类段只有自己那一组（不带分组带），「全部」段四组按分段栏的顺序排 */
  const groups = (grouped ? GROUPED_TYPES : [effectiveType]).map(type => ({
    type,
    label: typeLabelOf(type),
    items: filtered.get(type) || [],
  }))
  // 「全部」段：空组整组不出（连分组带一起收），否则找一类得先翻过几条空带子。
  // 唯一例外是「已建 API」—— 「新建自定义提供商」那张卡住在里面，它永远可达
  const shownGroups = groups.filter(group => group.items.length > 0
    || (group.type === TYPE_CUSTOM && newCard))
  const hit = shownGroups.flatMap(group => group.items)
  // 四个分类合起来命中多少家：「全部」那一档的计数徽标就是它（没搜索时即总家数）。
  // 徽标不只是装饰 —— 在「API 模板」段搜 Cline 时它显示 1，等于替「全部」喊了一声
  const hitCounts = new Map<AccountType, number>(GROUPED_TYPES
    .map(type => [type, filtered.get(type)?.length || 0]))
  const allHitCount = [...hitCounts.values()].reduce((sum, count) => sum + count, 0)
  // 当前分段里一家没有、别的分类里有：这正是「全部」段要解决的那件事，
  // 所以给一条提示把人送过去，而不是指望他自己想到去点「全部」。
  // 此分支下当前分段命中为 0，所以全量命中数就是「其它分类」的命中数
  const otherHitCount = keyword && !grouped && !hit.length ? allHitCount : 0
  // Agent 与 Web 只列出已加载且未暂停的提供商。

  return (
    // 分段与列表同一块：两者是同一个问题的两面（「给什么形态的上游加账号」→
    // 「给哪一家加」），分两块带边框会让人以为是两个独立步骤。
    // 分组名走 AddGroup 的 label（挂在方框外面），框内第一行是分段 + 搜索。
    <AddGroup label={t('选择提供商')}>
      {/* 分段与搜索同一行：左边选形态，右边是这一屏的过滤器 */}
      <div className='add-pick-row' style={importing ? { display: 'none' } : undefined}>
        <SegmentedControl
          aria-label={t('账号类型')}
          className={DIALOG_SEG_CLASS}
          options={[
            // 默认落在「全部」：搜索一次跨全部分类，不必先猜自己该进哪一段
            { value: TYPE_ALL, label: typeLabelOf(TYPE_ALL), count: allHitCount },
            // Agent 段只在内置家真的存在时出现（判据见 hasAgentCards）
            ...(hasAgentCards ? [{ value: TYPE_PROXY, label: typeLabelOf(TYPE_PROXY), count: hitCounts.get(TYPE_PROXY) }] : []),
            ...(hasWebCards ? [{ value: TYPE_WEB, label: typeLabelOf(TYPE_WEB), count: hitCounts.get(TYPE_WEB) }] : []),
            { value: TYPE_PRESET, label: typeLabelOf(TYPE_PRESET), count: hitCounts.get(TYPE_PRESET) },
            { value: TYPE_CUSTOM, label: typeLabelOf(TYPE_CUSTOM), count: hitCounts.get(TYPE_CUSTOM) },
            // 「导入」分段暂时收起（见 IMPORT_SEGMENT_ENABLED）：整段不生成
            ...(IMPORT_SEGMENT_ENABLED ? [{ value: TYPE_IMPORT, label: typeLabelOf(TYPE_IMPORT) }] : []),
          ]}
          value={effectiveType}
          onValueChange={value => onAccountTypeChange(typeValueOf(value))}
        />
        <span id='add-search-wrap' className='add-provider-search ml-auto max-w-[340px] min-w-0 flex-[1_1_200px]'>
          <SearchInput
            id='add-provider-search'
            placeholder={t('搜索提供商…')}
            aria-label={t('搜索提供商')}
            value={search}
            onValueChange={onSearchChange}
          />
        </span>
      </div>
      {/* 跨分类命中提示：拦在卡片网格上方（不进滚动区），点一下直接切到「全部」 */}
      {otherHitCount > 0 ? (
        <Alert className='flex items-center gap-3'>
          <span>
            {t('当前分类里没有「{keyword}」，其它分类有 {n} 个匹配', {
              keyword: search.trim(),
              n: otherHitCount,
            })}
          </span>
          <Button size='sm' variant='outline' type='button' className='add-provider-hint-go'
            onClick={() => onAccountTypeChange(TYPE_ALL)}>
            {t('看全部匹配')}
          </Button>
        </Alert>
      ) : null}
      {/* 导入面板插在卡片网格的位置上（与网格互斥显隐），放在网格之前 ——
          两屏内容同一块区域，滚动位置也就跟着换，不会串 */}
      {importPanel}
      <div
        className='add-provider-grid'
        id='add-provider-grid'
        role='listbox'
        aria-label={t('选择要添加账号的提供商')}
        style={importing ? { display: 'none' } : undefined}
      >
        {shownGroups.map(group => (
          // 分组带是通栏的一格（grid-column: 1/-1），卡片仍是同级网格项 ——
          // 包一层 Fragment 而不是 wrapper，列宽才不会被多包的一层打乱
          <React.Fragment key={group.type}>
            {grouped ? (
              <div className='add-provider-band' role='group' aria-label={group.label}>
                <span className='add-provider-band-name'>{group.label}</span>
                {group.items.length ? (
                  // 复用语料里现成的「{count} 家」（插件页的包内家数）：同一个读数
                  // 在两处必须是同一句话，新造一条键只会多一份要翻译的空值
                  <span className='add-provider-band-stat'>{t('{count} 家', { count: group.items.length })}</span>
                ) : null}
                <span className='add-provider-band-fill' />
                <Button size='xs' variant='ghost' type='button' className='add-provider-band-only'
                  onClick={() => onAccountTypeChange(group.type)}>
                  {t('只看这一类')}
                </Button>
              </div>
            ) : null}
            {newCard && group.type === TYPE_CUSTOM ? <NewProviderCard onPick={onPick} /> : null}
            {group.items.map(item => <ProviderCard key={item.id} item={item} onPick={onPick} />)}
            {group.type === TYPE_PRESET ? <ProviderSponsorCards onPick={onPick} keyword={keyword} /> : null}
          </React.Fragment>
        ))}
        {!hit.length && keyword ? (
          <Empty className='add-provider-empty'>{t('没有匹配「{keyword}」的提供商', { keyword: search.trim() })}</Empty>
        ) : null}
        {/* 一个都没有、也没在搜索、也没有「新建自定义提供商」= 还没装插件包。这是
            **正常状态**（本版本的转发与账号实现都在插件里），所以文案要指路而不是
            报错；给一个直达插件页的按钮，省得用户自己去左侧菜单找。
            「全部」段同样走这一条：四类都空而插件没装时，那一屏什么都没有。 */}
        {!hit.length && !newCard && !keyword
          && (effectiveType === TYPE_PROXY || effectiveType === TYPE_ALL) ? (
            <Empty className='add-provider-empty'>
              <p className='mb-2'>{t('请安装并启用对应的提供商插件；列表为空时请刷新后重试。')}</p>
              <Button size='default' variant='ghost'
                type='button'
                className='text-primary underline underline-offset-2'
                onClick={() => shared().wbApp?.showPage?.('plugins')}
              >
                {t('去安装提供商插件包')}
              </Button>
            </Empty>
          ) : null}
      </div>
    </AddGroup>
  )
}
