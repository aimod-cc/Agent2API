import * as React from 'react'
import { toastManager } from '@ui'
import {
  buildPartnerVoucherItems,
  isSafeVoucherHttps,
  isVoucherDismissed,
  markVoucherDismissed,
  type ActiveVoucherPayload,
  type ClaimedRecord,
  type ClaimVoucherPayload,
  type PartnerVoucherItem,
} from '../../../ui-shared/checkin-voucher'
import { openExternal } from './update-shared'
import { t } from '../i18n'

type VoucherBridge = {
  getActiveVoucher?: () => Promise<unknown>
  claimVoucher?: (campaignId: string) => Promise<unknown>
}

function bridge(): VoucherBridge | undefined {
  return (window as unknown as { workbuddyDesktop?: VoucherBridge }).workbuddyDesktop
}

export type VoucherStoreState = {
  loaded: boolean
  loading: boolean
  payload: ActiveVoucherPayload | null
  items: PartnerVoucherItem[]
  claimingId: string | null
  dismissedIds: Set<string>
}

const state: VoucherStoreState = {
  loaded: false,
  loading: false,
  payload: null,
  items: [],
  claimingId: null,
  dismissedIds: new Set<string>(),
}

const listeners = new Set<() => void>()

function emit(): void {
  for (const fn of listeners) fn()
}

function setPayload(next: ActiveVoucherPayload | null): void {
  state.payload = next
  state.items = buildPartnerVoucherItems(next)
  const campaignId = next?.active && next.campaign?.id ? next.campaign.id : ''
  if (campaignId) {
    if (isVoucherDismissed(campaignId)) state.dismissedIds.add(campaignId)
    else state.dismissedIds.delete(campaignId)
  }
}

export function subscribeVoucher(listener: () => void): () => void {
  listeners.add(listener)
  return () => {
    listeners.delete(listener)
  }
}

export function useVoucherStore(): VoucherStoreState {
  const [, bump] = React.useReducer((n: number) => n + 1, 0)
  React.useEffect(() => subscribeVoucher(() => bump()), [])
  return state
}

let inFlightLoad: Promise<void> | null = null
let lastLoadedAt = 0
const RELOAD_COOLDOWN_MS = 10_000

export async function loadVoucher(force = false): Promise<void> {
  if (inFlightLoad) return inFlightLoad
  if (!force && state.loaded && Date.now() - lastLoadedAt < RELOAD_COOLDOWN_MS) return
  const read = bridge()?.getActiveVoucher
  if (!read) return
  state.loading = true
  emit()
  inFlightLoad = (async () => {
    try {
      const res = (await read()) as ActiveVoucherPayload | null
      setPayload(res && typeof res === 'object' ? res : null)
      state.loaded = true
      lastLoadedAt = Date.now()
    } catch {
      // 离线或拉取失败时保留已有本地展示，不报错干扰签到流程
    } finally {
      state.loading = false
      inFlightLoad = null
      emit()
    }
  })()
  return inFlightLoad
}

export function dismissCornerVoucher(campaignId: string, isClaimed: boolean): void {
  if (!campaignId) return
  markVoucherDismissed(campaignId)
  state.dismissedIds.add(campaignId)
  emit()
  toastManager.add({
    title: isClaimed
      ? t('已收起，可在「福利与任务」第一家随时复制兑换码')
      : t('已收起，可在「福利与任务」第一家随时领取'),
    type: 'info',
    timeout: 2600,
  })
}

export function isCornerVoucherDismissed(campaignId: string): boolean {
  if (!campaignId) return true
  return state.dismissedIds.has(campaignId) || isVoucherDismissed(campaignId)
}

export async function claimPartnerVoucher(campaignId: string): Promise<boolean> {
  if (!campaignId || state.claimingId) return false
  const runClaim = bridge()?.claimVoucher
  if (!runClaim) return false
  state.claimingId = campaignId
  emit()
  try {
    const res = (await runClaim(campaignId)) as ClaimVoucherPayload | null
    if (res?.claimed && res.code) {
      const currentCampaign = state.payload?.campaign?.id === campaignId ? state.payload.campaign : undefined
      const fallbackUrl = currentCampaign?.inviteUrl || ''
      const inviteUrl = res.inviteUrl && isSafeVoucherHttps(res.inviteUrl) ? res.inviteUrl : fallbackUrl
      const record: ClaimedRecord = {
        campaignId,
        code: res.code,
        inviteUrl,
        claimedAt: typeof res.claimedAt === 'number' && res.claimedAt > 0 ? res.claimedAt : Date.now(),
        sponsorName: currentCampaign?.sponsorName,
        headline: currentCampaign?.headline,
        description: currentCampaign?.description,
        imageUrl: currentCampaign?.imageUrl,
        imageDarkUrl: currentCampaign?.imageDarkUrl,
      }
      const prevHistory = (state.payload?.history ?? []).filter(item => item.campaignId !== campaignId)
      setPayload({
        ...(state.payload ?? {}),
        active: Boolean(state.payload?.active),
        campaign: state.payload?.campaign,
        claimed: state.payload?.campaign?.id === campaignId ? record : state.payload?.claimed ?? null,
        history: [record, ...prevHistory],
      })
      toastManager.add({
        title: t('兑换码已领取，可在「福利与任务」随时复制'),
        type: 'success',
        timeout: 2600,
      })
      return true
    }
    if (res?.soldOut) {
      toastManager.add({ title: res.message || t('当前兑换码已领完'), type: 'info', timeout: 2400 })
      setPayload({
        active: false,
        history: state.payload?.history ?? [],
      })
      return false
    }
    toastManager.add({ title: res?.message || t('领取失败，请稍后再试'), type: 'error', timeout: 2600 })
    return false
  } catch (err) {
    const msg = err instanceof Error && err.message ? err.message : t('领取失败，请检查网络后重试')
    toastManager.add({ title: msg, type: 'error', timeout: 2800 })
    return false
  } finally {
    state.claimingId = null
    emit()
  }
}

export async function copyVoucherCode(code: string): Promise<boolean> {
  const text = (code || '').trim()
  if (!text) return false
  try {
    if (navigator.clipboard && window.isSecureContext) {
      await navigator.clipboard.writeText(text)
    } else {
      const area = document.createElement('textarea')
      area.value = text
      area.setAttribute('readonly', '')
      area.style.cssText = 'position:fixed;top:0;left:0;opacity:0;pointer-events:none;'
      document.body.appendChild(area)
      area.select()
      const ok = document.execCommand('copy')
      area.remove()
      if (!ok) throw new Error('copy failed')
    }
    toastManager.add({ title: t('已复制兑换码'), type: 'success', timeout: 2000 })
    return true
  } catch {
    toastManager.add({ title: t('复制失败，请手动选中复制'), type: 'warning', timeout: 2200 })
    return false
  }
}

export function openVoucherRedeem(url: string): void {
  if (isSafeVoucherHttps(url)) void openExternal(url)
}

let pendingFocusProviderId: string | null = null

export function requestPartnerFocus(providerId: string): void {
  pendingFocusProviderId = providerId || null
}

export function consumePartnerFocus(): string | null {
  const value = pendingFocusProviderId
  pendingFocusProviderId = null
  return value
}

export function openPartnerInBenefits(campaignId: string): void {
  const providerId = `partner:${campaignId}`
  requestPartnerFocus(providerId)
  window.dispatchEvent(new CustomEvent('wb:checkin-tab', {
    detail: { tab: 'benefits', providerId },
  }))
}

if (typeof window !== 'undefined') {
  window.addEventListener('wb:management-session-changed', () => {
    void loadVoucher(true)
  })
}
