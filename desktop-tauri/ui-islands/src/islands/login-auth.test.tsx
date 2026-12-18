import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  action,
  displayName,
  insecurePublic,
  openServerSettings,
  type ConnectionBridge,
  type DesktopTarget,
  type Probe,
} from './desktop-connection'
import { LoginPage } from './login-page'
import { RemoteLoginPage } from './remote-login-page'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function installI18nStub() {
  window.wbI18n = {
    t(key: string, params?: Record<string, string | number>) {
      if (!params) return key
      return key.replace(/\{(\w+)\}/g, (_, k: string) =>
        Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
      )
    },
    locale: () => 'zh-CN',
    rawLocale: () => 'zh-CN',
    setLocale: () => {},
    sweep: () => {},
    LOCALES: [],
  }
}

function setDesktopBridge(bridge?: ConnectionBridge) {
  ;(window as unknown as { workbuddyDesktop?: ConnectionBridge }).workbuddyDesktop = bridge
}

function setInputValue(input: HTMLInputElement, value: string) {
  const setter = Object.getOwnPropertyDescriptor(HTMLInputElement.prototype, 'value')?.set
  setter?.call(input, value)
  input.dispatchEvent(new Event('input', { bubbles: true }))
}

function makeTarget(overrides: Partial<DesktopTarget> = {}): DesktopTarget {
  return {
    id: 'remote-1',
    name: '生产网关',
    base: 'https://gateway.example.com',
    connection: 'remote',
    ...overrides,
  }
}

function makeProbe(panelOverrides: Partial<Probe['panel']> = {}): Probe {
  return {
    latencyMs: 18,
    version: '1.8.0',
    panel: {
      registered: true,
      captchaEnabled: false,
      ...panelOverrides,
    },
  }
}

describe('登录与鉴权：desktop-connection 纯逻辑', () => {
  beforeEach(() => {
    installI18nStub()
  })

  afterEach(() => {
    setDesktopBridge(undefined)
    delete window.wbI18n
    localStorage.clear()
  })

  it('insecurePublic 仅对公网明文 HTTP 发出风险警告，放行 HTTPS 与本机/私网/内网后缀', () => {
    expect(insecurePublic('http://gateway.example.com')).toBe(true)
    expect(insecurePublic('http://8.8.8.8:3065')).toBe(true)
    expect(insecurePublic('http://172.32.0.1:3065')).toBe(true)

    expect(insecurePublic('https://gateway.example.com')).toBe(false)
    expect(insecurePublic('http://localhost:3065')).toBe(false)
    expect(insecurePublic('http://127.0.0.1:3065')).toBe(false)
    expect(insecurePublic('http://10.0.0.5:3065')).toBe(false)
    expect(insecurePublic('http://192.168.1.10:3065')).toBe(false)
    expect(insecurePublic('http://172.16.8.1:3065')).toBe(false)
    expect(insecurePublic('http://172.31.255.254:3065')).toBe(false)
    expect(insecurePublic('http://[::1]:3065')).toBe(false)
    expect(insecurePublic('http://[fd12:3456::1]:3065')).toBe(false)
    expect(insecurePublic('http://my-nas.local:3065')).toBe(false)
    expect(insecurePublic('http://box.lan:3065')).toBe(false)
    expect(insecurePublic('http://api.internal:3065')).toBe(false)
  })

  it('displayName 优先展示自定义名称，缺省时去掉协议前缀', () => {
    expect(displayName({ name: '办公室节点', base: 'https://office.example.com' })).toBe('办公室节点')
    expect(displayName({ name: '', base: 'https://office.example.com:3065' })).toBe('office.example.com:3065')
    expect(displayName({ name: '', base: 'http://192.168.1.2:3065' })).toBe('192.168.1.2:3065')
  })

  it('action 在桌面桥接不可用时 reject，可用时透传参数', async () => {
    setDesktopBridge(undefined)
    await expect(action('login', { username: 'admin' })).rejects.toThrow('桌面运行时不可用')

    const serverAction = vi.fn().mockResolvedValue({ ok: true })
    setDesktopBridge({ serverAction })
    await expect(action('login', { username: 'admin' })).resolves.toEqual({ ok: true })
    expect(serverAction).toHaveBeenCalledWith('login', { username: 'admin' })
  })

  it('openServerSettings 记录设置分类并通知面板切换', () => {
    const showPage = vi.fn()
    const showCategory = vi.fn()
    ;(window as unknown as {
      wbApp?: { showPage(name: string): void }
      wbSettingsPanel?: { showCategory(name: string): void }
    }).wbApp = { showPage }
    ;(window as unknown as {
      wbSettingsPanel?: { showCategory(name: string): void }
    }).wbSettingsPanel = { showCategory }

    openServerSettings()

    expect(localStorage.getItem('workbuddy-desktop-settings-cat')).toBe('server')
    expect(showPage).toHaveBeenCalledWith('settings')
    expect(showCategory).toHaveBeenCalledWith('server')
  })
})

describe('登录与鉴权：RemoteLoginPage 交互流程', () => {
  let container: HTMLDivElement
  let root: Root
  let replaceSpy: ReturnType<typeof vi.fn>

  beforeEach(() => {
    installI18nStub()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    replaceSpy = vi.fn()
    Object.defineProperty(window, 'location', {
      configurable: true,
      value: { ...window.location, search: '?from=test', replace: replaceSpy },
    })
  })

  afterEach(async () => {
    await act(async () => {
      root.unmount()
    })
    container.remove()
    setDesktopBridge(undefined)
    delete window.wbI18n
  })

  async function renderLogin(entry: DesktopTarget) {
    await act(async () => {
      root.render(<RemoteLoginPage entry={entry} brand={<div data-testid='brand'>Agent2API</div>} />)
    })
    await act(async () => {
      await Promise.resolve()
    })
  }

  it('后端已处于 ready 状态时自动跳转至主面板', async () => {
    setDesktopBridge({
      getBackendStatus: vi.fn().mockResolvedValue({ ready: true }),
    })

    await renderLogin(makeTarget())

    expect(replaceSpy).toHaveBeenCalledWith('index.html?from=test')
  })

  it('探测失败时展示错误提示与重试按钮，点击重试可恢复登录表单', async () => {
    const getBackendStatus = vi
      .fn()
      .mockResolvedValueOnce({ ready: false, detail: '连接超时' })
      .mockResolvedValueOnce({ ready: false, probe: makeProbe({ registered: true }) })
    setDesktopBridge({ getBackendStatus })

    await renderLogin(makeTarget())

    expect(container.textContent).toContain('连接超时')
    const retryBtn = Array.from(container.querySelectorAll<HTMLButtonElement>('button')).find(btn =>
      btn.textContent?.includes('重试连接'),
    )!
    expect(retryBtn).toBeTruthy()

    await act(async () => {
      retryBtn.click()
      await Promise.resolve()
    })
    await act(async () => {
      await Promise.resolve()
    })

    expect(getBackendStatus).toHaveBeenCalledTimes(2)
    expect(container.querySelector('#remote-username')).toBeTruthy()
  })

  it('未注册管理员时展示首次注册提示并提交 setup 动作', async () => {
    const serverAction = vi.fn().mockResolvedValue({})
    setDesktopBridge({
      getBackendStatus: vi.fn().mockResolvedValue({
        ready: false,
        probe: makeProbe({ registered: false }),
      }),
      serverAction,
    })

    await renderLogin(makeTarget())

    expect(container.textContent).toContain('这台服务器尚未注册管理员')
    const submitBtn = container.querySelector<HTMLButtonElement>('button[type="submit"]')!
    expect(submitBtn.textContent).toContain('创建账号并进入面板')
    expect(submitBtn.disabled).toBe(true)

    const passwordInput = container.querySelector<HTMLInputElement>('#remote-password')!
    await act(async () => {
      setInputValue(passwordInput, 'StrongPass123!')
    })
    expect(submitBtn.disabled).toBe(false)

    await act(async () => {
      container.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
      await Promise.resolve()
    })

    expect(serverAction).toHaveBeenCalledWith('setup', {
      username: 'admin',
      password: 'StrongPass123!',
      captcha: null,
    })
    expect(replaceSpy).toHaveBeenCalledWith('index.html?from=test')
  })

  it('已注册管理员可提交 login 动作，公网 HTTP 展示告警，且可切换 API Key 登录模式', async () => {
    const serverAction = vi.fn().mockResolvedValue({})
    setDesktopBridge({
      getBackendStatus: vi.fn().mockResolvedValue({
        ready: false,
        probe: makeProbe({ registered: true }),
      }),
      serverAction,
    })

    await renderLogin(makeTarget({ base: 'http://public-gw.example.com:3065' }))

    expect(container.textContent).toContain('此地址使用公网明文 HTTP')

    // 先验证切换到网关 API Key 模式（SegmentedControl 基于 Base UI Radio，渲染为 role=radio 或 button）
    const keyTab = Array.from(container.querySelectorAll<HTMLElement>('[role="radio"], button, label')).find(el =>
      el.textContent?.trim() === '网关 API Key',
    )!
    await act(async () => {
      keyTab.click()
    })

    const submitBtn = container.querySelector<HTMLButtonElement>('button[type="submit"]')!
    expect(submitBtn.disabled).toBe(true)

    const keyInput = container.querySelector<HTMLInputElement>('#remote-key')!
    await act(async () => {
      setInputValue(keyInput, 'sk-a2a-admin-secret')
    })
    expect(submitBtn.disabled).toBe(false)

    await act(async () => {
      container.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
      await Promise.resolve()
    })

    expect(serverAction).toHaveBeenCalledWith('key', { key: 'sk-a2a-admin-secret' })
    expect(replaceSpy).toHaveBeenCalledWith('index.html?from=test')
  })

  it('OAuth 按钮按配置渲染，合法授权完成轮询并换票后进入面板', async () => {
    vi.useFakeTimers()
    try {
      const openReleasePage = vi.fn().mockResolvedValue(undefined)
      const serverAction = vi.fn(async (name: string) => {
        if (name === 'oauthStart') {
          return { state: 'st-ok', authorizeUrl: 'https://accounts.google.com/o/oauth2/v2/auth?client_id=1' }
        }
        if (name === 'oauthPoll') {
          return { status: 'done', ticket: 'ticket-123', identity: 'alice@example.com' }
        }
        return {}
      })
      setDesktopBridge({
        getBackendStatus: vi.fn().mockResolvedValue({
          ready: false,
          probe: makeProbe({
            registered: true,
            oauth: { google: true, github: true, oidc: true, oidcName: 'Authelia' },
          }),
        }),
        serverAction: serverAction as ConnectionBridge['serverAction'],
        openReleasePage,
      })

      await renderLogin(makeTarget())

      expect(container.textContent).toContain('使用 Google 账号登录')
      expect(container.textContent).toContain('使用 GitHub 账号登录')
      expect(container.textContent).toContain('使用 Authelia 登录')

      const googleBtn = Array.from(container.querySelectorAll<HTMLButtonElement>('button')).find(btn =>
        btn.textContent?.includes('使用 Google 账号登录'),
      )!
      await act(async () => {
        googleBtn.click()
        await Promise.resolve()
      })

      await act(async () => {
        await vi.advanceTimersByTimeAsync(1500)
      })

      expect(serverAction).toHaveBeenCalledWith('oauthStart', { provider: 'google' })
      expect(openReleasePage).toHaveBeenCalledWith('https://accounts.google.com/o/oauth2/v2/auth?client_id=1')
      expect(serverAction).toHaveBeenCalledWith('oauthPoll', { state: 'st-ok' })
      expect(serverAction).toHaveBeenCalledWith('exchange', {
        ticket: 'ticket-123',
        label: 'alice@example.com',
      })
      expect(replaceSpy).toHaveBeenCalledWith('index.html?from=test')
    } finally {
      vi.useRealTimers()
    }
  })

  it('点击切回本地模式调用 select(local) 并按返回值跳转', async () => {
    const serverAction = vi.fn().mockResolvedValue({ restart: false, page: 'index.html' })
    setDesktopBridge({
      getBackendStatus: vi.fn().mockResolvedValue({
        ready: false,
        probe: makeProbe({ registered: true }),
      }),
      serverAction,
    })

    await renderLogin(makeTarget())

    const localBtn = Array.from(container.querySelectorAll<HTMLButtonElement>('button')).find(btn =>
      btn.textContent?.includes('切回本地模式'),
    )!
    await act(async () => {
      localBtn.click()
      await Promise.resolve()
    })

    expect(serverAction).toHaveBeenCalledWith('select', { id: 'local' })
    expect(replaceSpy).toHaveBeenCalledWith('index.html')
  })

  it('管理员登录失败时安全渲染错误提示，不会抛出 Field 上下文缺失异常', async () => {
    const serverAction = vi.fn().mockRejectedValue(new Error('账号或密码错误'))
    setDesktopBridge({
      getBackendStatus: vi.fn().mockResolvedValue({
        ready: false,
        probe: makeProbe({ registered: true }),
      }),
      serverAction,
    })

    await renderLogin(makeTarget())

    const passwordInput = container.querySelector<HTMLInputElement>('#remote-password')!
    await act(async () => {
      setInputValue(passwordInput, 'WrongPass!')
    })

    await act(async () => {
      container.querySelector('form')!.dispatchEvent(new Event('submit', { bubbles: true, cancelable: true }))
      await Promise.resolve()
    })

    const alert = container.querySelector('[role="alert"]')
    expect(alert).toBeTruthy()
    expect(alert?.textContent).toContain('账号或密码错误')
    expect(replaceSpy).not.toHaveBeenCalled()
  })

  it('OAuth 授权失败时正常渲染错误提示', async () => {
    vi.useFakeTimers()
    try {
      const openReleasePage = vi.fn().mockResolvedValue(undefined)
      const serverAction = vi.fn(async (name: string) => {
        if (name === 'oauthStart') {
          return { state: 'st-err', authorizeUrl: 'https://github.com/login/oauth/authorize?client_id=1' }
        }
        if (name === 'oauthPoll') {
          return { status: 'error', error: '该账号未在管理员白名单中' }
        }
        return {}
      })
      setDesktopBridge({
        getBackendStatus: vi.fn().mockResolvedValue({
          ready: false,
          probe: makeProbe({
            registered: true,
            oauth: { github: true },
          }),
        }),
        serverAction: serverAction as ConnectionBridge['serverAction'],
        openReleasePage,
      })

      await renderLogin(makeTarget())

      const githubBtn = Array.from(container.querySelectorAll<HTMLButtonElement>('button')).find(btn =>
        btn.textContent?.includes('使用 GitHub 账号登录'),
      )!
      await act(async () => {
        githubBtn.click()
        await Promise.resolve()
      })

      await act(async () => {
        await vi.advanceTimersByTimeAsync(1500)
      })

      const alert = container.querySelector('[role="alert"]')
      expect(alert).toBeTruthy()
      expect(alert?.textContent).toContain('该账号未在管理员白名单中')
      expect(replaceSpy).not.toHaveBeenCalled()
    } finally {
      vi.useRealTimers()
    }
  })
})

describe('登录与鉴权：LoginPage 表单自动填充属性', () => {
  let container: HTMLDivElement
  let root: Root

  beforeEach(() => {
    installI18nStub()
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
  })

  afterEach(async () => {
    await act(async () => {
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
  })

  it('用户名与密码框带标准 name 属性，且密码框默认使用 current-password 以支持浏览器自动填充', async () => {
    await act(async () => {
      root.render(<LoginPage />)
    })

    const form = container.querySelector<HTMLFormElement>('#form')!
    const usernameInput = container.querySelector<HTMLInputElement>('#username')!
    const passwordInput = container.querySelector<HTMLInputElement>('#password')!

    expect(form).toBeTruthy()
    expect(form.getAttribute('method')).toBe('post')
    expect(usernameInput).toBeTruthy()
    expect(passwordInput).toBeTruthy()
    expect(usernameInput.getAttribute('name')).toBe('username')
    expect(usernameInput.getAttribute('autocomplete')).toBe('username')
    expect(passwordInput.getAttribute('name')).toBe('password')
    expect(passwordInput.getAttribute('autocomplete')).toBe('current-password')
  })
})
