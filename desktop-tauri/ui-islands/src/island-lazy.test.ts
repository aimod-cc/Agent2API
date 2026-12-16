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
    expect(gatewayPane?.textContent).toContain('排队等待')
    expect(gatewayPane?.textContent).toContain('调试模式')
    expect(aboutPane?.classList.contains('active')).toBe(true)
    expect(aboutPane?.textContent).toContain('桌面客户端')
    expect(aboutPane?.textContent).toContain('远端服务器')
    expect(aboutPane?.textContent).toContain('关于作者')
    expect((systemPane?.textContent || '').trim().length).toBeGreaterThan(0)
  })
})
