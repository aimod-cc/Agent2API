import * as React from 'react'
import { Badge, Button } from '@ui'
import { t } from '../i18n'
import type { AccountRecord } from './accounts-shared'
import { groupsOf, limiterHit, statesOf } from './accounts-limiter-model'

export function LimiterStatus({ account, onOpen }: { account: AccountRecord; onOpen: () => void }) {
  if (account.enabled === false || !limiterHit(account, undefined, 'any')) return null
  const states = statesOf(account)
  const groups = groupsOf(account)
  const hitSkip = groups.map((group, index) => ({ group, state: states[index] }))
    .filter(({ group, state }) => group.enabled && group.action === 'skip' && state?.hit)
  const hitDep = groups.map((group, index) => ({ group, state: states[index] }))
    .filter(({ group, state }) => group.enabled && group.action === 'deprioritize' && state?.hit)

  const active = hitSkip.length ? hitSkip : hitDep
  const isDeprioritizeOnly = hitSkip.length === 0 && hitDep.length > 0
  const all = active.some(({ state }) => state?.account)
  const models = [...new Set(active.flatMap(({ state }) => state?.models || []))]
  const timeReasons = active.flatMap(({ group, state }) =>
    group.conditions.map((cond, ci) => cond.metric === 'time_window' && state?.conditions[ci]?.hit ? state.conditions[ci].reason : '')
      .filter(Boolean))
  const pureTime = active.every(({ group }) => group.conditions.every(cond => cond.metric === 'time_window'))

  const label = isDeprioritizeOnly
    ? (pureTime ? t('时段降级') : t('最低顺位'))
    : pureTime
      ? (all || !models.length ? t('限制时段') : t('时段 · {n} 模型', { n: models.length }))
      : (all || !models.length ? t('规则跳过') : t('跳过 {n} 模型', { n: models.length }))

  const title = timeReasons.length
    ? `${timeReasons[0]}；${t('点击查看限制器')}`
    : isDeprioritizeOnly
      ? t('限制器已触发，当前排在路由末尾兜底；点击查看限制器')
      : all
        ? t('账号级条件组已触发；点击查看限制器')
        : t('仅跳过命中条件的模型，其他模型仍可转发；点击查看限制器')

  return <Button variant='ghost' size='xs' className='limiter-trigger-btn' onClick={onOpen} title={title}>
    <Badge variant={isDeprioritizeOnly ? 'secondary' : 'warning'} shape='tag' className='limiter-badge'>{label}</Badge>
  </Button>
}
