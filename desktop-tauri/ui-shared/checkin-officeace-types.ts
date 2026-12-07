export type OfficeaceSubscriptionStatus =
  | 'active' | 'inactive' | 'expired' | 'frozen' | 'unknown' | 'pending'
  | 'credentials_missing' | 'credentials_expired' | 'permission_denied' | 'unsupported'

/** 云端给出、待用户确认的服务声明；statement 与 version 在开通时原样回传，只用于展示的条目可以没有 */
export type OfficeaceAgreement = { title: string; url: string; statement?: string; version?: string }

export type OfficeaceSubscriptionState = {
  status: OfficeaceSubscriptionStatus
  canActivate: boolean
  message?: string
  checkedAt?: number
  autoRenew?: boolean
  agreements?: OfficeaceAgreement[]
}

export type OfficeaceSubscriptionResult = {
  status: 'activated' | 'already_active' | 'skipped' | 'pending'
  message?: string
  checkedAt?: number
  autoRenew?: boolean
}

export type OfficeaceSubscriptionApi = {
  query: (id: string) => Promise<OfficeaceSubscriptionState>
  activate: (id: string, confirmAgreements: boolean, agreements?: Array<{ statement: string; version: string }>) => Promise<OfficeaceSubscriptionResult>
}
