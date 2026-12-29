import { beforeEach, describe, expect, it, vi } from 'vitest'

async function loadLazyModule() {
  vi.resetModules()
  return import('./island-lazy')
}

function dispatchPage(page: string): void {
  window.dispatchEvent(new CustomEvent('wb:page', { detail: page }))
}

function flushMutations(): Promise<void> {
  return new Promise(resolve => { window.setTimeout(resolve, 0) })
}

describe('island-lazy 多子面板按需挂载', () => {
  beforeEach(() => {
    document.body.innerHTML = '<section class="page" data-page="settings"></section>'
  })

  it('子面板分片早于父页面加载时，版本信息与关于与更新均能正确挂载', async () => {
    const { mountOnPage } = await loadLazyModule()
    dispatchPage('settings')

    const mounted: string[] = []
    mountOnPage('settings', '.settings-pane[data-cat="system"]', () => {
      mounted.push('system')
    })
    mountOnPage('settings', '.settings-pane[data-cat="about"]', () => {
      mounted.push('about')
    })
    mountOnPage('settings', '.page[data-page="settings"]', () => {
      mounted.push('settings')
      const section = document.querySelector<HTMLElement>('.page[data-page="settings"]')
      section!.innerHTML = '<div class="settings-pane" data-cat="system"></div><div class="settings-pane" data-cat="about"></div>'
    })

    await flushMutations()
    expect(mounted).toEqual(['settings', 'system', 'about'])
  })

  it('先预加载一个子面板，再切入页面且另一子面板先于父页面到达时，均不会丢失', async () => {
    const { mountOnPage } = await loadLazyModule()

    const mounted: string[] = []
    // 模拟启动阶段 syncFromCache 提前加载了 update-panel
    mountOnPage('settings', '.settings-pane[data-cat="about"]', () => {
      mounted.push('about')
    })

    // 切入设置页后，system-info-pane 先于 settings-page 加载完成
    dispatchPage('settings')
    mountOnPage('settings', '.settings-pane[data-cat="system"]', () => {
      mounted.push('system')
    })

    // settings-page 最后加载并异步渲染出两个子容器
    mountOnPage('settings', '.page[data-page="settings"]', () => {
      mounted.push('settings')
      window.setTimeout(() => {
        const section = document.querySelector<HTMLElement>('.page[data-page="settings"]')
        section!.innerHTML = '<div class="settings-pane" data-cat="system"></div><div class="settings-pane" data-cat="about"></div>'
      }, 0)
    })

    await flushMutations()
    await flushMutations()
    expect(mounted).toEqual(['settings', 'about', 'system'])
  })

  it('所有分片都在切入页面前登记且子面板排在父页面前时，切入后一次挂齐', async () => {
    const { mountOnPage } = await loadLazyModule()

    const mounted: string[] = []
    mountOnPage('settings', '.settings-pane[data-cat="system"]', () => {
      mounted.push('system')
    })
    mountOnPage('settings', '.settings-pane[data-cat="about"]', () => {
      mounted.push('about')
    })
    mountOnPage('settings', '.page[data-page="settings"]', () => {
      mounted.push('settings')
      const section = document.querySelector<HTMLElement>('.page[data-page="settings"]')
      section!.innerHTML = '<div class="settings-pane" data-cat="system"></div><div class="settings-pane" data-cat="about"></div>'
    })

    dispatchPage('settings')
    expect(mounted).toEqual(['settings', 'system', 'about'])
  })

  it('真实设置页在远端模式下按最坏分片到达顺序加载时，关于与更新和版本信息均能正常渲染', async () => {
    vi.resetModules()
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ adminPanels: [] }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    )
    ;(window as unknown as { wbI18n?: unknown }).wbI18n = {
      t: (key: string) => key,
      locale: () => 'zh-CN',
      rawLocale: () => 'zh-CN',
      setLocale: () => {},
      sweep: () => {},
      LOCALES: [],
    }
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = {
      platform: 'windows',
      clientVersion: '3.7.0',
      target: { id: 'tx', name: '腾讯云', base: 'https://example.com', connection: 'remote' },
      serverAction: vi.fn().mockResolvedValue({}),
      getSystemInfo: vi.fn().mockResolvedValue(null),
      getUpdateStatus: vi.fn().mockResolvedValue(null),
      getClientUpdateStatus: vi.fn().mockResolvedValue(null),
      clientUpdateProgress: vi.fn().mockResolvedValue(null),
      updateProgress: vi.fn().mockResolvedValue(null),
    }

    const lazy = await import('./island-lazy')
    dispatchPage('settings')

    // 模拟真实体积顺序：system-info-pane (34KB) -> update-panel (45KB) -> settings-page (248KB)
    await import('./islands/system-info-pane')
    await import('./islands/update-panel')
    await import('./islands/settings-page')
    await flushMutations()

    const win = window as unknown as {
      wbSettingsPanel?: { showCategory(category?: string | null): void }
    }
    win.wbSettingsPanel?.showCategory('about')
    await flushMutations()

    const aboutPane = document.querySelector<HTMLElement>('.settings-pane[data-cat="about"]')
    const systemPane = document.querySelector<HTMLElement>('.settings-pane[data-cat="system"]')
    const gatewayPane = document.querySelector<HTMLElement>('.settings-pane[data-cat="gateway"]')
    expect(lazy.getActivePage()).toBe('settings')
    expect(document.querySelector('.settings-mode-switch')).toBeNull()
    expect(gatewayPane?.textContent).toBe('')
    expect(aboutPane?.classList.contains('active')).toBe(true)
    expect(aboutPane?.textContent).toContain('桌面客户端')
    expect(aboutPane?.textContent).toContain('远端服务器')
    expect(aboutPane?.textContent).toContain('关于作者')
    expect((systemPane?.textContent || '').trim().length).toBeGreaterThan(0)

    win.wbSettingsPanel?.showCategory('gateway')
    await flushMutations()
    expect(gatewayPane?.textContent).toContain('排队等待')
    expect(gatewayPane?.textContent).toContain('调试模式')
  })

  it('分片加载期间显示加载占位并在挂载后移除，加载失败时显示重试按钮', async () => {
    const { registerPageLoader } = await loadLazyModule()
    let rejectFirst!: (reason?: unknown) => void
    let attempt = 0
    registerPageLoader('logs', () => {
      attempt += 1
      if (attempt === 1) {
        return new Promise((_resolve, reject) => { rejectFirst = reject })
      }
      return Promise.resolve()
    })

    document.body.innerHTML = '<section class="page active" data-page="logs"></section>'
    dispatchPage('logs')

    const section = document.querySelector<HTMLElement>('.page[data-page="logs"]')!
    expect(section.querySelector('[data-island-placeholder="loading"]')).not.toBeNull()

    await Promise.resolve()
    rejectFirst(new Error('network timeout'))
    await flushMutations()

    const errorBox = section.querySelector<HTMLElement>('[data-island-placeholder="error"]')
    expect(errorBox).not.toBeNull()
    const retryBtn = errorBox?.querySelector<HTMLButtonElement>('button')
    expect(retryBtn).not.toBeNull()

    retryBtn?.click()
    expect(section.querySelector('[data-island-placeholder="loading"]')).not.toBeNull()
    await flushMutations()
    expect(section.querySelector('[data-island-placeholder]')).toBeNull()
  })

  it('分片加载途中切走再切回，仍会清除占位、完成挂载并触发就绪回调', async () => {
    const { mountOnPage, onPageChunkReady, registerPageLoader } = await loadLazyModule()
    let resolveChunk!: () => void
    registerPageLoader('overview', () => new Promise<void>(resolve => { resolveChunk = resolve }))

    const readyCalls: string[] = []
    onPageChunkReady(page => readyCalls.push(page))

    document.body.innerHTML = [
      '<section class="page active" data-page="overview"></section>',
      '<section class="page" data-page="requests"></section>',
    ].join('')

    dispatchPage('overview')
    const overview = document.querySelector<HTMLElement>('.page[data-page="overview"]')!
    expect(overview.querySelector('[data-island-placeholder="loading"]')).not.toBeNull()

    // 下载未完成前先切到其它页面
    dispatchPage('requests')
    await Promise.resolve()

    // 分片在后台完成下载并登记挂载函数
    let mountedCount = 0
    mountOnPage('overview', '.page[data-page="overview"]', () => {
      mountedCount += 1
      overview.innerHTML = '<div class="report-mounted">ok</div>'
    })
    resolveChunk()
    await flushMutations()

    // 切回 overview 时必须清除加载占位、完成挂载并补发就绪回调
    dispatchPage('overview')
    expect(overview.querySelector('[data-island-placeholder]')).toBeNull()
    expect(mountedCount).toBe(1)
    expect(overview.querySelector('.report-mounted')?.textContent).toBe('ok')
    expect(readyCalls).toEqual(['overview'])
  })

  it('刷新前停在非默认页时，外壳首帧即按记忆页激活对应 section 而非停留在空报表页', async () => {
    vi.resetModules()
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(JSON.stringify({ success: true, data: { items: [] } }), {
        status: 200,
        headers: { 'content-type': 'application/json' },
      }),
    )
    document.body.innerHTML = '<div id="desktop-app"></div>'
    localStorage.setItem('workbuddy-desktop-page', 'requests')
    try {
      const { resolveInitialPage } = await import('./desktop-shell')
      expect(resolveInitialPage()).toBe('requests')
      const active = document.querySelector<HTMLElement>('.page.active')
      expect(active?.dataset.page).toBe('requests')
      expect(document.getElementById('crumb-page')?.textContent).toBe('请求日志')

      // 幂等保护：再次重载模块不应重复创建外壳或 Toaster
      vi.resetModules()
      const childCountBefore = document.getElementById('desktop-app')!.childElementCount
      const toasterCountBefore = document.querySelectorAll('[data-desktop-toaster="1"]').length
      await import('./desktop-shell')
      expect(document.getElementById('desktop-app')!.childElementCount).toBe(childCountBefore)
      expect(document.querySelectorAll('[data-desktop-toaster="1"]').length).toBe(toasterCountBefore)
    } finally {
      localStorage.removeItem('workbuddy-desktop-page')
      vi.restoreAllMocks()
    }
  })
})

describe('island-lazy 错误分类、按需探针与可诊断错误卡片', () => {
  beforeEach(() => {
    document.head.innerHTML = ''
    document.body.innerHTML = '<section class="page active" data-page="accounts"></section>'
    delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    delete (window as unknown as { wbI18n?: unknown }).wbI18n
  })

  it('准确区分版本/MIME 错配、分片下载失败与脚本运行异常，且绝不把运行异常误判为网络问题', async () => {
    const { classifyPageLoadError, sanitizeErrorFirstLine } = await loadLazyModule()

    expect(
      classifyPageLoadError(new SyntaxError("The requested module '../ui.js' does not provide an export named 'a'")),
    ).toBe('version-mismatch')
    expect(
      classifyPageLoadError(
        new TypeError(
          'Failed to load module script: Expected a JavaScript module script but the server responded with a MIME type of "text/html".',
        ),
      ),
    ).toBe('version-mismatch')
    expect(
      classifyPageLoadError(
        new TypeError('Failed to fetch dynamically imported module: https://panel.example.com/secret-entry/islands/chunks/accounts-page-abc.js'),
      ),
    ).toBe('chunk-fetch')
    expect(
      classifyPageLoadError(new TypeError("Cannot read properties of undefined (reading 'load')")),
    ).toBe('runtime')
    expect(classifyPageLoadError(new ReferenceError('foo is not defined'))).toBe('runtime')

    const sanitized = sanitizeErrorFirstLine(
      new TypeError(
        'Failed to fetch dynamically imported module: https://secret.example.com:8443/my-safe-entry/islands/chunks/accounts-page-abc.js?token=topsecret\n    at eval',
      ),
    )
    expect(sanitized).toContain('/islands/chunks/accounts-page-abc.js')
    expect(sanitized).not.toContain('secret.example.com')
    expect(sanitized).not.toContain('my-safe-entry')
    expect(sanitized).not.toContain('topsecret')
    expect(sanitized).not.toContain('\n')
  })

  it('导出不匹配或 MIME 异常时直接以刷新整页为主按钮，不发起多余探针，并提供默认收起的诊断详情', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch')
    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new SyntaxError("The requested module '../ui.js' does not provide an export named 'a'"),
    ))

    dispatchPage('accounts')
    await flushMutations()

    expect(fetchSpy).not.toHaveBeenCalled()
    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('version-mismatch')
    expect(errorBox.querySelector('.island-page-error-title')?.textContent).toBe('页面资源版本不匹配')
    const actionBtns = [...errorBox.querySelectorAll<HTMLButtonElement>('.island-page-error-actions button')]
    expect(actionBtns).toHaveLength(1)
    expect(actionBtns[0].dataset.action).toBe('reload-page')
    expect(actionBtns[0].classList.contains('is-primary')).toBe(true)

    const details = errorBox.querySelector<HTMLDetailsElement>('details')!
    expect(details).not.toBeNull()
    expect(details.open).toBe(false)
    expect(details.querySelector('pre')?.textContent).toContain('页面：accounts')
    expect(details.querySelector('pre')?.textContent).toContain('模块版本或 MIME 不匹配')
  })

  it('页面脚本初始化运行异常时明确提示初始化异常而非网络较慢，不触发网页探针', async () => {
    const fetchSpy = vi.spyOn(globalThis, 'fetch')
    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new TypeError("Cannot read properties of undefined (reading 'map')"),
    ))

    dispatchPage('accounts')
    await flushMutations()

    expect(fetchSpy).not.toHaveBeenCalled()
    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('runtime')
    expect(errorBox.querySelector('.island-page-error-title')?.textContent).toBe('页面初始化异常')
    expect(errorBox.querySelector('.island-page-error-desc')?.textContent).toContain('并非网络问题')
    const actionBtns = [...errorBox.querySelectorAll<HTMLButtonElement>('.island-page-error-actions button')]
    expect(actionBtns.map(btn => btn.dataset.action)).toEqual(['reload-page', 'retry'])
    expect(actionBtns[0].classList.contains('is-primary')).toBe(true)
  })

  it('网页端分片下载失败且探针检测到 islands/ui.js?v= 指纹变化时，实锤服务已更新并切换主按钮为刷新整页', async () => {
    const localScript = document.createElement('script')
    localScript.type = 'text/plain'
    localScript.setAttribute('src', 'islands/ui.js?v=3.7.7-old-stamp')
    document.head.append(localScript)
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = { platform: 'web' }

    const fetchSpy = vi.spyOn(globalThis, 'fetch').mockResolvedValue(
      new Response(
        '<!doctype html><html><body><script type="module" src="islands/ui.js?v=3.7.8-new-stamp"></script></body></html>',
        { status: 200, headers: { 'content-type': 'text/html; charset=utf-8' } },
      ),
    )

    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new TypeError('Failed to fetch dynamically imported module: https://example.com/islands/chunks/accounts-page-old.js'),
    ))

    dispatchPage('accounts')
    await flushMutations()
    await flushMutations()

    expect(fetchSpy).toHaveBeenCalledTimes(1)
    expect(fetchSpy).toHaveBeenCalledWith(
      window.location.href,
      expect.objectContaining({ cache: 'no-store', credentials: 'same-origin' }),
    )

    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('version-updated')
    expect(errorBox.querySelector('.island-page-error-title')?.textContent).toBe('服务已更新，请刷新整页')
    const actionBtns = [...errorBox.querySelectorAll<HTMLButtonElement>('.island-page-error-actions button')]
    expect(actionBtns).toHaveLength(1)
    expect(actionBtns[0].dataset.action).toBe('reload-page')
    expect(actionBtns[0].classList.contains('is-primary')).toBe(true)
    expect(errorBox.querySelector('pre')?.textContent).toContain('服务已更新，旧版页面资源已失效')
  })

  it('网页端探针遇到 401/403/404 或重定向到登录页时，提示会话/入口失效并优先引导刷新整页', async () => {
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = { platform: 'web' }
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(new Response('Unauthorized', { status: 401 }))

    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new TypeError('Failed to fetch dynamically imported module: https://example.com/islands/chunks/accounts-page-x.js'),
    ))

    dispatchPage('accounts')
    await flushMutations()
    await flushMutations()

    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('auth-expired')
    expect(errorBox.querySelector('.island-page-error-title')?.textContent).toBe('访问会话或安全入口已失效')
    const actionBtns = [...errorBox.querySelectorAll<HTMLButtonElement>('.island-page-error-actions button')]
    expect(actionBtns).toHaveLength(1)
    expect(actionBtns[0].dataset.action).toBe('reload-page')
    expect(errorBox.querySelector('pre')?.textContent).toContain('HTTP 401')
  })

  it('网页端探针重定向至登录页时，识别为会话失效并优先引导刷新整页', async () => {
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = { platform: 'web' }
    const redirectedResp = new Response('<html><body>login</body></html>', { status: 200 })
    Object.defineProperty(redirectedResp, 'url', { value: 'https://panel.example.com/safe/login' })
    vi.spyOn(globalThis, 'fetch').mockResolvedValue(redirectedResp)

    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new TypeError('Failed to fetch dynamically imported module: https://panel.example.com/safe/islands/chunks/accounts-page-x.js'),
    ))

    dispatchPage('accounts')
    await flushMutations()
    await flushMutations()

    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('auth-expired')
    expect(errorBox.querySelector('.island-page-error-title')?.textContent).toBe('访问会话或安全入口已失效')
    expect(errorBox.querySelector('pre')?.textContent).toContain('重定向至登录页')
  })

  it('真实网络异常保留重新加载与刷新整页双按钮，且支持一键复制诊断详情', async () => {
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = { platform: 'web' }
    vi.spyOn(globalThis, 'fetch').mockRejectedValue(new TypeError('Failed to fetch'))
    const writeText = vi.fn().mockResolvedValue(undefined)
    Object.defineProperty(navigator, 'clipboard', {
      value: { writeText },
      configurable: true,
    })

    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new TypeError('Failed to fetch dynamically imported module: https://example.com/islands/chunks/accounts-page-net.js'),
    ))

    dispatchPage('accounts')
    await flushMutations()
    await flushMutations()

    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('chunk-fetch')
    const actionBtns = [...errorBox.querySelectorAll<HTMLButtonElement>('.island-page-error-actions button')]
    expect(actionBtns.map(btn => btn.dataset.action)).toEqual(['retry', 'reload-page'])

    const copyBtn = errorBox.querySelector<HTMLButtonElement>('.island-page-copy-btn')!
    copyBtn.click()
    await flushMutations()
    expect(writeText).toHaveBeenCalledTimes(1)
    expect(writeText.mock.calls[0][0]).toContain('页面：accounts')
    expect(writeText.mock.calls[0][0]).toContain('首页探活失败')
    expect(copyBtn.textContent).toBe('已复制')
  })

  it('Tauri 桌面端分片下载失败时不发起网页端 HTML 探针', async () => {
    ;(window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop = { platform: 'windows' }
    const fetchSpy = vi.spyOn(globalThis, 'fetch')

    const { registerPageLoader } = await loadLazyModule()
    registerPageLoader('accounts', () => Promise.reject(
      new TypeError('Failed to fetch dynamically imported module: tauri://localhost/islands/chunks/accounts-page-x.js'),
    ))

    dispatchPage('accounts')
    await flushMutations()

    expect(fetchSpy).not.toHaveBeenCalled()
    const errorBox = document.querySelector<HTMLElement>('[data-island-placeholder="error"]')!
    expect(errorBox.dataset.errorKind).toBe('chunk-fetch')
    expect(errorBox.querySelector('pre')?.textContent).toContain('未执行（桌面端无需网页探针）')
  })
})
