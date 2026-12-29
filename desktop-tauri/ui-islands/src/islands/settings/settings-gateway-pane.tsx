import * as React from 'react'
import { Button, Card, CardContent, Input, SegmentedControl } from '@ui'
import { t } from '../../i18n'
import { target } from '../desktop-connection'
import {
  ACCOUNT_QUEUE_FIELDS,
  DEBUG_MODE_OPTIONS,
  IMAGE_COMPRESS_FIELDS,
  NOTES,
  STATES,
  TIPS,
  TIMEOUT_FIELDS,
  UPSTREAM_QUEUE_FIELDS,
  modelsDevStateText,
  type DebugModeLevel,
} from '../settings-model'
import {
  clearStreamKeepaliveError,
  refreshDebug,
  refreshDeveloperRoleCompat,
  refreshImageCompress,
  refreshModelsDev,
  refreshQueue,
  refreshReasoningCollapse,
  refreshTimeouts,
  reloadStreamKeepalive,
  saveDebug,
  saveDeveloperRoleCompat,
  saveImageCompressEnabled,
  saveImageCompressField,
  saveModelsDev,
  saveQueueField,
  saveReasoningCollapse,
  saveStreamKeepalive,
  saveTimeoutField,
  type DebugState,
  type SettingsSnapshot,
} from '../settings-state'
import { PromptSettingsPanel } from '../../../../ui-shared/settings-prompt-panel'
import { ClientIdentificationPanel } from '../../../../ui-shared/client-identification-panel'
import { promptRulesApi } from '../settings-prompt-api'
import { clientIdentificationApi } from '../settings-client-identification'
import { NetworkAccessPanel } from '../settings-network-access'
import { UsageSchedulePanel } from '../settings-usage-schedule'
import { WebToolsPanel } from '../settings-web-tools'
import { SafeguardsPanel } from '../settings-safeguards'
import {
  NumberRow,
  PanelHead,
  RefreshButton,
  StatusBadge,
  SwitchRow,
  numericBadge,
} from './settings-primitives'

/* ─── 网关分类 ─────────────────────────────── */

function PromptPanel({ snap }: { snap: SettingsSnapshot }) {
  return <PromptSettingsPanel api={promptRulesApi} t={t} active={snap.category === 'gateway'} />
}

/** 调试模式的状态行：条数只在后端给了两个整数时才提 */
function debugStateText(debug: DebugState): string {
  if (debug.status === 'loading') return STATES.appLoading
  if (debug.status === 'unavailable') return STATES.debugUnavailable
  const stored = debug.count !== null && debug.limit !== null
    ? t('已保存 {count} / {limit} 条报文（超出后丢弃最旧的）。', { count: debug.count, limit: debug.limit })
    : ''
  if (debug.mode === 'errors_only') {
    return `${STATES.debugErrorsOnly}${stored}${t('凭据类请求头已脱敏。')}`
  }
  if (debug.mode === 'all') {
    return `${STATES.debugOn}${stored}${t('凭据类请求头已脱敏。')}`
  }
  return STATES.debugOff
}

function debugBadge(debug: DebugState): React.ReactNode {
  if (debug.status === 'loading') return <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>
  if (debug.status === 'unavailable') return <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
  if (debug.mode === 'errors_only') return <StatusBadge tone='ok'>{t('仅错误')}</StatusBadge>
  if (debug.mode === 'all') return <StatusBadge tone='ok'>{t('全部')}</StatusBadge>
  return <StatusBadge tone='idle'>{t('已关闭')}</StatusBadge>
}

/* ─── 重试 / 超时分类（从「网关」拆出的两个独立菜单）── */

/** 请求超时（拆出理由见 settings-model 的 CATEGORIES 说明） */
function TimeoutPane({ snap }: { snap: SettingsSnapshot }) {
  return (
    <Card render={<section />} className='panel'>
      <PanelHead
        title={t('请求超时')}
        tip={TIPS.timeouts}
        badge={numericBadge(snap.timeouts)}
        actions={<RefreshButton id='btn-timeouts-refresh' onClick={() => void refreshTimeouts()} />}
      />
      <CardContent className='panel-body'>
        <div className='retention-list'>
          {TIMEOUT_FIELDS.map(field => (
            <NumberRow
              key={field.key}
              field={field}
              value={snap.timeouts.values?.[field.key] ?? null}
              disabled={snap.busy === 'timeouts'}
              onCommit={raw => saveTimeoutField(field, raw)}
            />
          ))}
        </div>
        <div className='hint retention-note'>{NOTES.timeouts}</div>
      </CardContent>
    </Card>
  )
}

/* ─── 网关分类 ─────────────────────────────── */

function StreamKeepalivePanel({ snap }: { snap: SettingsSnapshot }) {
  const state = snap.streamKeepalive
  const busy = snap.busy === 'streamKeepalive'
  const [draft, setDraft] = React.useState(String(state.seconds))
  React.useEffect(() => { setDraft(String(state.seconds)) }, [state.seconds, state.status])
  const seconds = Number(draft)
  const valid = Number.isInteger(seconds) && seconds >= state.min && seconds <= state.max
  return (
    <Card render={<section />} className='panel'>
      <PanelHead
        title={t('心跳保活')}
        tip={TIPS.streamKeepalive}
        badge={state.status === 'ready'
          ? <StatusBadge tone={state.enabled ? 'ok' : 'idle'}>{state.enabled ? t('已开启') : t('已关闭')}</StatusBadge>
          : state.status === 'unavailable'
            ? <StatusBadge tone='bad'>{t('读取失败')}</StatusBadge>
            : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
        actions={<Button id='btn-stream-keepalive-reload' variant='outline' disabled={busy || state.status === 'loading'} onClick={() => void reloadStreamKeepalive()}>{t('重新读取')}</Button>}
      />
      <CardContent className='panel-body'>
        <div className='retention-list'>
          <SwitchRow
            id='settings-stream-keepalive'
            label={t('启用流式心跳保活')}
            tip={TIPS.streamKeepalive}
            checked={state.enabled}
            disabled={busy || state.status !== 'ready'}
            onCheckedChange={next => { clearStreamKeepaliveError(); void saveStreamKeepalive({ enabled: next }) }}
          />
          <div className='flex flex-wrap items-center gap-2'>
            <Input
              id='settings-stream-keepalive-seconds'
              className='w-[110px] font-mono text-[13px]'
              type='number'
              min={state.min}
              max={state.max}
              aria-label={t('心跳间隔')}
              value={draft}
              disabled={busy || state.status !== 'ready'}
              onChange={event => { clearStreamKeepaliveError(); setDraft(event.target.value) }}
            />
            <span className='text-muted-foreground'>{t('秒')}</span>
            <Button disabled={busy || state.status !== 'ready' || !valid || seconds === state.seconds}
              onClick={() => void saveStreamKeepalive({ seconds })}>{t('保存')}</Button>
          </div>
        </div>
        {state.saveError ? <div className='hint text-destructive' role='alert'>{state.saveError}</div> : null}
        <div className='hint retention-note'>
          {t('静默超过该时长时：SSE 发送 `: keepalive` 注释行，WebSocket 发送 Ping 帧，不进入业务事件。范围 {min}~{max} 秒。', { min: state.min, max: state.max })}
        </div>
      </CardContent>
    </Card>
  )
}


export function GatewayPane({ snap }: { snap: SettingsSnapshot }) {
  return (
    <>
      {!target() && <NetworkAccessPanel snap={snap} />}
      {/* 图片兼容已搬到「路由 → 特殊请求路由 → 图片兼容」 */}
      <ClientIdentificationPanel api={clientIdentificationApi} t={t} active={snap.category === 'gateway'} />
      <UsageSchedulePanel active={snap.category === 'gateway'} />
      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('排队等待')}
          tip={TIPS.queue}
          badge={numericBadge(snap.queue)}
          actions={<RefreshButton id='btn-queue-refresh' onClick={() => void refreshQueue()} />}
        />
        <CardContent className='panel-body'>
          <div className='text-[12.5px] font-medium text-foreground mb-1.5'>{t('本地账号并发排队')}</div>
          <div className='retention-list'>
            {ACCOUNT_QUEUE_FIELDS.map(field => (
              <NumberRow
                key={field.key}
                field={field}
                value={snap.queue.values?.[field.key] ?? null}
                disabled={snap.busy === 'queue'}
                onCommit={raw => saveQueueField(field, raw)}
              />
            ))}
          </div>
          <div className='hint retention-note'>{NOTES.accountQueue}</div>
          <div className='text-[12.5px] font-medium text-foreground mt-4 mb-1.5'>{t('上游排队制等待')}</div>
          <div className='retention-list'>
            {UPSTREAM_QUEUE_FIELDS.map(field => (
              <NumberRow
                key={field.key}
                field={field}
                value={snap.queue.values?.[field.key] ?? null}
                disabled={snap.busy === 'queue'}
                onCommit={raw => saveQueueField(field, raw)}
              />
            ))}
          </div>
          <div className='hint retention-note'>{NOTES.queue}</div>
        </CardContent>
      </Card>

      <TimeoutPane snap={snap} />

      <StreamKeepalivePanel snap={snap} />
      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('图片压缩')}
          tip={TIPS.imageCompress}
          badge={snap.imageCompress.status === 'unavailable'
            ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
            : <StatusBadge tone={snap.imageCompress.enabled ? 'ok' : 'idle'}>
                {snap.imageCompress.enabled ? t('已开启') : t('已关闭')}
              </StatusBadge>}
          actions={<RefreshButton id='btn-image-compress-refresh' onClick={() => void refreshImageCompress()} />}
        />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-image-compress'
              label={t('转发前压缩对话里内嵌的大图（只改发给上游的副本，生图与图片编辑不受影响）')}
              checked={snap.imageCompress.enabled}
              // 读到后端值之前不许切（与 developerRoleCompat 同一取舍）
              disabled={snap.imageCompress.status !== 'ready' || snap.busy === 'imageCompress'}
              onCheckedChange={next => void saveImageCompressEnabled(next)}
            />
          </div>
          <div className='retention-list'>
            {IMAGE_COMPRESS_FIELDS.map(field => (
              <NumberRow
                key={field.key}
                field={field}
                value={snap.imageCompress.values?.[field.key] ?? null}
                disabled={snap.busy === 'imageCompress'}
                onCommit={raw => saveImageCompressField(field, raw)}
              />
            ))}
          </div>
          <div className='hint retention-note'>{NOTES.imageCompress}</div>
        </CardContent>
      </Card>

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('models.dev 模型元数据')}
          tip={TIPS.modelsDev}
          badge={snap.modelsDev.status === 'ready'
            ? <StatusBadge tone='ok'>{t('{count} 条', { count: Number(snap.modelsDev.count).toLocaleString('zh-CN') })}</StatusBadge>
            : snap.modelsDev.status === 'unavailable'
              ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
              : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
          actions={
            <RefreshButton id='btn-modelsdev-refresh' onClick={() => void refreshModelsDev()} />
          }
        />
        <CardContent className='panel-body'>
          <SwitchRow
            id='settings-modelsdev'
            label={t('用 models.dev 补齐上游没声明的模型能力与思考档位（联网刷新，内嵌快照始终生效）')}
            checked={snap.modelsDev.enabled}
            disabled={snap.modelsDev.status !== 'ready' || snap.busy === 'modelsDev' || snap.busy === 'modelsDevRefresh'}
            onCheckedChange={next => void saveModelsDev(next)}
          />
          <div className='settings-state'>{modelsDevStateText(snap.modelsDev, snap.busy === 'modelsDevRefresh')}</div>
          <div className='hint retention-note'>{NOTES.modelsDev}</div>
        </CardContent>
      </Card>

      <WebToolsPanel />
      <SafeguardsPanel active={snap.category === 'gateway'} />
      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('开发者角色兼容')}
          tip={TIPS.developerRoleCompat}
          badge={snap.developerRoleCompat.status === 'ready'
            ? <StatusBadge tone='ok'>{t('已生效')}</StatusBadge>
            : snap.developerRoleCompat.status === 'unavailable'
              ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
              : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
          actions={
            <RefreshButton id='btn-role-compat-refresh' onClick={() => void refreshDeveloperRoleCompat()} />
          }
        />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-developer-role-compat'
              label={t('转发前将 developer 角色消息转换为 system，兼容不支持 developer 角色的 OpenAI 兼容上游')}
              checked={snap.developerRoleCompat.on}
              // 读到后端值之前不许切（否则会出现「切了但不知道后端原本是什么」，回滚也没依据）
              disabled={snap.developerRoleCompat.status !== 'ready' || snap.busy === 'developerRoleCompat'}
              onCheckedChange={next => void saveDeveloperRoleCompat(next)}
            />
          </div>
          <div className='settings-state'>
            {snap.developerRoleCompat.status === 'loading'
              ? STATES.appLoading
              : snap.developerRoleCompat.status === 'unavailable'
                ? STATES.roleCompatUnavailable
                : snap.developerRoleCompat.on ? STATES.roleCompatOn : STATES.roleCompatOff}
          </div>
          <div className='hint retention-note'>{NOTES.developerRoleCompat}</div>
        </CardContent>
      </Card>

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('第三方模型回答完自动折叠过程')}
          tip={TIPS.reasoningCollapse}
          badge={snap.reasoningCollapse.status === 'ready'
            ? <StatusBadge tone='ok'>{t('已生效')}</StatusBadge>
            : snap.reasoningCollapse.status === 'unavailable'
              ? <StatusBadge tone='bad'>{t('不可用')}</StatusBadge>
              : <StatusBadge tone='idle'>{t('检测中…')}</StatusBadge>}
          actions={
            <RefreshButton id='btn-reasoning-collapse-refresh' onClick={() => void refreshReasoningCollapse()} />
          }
        />
        <CardContent className='panel-body'>
          <div className='settings-switches'>
            <SwitchRow
              id='settings-reasoning-collapse'
              label={t('给 Codex 的响应补阶段标记，回答完后像官方模型一样把推理与命令过程折叠起来')}
              checked={snap.reasoningCollapse.on}
              // 读到后端值之前不许切（与 developerRoleCompat 同一取舍）
              disabled={snap.reasoningCollapse.status !== 'ready' || snap.busy === 'reasoningCollapse'}
              onCheckedChange={next => void saveReasoningCollapse(next)}
            />
          </div>
          <div className='settings-state'>
            {snap.reasoningCollapse.status === 'loading'
              ? STATES.appLoading
              : snap.reasoningCollapse.status === 'unavailable'
                ? STATES.reasoningCollapseUnavailable
                : snap.reasoningCollapse.on ? STATES.reasoningCollapseOn : STATES.reasoningCollapseOff}
          </div>
          <div className='hint retention-note'>{NOTES.reasoningCollapse}</div>
        </CardContent>
      </Card>

      <PromptPanel snap={snap} />

      <Card render={<section />} className='panel'>
        <PanelHead
          title={t('调试模式')}
          tip={TIPS.debug}
          badge={debugBadge(snap.debug)}
          actions={<RefreshButton id='btn-debug-refresh' onClick={() => void refreshDebug()} />}
        />
        <CardContent className='panel-body'>
          <div className='flex flex-wrap items-center justify-between gap-2.5'>
            <span className='text-[12.5px] text-foreground'>
              {t('上游原始报文记录范围')}
            </span>
            <SegmentedControl<DebugModeLevel>
              options={DEBUG_MODE_OPTIONS}
              value={snap.debug.mode}
              disabled={snap.debug.status !== 'ready' || snap.busy === 'debug'}
              aria-label={t('调试模式')}
              onValueChange={next => void saveDebug(next)}
            />
          </div>
          <div className='settings-state'>{debugStateText(snap.debug)}</div>
          <div className='hint retention-note'>{NOTES.debug}</div>
        </CardContent>
      </Card>
    </>
  )
}
