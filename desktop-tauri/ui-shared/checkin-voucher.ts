export type VoucherCampaign = {
  id: string
  sponsorName: string
  headline: string
  description: string
  inviteUrl: string
  imageUrl: string
  imageDarkUrl: string
  revision: number
}

export type ClaimedRecord = {
  campaignId?: string
  code: string
  inviteUrl: string
  claimedAt: number
  sponsorName?: string
  headline?: string
  description?: string
  imageUrl?: string
  imageDarkUrl?: string
}

export type ActiveVoucherPayload = {
  active?: boolean
  campaign?: VoucherCampaign
  claimed?: ClaimedRecord | null
  history?: ClaimedRecord[]
}

export type ClaimVoucherPayload = {
  claimed?: boolean
  alreadyClaimed?: boolean
  soldOut?: boolean
  code?: string
  campaignId?: string
  inviteUrl?: string
  claimedAt?: number
  message?: string
}

/** 签到中心「福利与任务」第一家合作福利条目的统一视图模型 */
export type PartnerVoucherItem = {
  id: string
  sponsorName: string
  headline: string
  description: string
  inviteUrl: string
  imageUrl: string
  imageDarkUrl: string
  /** 当前活动是否仍在投放中（false = 活动已领完或已停投，但本机已领过的码仍保留展示） */
  active: boolean
  claimed: ClaimedRecord | null
}

export const PARTNER_PROVIDER_PREFIX = 'partner:'

export function partnerProviderId(campaignId: string): string {
  return `${PARTNER_PROVIDER_PREFIX}${campaignId}`
}

export function isPartnerProviderId(providerId: string): boolean {
  return providerId.startsWith(PARTNER_PROVIDER_PREFIX)
}

export function extractPartnerCampaignId(providerId: string): string {
  return isPartnerProviderId(providerId) ? providerId.slice(PARTNER_PROVIDER_PREFIX.length) : ''
}

export function buildPartnerVoucherItems(payload: ActiveVoucherPayload | null | undefined): PartnerVoucherItem[] {
  if (!payload) return []
  const items: PartnerVoucherItem[] = []
  const seen = new Set<string>()

  const activeCampaign = payload.active && payload.campaign?.id && isSafeVoucherHttps(payload.campaign.inviteUrl)
    ? payload.campaign
    : null
  if (activeCampaign) {
    const claimed = payload.claimed?.code
      ? {
        ...payload.claimed,
        campaignId: payload.claimed.campaignId || activeCampaign.id,
        inviteUrl: isSafeVoucherHttps(payload.claimed.inviteUrl) ? payload.claimed.inviteUrl : activeCampaign.inviteUrl,
      }
      : null
    seen.add(activeCampaign.id)
    items.push({
      id: activeCampaign.id,
      sponsorName: activeCampaign.sponsorName || '合作福利',
      headline: activeCampaign.headline || '专属兑换码',
      description: activeCampaign.description || '',
      inviteUrl: activeCampaign.inviteUrl,
      imageUrl: activeCampaign.imageUrl || '',
      imageDarkUrl: activeCampaign.imageDarkUrl || '',
      active: true,
      claimed,
    })
  }

  for (const raw of payload.history ?? []) {
    const code = (raw?.code || '').trim()
    if (!code) continue
    const id = (raw.campaignId || '').trim() || `claimed-${code.slice(0, 8)}`
    if (seen.has(id)) continue
    seen.add(id)
    const inviteUrl = isSafeVoucherHttps(raw.inviteUrl) ? raw.inviteUrl : ''
    items.push({
      id,
      sponsorName: (raw.sponsorName || '').trim() || '合作福利',
      headline: (raw.headline || '').trim() || '专属兑换码',
      description: (raw.description || '').trim(),
      inviteUrl,
      imageUrl: (raw.imageUrl || '').trim(),
      imageDarkUrl: (raw.imageDarkUrl || '').trim(),
      active: false,
      claimed: {
        ...raw,
        campaignId: id,
        code,
        inviteUrl,
      },
    })
  }

  return items
}

const DISMISS_STORAGE_PREFIX = 'wb:voucher:dismissed:'

function dismissKey(campaignId: string): string {
  return `${DISMISS_STORAGE_PREFIX}${campaignId}`
}

export function isVoucherDismissed(campaignId: string): boolean {
  try {
    return localStorage.getItem(dismissKey(campaignId)) === '1'
  } catch {
    return false
  }
}

export function markVoucherDismissed(campaignId: string): void {
  try {
    localStorage.setItem(dismissKey(campaignId), '1')
  } catch {
    // 忽略隐私模式或存储受限
  }
}

export function isSafeVoucherHttps(value: string): boolean {
  try {
    const url = new URL(value)
    return url.protocol === 'https:' && !url.username && !url.password
  } catch {
    return false
  }
}

export function safeVoucherImage(value: string): string {
  const trimmed = (value || '').trim()
  if (!trimmed) return ''
  if (/^assets\/(?:[\w-]+\/)*[\w-]+\.(?:png|jpg|jpeg|webp)$/.test(trimmed)) return trimmed
  try {
    const url = new URL(trimmed)
    if (url.search || url.hash) return ''
    if (url.origin === 'https://agent2api.dev' && /^\/(?:ad-assets\/[\w-]+\.(?:png|jpg|jpeg|webp)|api\/media\/[a-f0-9-]+\.(?:png|jpg|webp))$/.test(url.pathname)) {
      return trimmed
    }
    if (url.origin === 'https://cdn.agent2api.dev' && /^\/advertisements\/[\w-]+\.(?:png|jpg|jpeg|webp)$/.test(url.pathname)) {
      return trimmed
    }
  } catch {
    return ''
  }
  return ''
}
