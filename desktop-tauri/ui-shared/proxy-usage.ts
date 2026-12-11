export type ProxyService = 'update'

export type ProxyUsageAccount = {
  id?: string
  name?: string
  provider?: string
  providerLabel?: string
  enabled?: boolean
}

export type ProxyUsage = {
  usedBy?: ProxyUsageAccount[]
  usedByServices?: ProxyService[]
}

export function formatProxyUsageAccount(entry: ProxyUsageAccount): string {
  const accountName = entry.name || entry.id || ''
  const provider = entry.providerLabel || entry.provider || ''
  return provider && accountName ? `${provider} · ${accountName}` : (accountName || provider)
}

export function hasProxyUsage(item: ProxyUsage): boolean {
  return Boolean(item.usedBy?.length || item.usedByServices?.length)
}

export function proxyServiceLabels(item: ProxyUsage, t: (key: string) => string): string[] {
  return [...new Set(item.usedByServices || [])]
    .filter(service => service === 'update')
    .map(() => t('软件 / 插件更新'))
}
