import { apiCall, url, type PanelStatus } from './client'
import { activeServerId, readServerAuth, serverIdentity, storeServerAuth } from './servers'

import { solve, type Challenge, type SolveProgress } from '../../../ui-shared/altcha'
export type { SolveProgress } from '../../../ui-shared/altcha'

export async function solveCaptcha(onProgress?: SolveProgress): Promise<string | null> {
  const response = await fetch(url('/api/panel/captcha'), {
    headers: { Accept: 'application/json' },
    cache: 'no-store',
  })
  const payload = await response.json()
  if (!response.ok) {
    if (response.status === 400 && readError(payload?.error) === '机器人校验未启用') return null
    throw new Error(readError(payload?.error) || '无法获取登录校验信息')
  }
  const challenge = payload as Challenge
  const number = await solve(challenge, onProgress)
  return btoa(
    JSON.stringify({
      algorithm: challenge.algorithm,
      challenge: challenge.challenge,
      number,
      salt: challenge.salt,
      signature: challenge.signature,
    }),
  )
}

export type AuthResult = { access: string; refresh: string } | { error: string }

export async function authenticate(input: {
  mode: 'login' | 'setup'
  username: string
  password: string
  captcha: string | null
}): Promise<AuthResult> {
  const identity = serverIdentity()
  const serverId = activeServerId()
  const body: Record<string, string> = {
    username: input.username,
    password: input.password,
  }
  if (input.captcha) body.captcha = input.captcha

  const path =
    input.mode === 'setup'
      ? '/api/panel/setup?auth-mode=body'
      : '/api/panel/login?auth-mode=body'
  try {
    const response = await fetch(url(path), {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        'x-panel-auth-mode': 'body',
      },
      body: JSON.stringify(body),
    })
    const payload = (await response.json().catch(() => null)) as
      | {
          success?: boolean
          data?: { accessToken?: string; refreshToken?: string; expiresIn?: number }
          error?: unknown
        }
      | null
    if (!response.ok) {
      return { error: readError(payload?.error) || `HTTP ${response.status}` }
    }
    const data = payload?.data
    if (!data?.accessToken || !data?.refreshToken) {
      return { error: '网关没有返回登录令牌，请确认网关版本' }
    }
    if (serverIdentity() !== identity) return { error: '服务器已切换，请重新登录' }
    storeServerAuth(serverId, data.accessToken, data.refreshToken, data.expiresIn)
    return { access: data.accessToken, refresh: data.refreshToken }
  } catch (error) {
    return { error: `无法连接网关：${error instanceof Error ? error.message : String(error)}` }
  }
}

function readError(error: unknown): string {
  if (typeof error === 'string') return error
  if (error && typeof error === 'object') {
    const message = (error as { message?: unknown }).message
    if (typeof message === 'string') return message
  }
  return ''
}

export async function logout(): Promise<void> {
  const auth = readServerAuth(activeServerId())
  const headers: Record<string, string> = {
    Accept: 'application/json',
    'x-panel-auth-mode': 'body',
  }
  if (auth?.access) {
    headers['x-panel-token'] = auth.access
    headers.Authorization = `Bearer ${auth.access}`
  }
  if (auth?.refresh) headers['x-panel-refresh'] = auth.refresh
  try {
    await fetch(url('/api/panel/logout'), { method: 'POST', headers, body: '{}' })
  } catch {
    /* ignore */
  }
}

export async function fetchPanelStatus(): Promise<PanelStatus> {
  return apiCall<PanelStatus>('/api/panel/status', { quiet: true })
}

export async function startOauthLoginUrl(
  provider: 'google' | 'github',
  origin: string,
): Promise<{ state: string; authorizeUrl: string }> {
  return apiCall<{ state: string; authorizeUrl: string }>('/api/panel/oauth/start-url', {
    method: 'POST',
    body: { provider, origin },
    quiet: true,
  })
}

export async function pollOauthLoginState(state: string): Promise<{
  status: 'pending' | 'done' | 'error'
  ticket?: string
  identity?: string
  provider?: string
  error?: string
}> {
  return apiCall(`/api/panel/oauth/poll?state=${encodeURIComponent(state)}`, { quiet: true })
}

export async function exchangeOauthTicket(ticket: string): Promise<AuthResult> {
  const identity = serverIdentity()
  const serverId = activeServerId()
  try {
    const response = await fetch(url('/api/panel/oauth/exchange'), {
      method: 'POST',
      headers: {
        'Content-Type': 'application/json',
        Accept: 'application/json',
        'x-panel-auth-mode': 'body',
      },
      body: JSON.stringify({ ticket }),
    })
    const payload = (await response.json().catch(() => null)) as
      | {
          success?: boolean
          data?: { accessToken?: string; refreshToken?: string; expiresIn?: number }
          error?: unknown
        }
      | null
    if (!response.ok) {
      return { error: readError(payload?.error) || `HTTP ${response.status}` }
    }
    const data = payload?.data
    if (!data?.accessToken || !data?.refreshToken) {
      return { error: '网关没有返回登录令牌，请重试' }
    }
    if (serverIdentity() !== identity) return { error: '服务器已切换，请重新登录' }
    storeServerAuth(serverId, data.accessToken, data.refreshToken, data.expiresIn)
    return { access: data.accessToken, refresh: data.refreshToken }
  } catch (error) {
    return { error: `无法连接网关：${error instanceof Error ? error.message : String(error)}` }
  }
}
