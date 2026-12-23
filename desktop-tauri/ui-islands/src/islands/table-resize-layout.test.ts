// @vitest-environment happy-dom
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { bindColumnGrips, resolvedColumnWidths, syncTableLayout, tableLayoutStyle, tableMinWidth } from './accounts-columns'

const REPO_ROOT = resolve(import.meta.dirname, '../../..')
const TABLE_COLUMNS_JS = readFileSync(resolve(REPO_ROOT, 'ui/table-columns.js'), 'utf-8')
const PAGE_ACCOUNTS_CSS = readFileSync(resolve(REPO_ROOT, 'ui/css/page-accounts-table.css'), 'utf-8')

function loadTableColumnsScript(): void {
  window.eval(TABLE_COLUMNS_JS)
}

describe('models table resize minWidth enforcement (#1091)', () => {
  beforeEach(() => {
    document.body.innerHTML = ''
    localStorage.clear()
    delete (window as unknown as Record<string, unknown>).wbTableColumns
    delete (window as unknown as Record<string, unknown>).wbModelsPanel
    ;(window as unknown as Record<string, unknown>).wbI18n = { t: (s: string) => s }
  })

  afterEach(() => {
    document.body.innerHTML = ''
    localStorage.clear()
  })

  it('never compresses non-dragged columns below minWidth and grows table width when overflowing', () => {
    const visibleKeys = ['check', 'model', 'rate', 'pricing', 'spec', 'alias', 'act']
    const minByKey: Record<string, number> = {
      check: 38,
      model: 216,
      rate: 64,
      pricing: 156,
      spec: 128,
      alias: 342,
      act: 128,
    }

    document.body.innerHTML = `
      <div class="page" data-page="gateway">
        <div class="models-table-wrap">
          <table class="models-table">
            <colgroup>
              ${visibleKeys.map(key => `<col data-col="${key}" />`).join('')}
            </colgroup>
            <thead>
              <tr>
                ${visibleKeys.map(key => `<th data-col="${key}">${key}</th>`).join('')}
              </tr>
            </thead>
          </table>
        </div>
      </div>
    `
    const wrap = document.querySelector<HTMLElement>('.models-table-wrap')!
    Object.defineProperty(wrap, 'clientWidth', { configurable: true, value: 1100 })

    ;(window as unknown as Record<string, unknown>).wbModelsPanel = {
      visibleColumns: () => visibleKeys.map(key => ({ key })),
    }

    // Drag alias to 621px: floor sum = 38+216+64+156+128+621+128 = 1351px > 1100px
    localStorage.setItem('agent2api-col-widths:models', JSON.stringify({ _v: 4, alias: 621 }))
    loadTableColumnsScript()
    const api = (window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns
    api?.repaint?.('models')

    const table = document.querySelector<HTMLTableElement>('table.models-table')!
    for (const key of visibleKeys) {
      const col = table.querySelector<HTMLTableColElement>(`col[data-col="${key}"]`)!
      const px = parseInt(col.style.width, 10)
      expect(px).toBeGreaterThanOrEqual(minByKey[key])
    }
    expect(table.querySelector<HTMLTableColElement>('col[data-col="alias"]')!.style.width).toBe('621px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="act"]')!.style.width).toBe('128px')
    expect(table.style.minWidth).toBe('1351px')
    expect(table.style.width).toBe('1351px')
  })

  it('ignores legacy unversioned models widths, preserves narrow dragged widths on reload, and never leaves right-side void', () => {
    const visibleKeys = ['check', 'model', 'fingerprint', 'pricing', 'spec', 'alias', 'act']
    const mount = () => {
      document.body.innerHTML = `
        <div class="page" data-page="gateway">
          <div class="models-table-wrap">
            <table class="models-table">
              <colgroup>
                ${visibleKeys.map(key => `<col data-col="${key}" />`).join('')}
              </colgroup>
              <thead>
                <tr>
                  ${visibleKeys.map(key => `<th data-col="${key}">${key}</th>`).join('')}
                </tr>
              </thead>
            </table>
          </div>
        </div>
      `
      const wrap = document.querySelector<HTMLElement>('.models-table-wrap')!
      Object.defineProperty(wrap, 'clientWidth', { configurable: true, value: 927 })
      ;(window as unknown as Record<string, unknown>).wbModelsPanel = {
        visibleColumns: () => visibleKeys.map(key => ({ key })),
      }
    }

    // Legacy v1 stuck cache (1002px) must be ignored automatically on upgrade
    localStorage.setItem('agent2api-col-widths:models', JSON.stringify({
      model: 168, fingerprint: 132, pricing: 110, spec: 126, alias: 260, act: 168,
    }))
    mount()
    loadTableColumnsScript()
    const api = (window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns
    api?.repaint?.('models')

    const table = document.querySelector<HTMLTableElement>('table.models-table')!
    // Default 7 columns sum = 38 + 216 + 112 + 156 + 128 + 342 + 128 = 1120 > 927 (scrolls cleanly like Excel!)
    expect(table.style.minWidth).toBe('1120px')
    expect(table.style.width).toBe('')

    const modelTh = table.querySelector<HTMLTableCellElement>('th[data-col="model"]')!
    modelTh.getBoundingClientRect = () => ({ width: 216 } as DOMRect)
    const modelGrip = modelTh.querySelector<HTMLElement>('.col-grip')!
    modelGrip.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 300, pointerId: 10, bubbles: true }))
    window.dispatchEvent(new PointerEvent('pointermove', { buttons: 1, clientX: 168, pointerId: 10 }))
    window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 10 }))

    // User can shrink model column from 216px to 84px (down to 56px floor)
    expect(table.querySelector<HTMLTableColElement>('col[data-col="model"]')!.style.width).toBe('84px')

    // Action column cannot be shrunk below its compact button floor (108px)
    const actTh = table.querySelector<HTMLTableCellElement>('th[data-col="act"]')!
    actTh.getBoundingClientRect = () => ({ width: 128 } as DOMRect)
    const actGrip = actTh.querySelector<HTMLElement>('.col-grip')!
    actGrip.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 900, pointerId: 11, bubbles: true }))
    window.dispatchEvent(new PointerEvent('pointermove', { buttons: 1, clientX: 700, pointerId: 11 }))
    window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 11 }))
    expect(table.querySelector<HTMLTableColElement>('col[data-col="act"]')!.style.width).toBe('108px')

    // Reloading must preserve narrowed 84px model column (not snap back to 216px!)
    delete (window as unknown as Record<string, unknown>).wbTableColumns
    mount()
    loadTableColumnsScript()
    ;(window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns?.repaint?.('models')
    const reloaded = document.querySelector<HTMLTableElement>('table.models-table')!
    expect(reloaded.querySelector<HTMLTableColElement>('col[data-col="model"]')!.style.width).toBe('84px')

    // When ALL columns have v4 overrides summing < containerWidth, table still fills 927px (no right-side void)
    localStorage.setItem('agent2api-col-widths:models', JSON.stringify({
      _v: 4, model: 80, fingerprint: 80, pricing: 80, spec: 90, alias: 200, act: 128,
    }))
    delete (window as unknown as Record<string, unknown>).wbTableColumns
    mount()
    loadTableColumnsScript()
    ;(window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns?.repaint?.('models')
    const filled = document.querySelector<HTMLTableElement>('table.models-table')!
    expect(filled.style.width).toBe('927px')
    expect(parseInt(filled.querySelector<HTMLTableColElement>('col[data-col="alias"]')!.style.width, 10)).toBeGreaterThan(200)
  })

  it('distributes surplus only to non-overridden non-fixed columns and keeps dragged & fixed columns exact', () => {
    const visibleKeys = ['check', 'model', 'rate', 'pricing', 'spec', 'alias', 'act']
    document.body.innerHTML = `
      <div class="page" data-page="gateway">
        <div class="models-table-wrap">
          <table class="models-table">
            <colgroup>
              ${visibleKeys.map(key => `<col data-col="${key}" />`).join('')}
            </colgroup>
            <thead>
              <tr>
                ${visibleKeys.map(key => `<th data-col="${key}">${key}</th>`).join('')}
              </tr>
            </thead>
          </table>
        </div>
      </div>
    `
    const wrap = document.querySelector<HTMLElement>('.models-table-wrap')!
    Object.defineProperty(wrap, 'clientWidth', { configurable: true, value: 1349 })

    ;(window as unknown as Record<string, unknown>).wbModelsPanel = {
      visibleColumns: () => visibleKeys.map(key => ({ key })),
    }

    localStorage.setItem('agent2api-col-widths:models', JSON.stringify({ _v: 4, alias: 260 }))
    loadTableColumnsScript()
    const api = (window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns
    api?.repaint?.('models')

    const table = document.querySelector<HTMLTableElement>('table.models-table')!
    expect(table.querySelector<HTMLTableColElement>('col[data-col="check"]')!.style.width).toBe('38px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="alias"]')!.style.width).toBe('260px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="act"]')!.style.width).toBe('128px')
    expect(table.style.width).toBe('1349px')

    const sum = visibleKeys.reduce((acc, key) => {
      const col = table.querySelector<HTMLTableColElement>(`col[data-col="${key}"]`)!
      return acc + parseInt(col.style.width, 10)
    }, 0)
    expect(sum).toBe(1349)
  })
})

describe('accounts table live resize & sticky actions (#1092)', () => {
  const defaultKeys = ['pick', 'order', 'account', 'proxy', 'connections', 'status', 'limits', 'expiry', 'usage', 'actions']

  function mountAccountsTable(): { host: HTMLElement; table: HTMLTableElement } {
    document.body.innerHTML = `
      <div class="acct-table-wrap">
        <table class="acct-table">
          <colgroup>
            ${defaultKeys.map(key => `<col data-col="${key}" />`).join('')}
          </colgroup>
          <thead>
            <tr>
              ${defaultKeys.map(key => `<th data-col="${key}" class="cell-${key}">${key}<span class="col-grip"></span></th>`).join('')}
            </tr>
          </thead>
        </table>
      </div>
    `
    const host = document.querySelector<HTMLElement>('.acct-table-wrap')!
    const table = document.querySelector<HTMLTableElement>('table.acct-table')!
    const initial = tableLayoutStyle(defaultKeys)
    table.style.minWidth = initial.minWidth
    if (initial.width) table.style.width = initial.width
    return { host, table }
  }

  afterEach(() => {
    document.body.innerHTML = ''
    localStorage.clear()
  })

  it('updates table minWidth live during fixed-column drag with zero jump on mouseup', () => {
    const { host, table } = mountAccountsTable()
    bindColumnGrips(host, () => {})

    const usageCol = table.querySelector<HTMLTableColElement>('col[data-col="usage"]')!
    usageCol.getBoundingClientRect = () => ({ width: 308 } as DOMRect)
    const usageGrip = table.querySelector<HTMLElement>('th[data-col="usage"] .col-grip')!

    const baseMin = tableMinWidth(defaultKeys) // 1541
    expect(table.style.minWidth).toBe(`${baseMin}px`)

    usageGrip.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 500, pointerId: 1, bubbles: true }))
    window.dispatchEvent(new PointerEvent('pointermove', { buttons: 1, clientX: 650, pointerId: 1 }))

    // Immediately updated DURING drag (before pointerup!)
    expect(usageCol.style.width).toBe('458px')
    expect(table.style.minWidth).toBe(`${baseMin + 150}px`)
    expect(table.style.width).toBe('')

    window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 1 }))
    const afterStyle = tableLayoutStyle(defaultKeys)
    expect(afterStyle.minWidth).toBe(table.style.minWidth)
    expect(afterStyle.width).toBeUndefined()

    // Reset usage column back to default so subsequent tests start clean
    usageGrip.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    expect(table.style.minWidth).toBe(`${baseMin}px`)
  })

  it('locks table width to max(sum, containerWidth) when dragging the sole flex account column to prevent right-side void', () => {
    const { host, table } = mountAccountsTable()
    Object.defineProperty(host, 'clientWidth', { configurable: true, value: 1400 })
    bindColumnGrips(host, () => {})

    const accountCol = table.querySelector<HTMLTableColElement>('col[data-col="account"]')!
    accountCol.getBoundingClientRect = () => ({ width: 300 } as DOMRect)
    const accountGrip = table.querySelector<HTMLElement>('th[data-col="account"] .col-grip')!

    accountGrip.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 500, pointerId: 2, bubbles: true }))
    window.dispatchEvent(new PointerEvent('pointermove', { buttons: 1, clientX: 200, pointerId: 2 }))

    // Clamped to MIN_WIDTH = 56 -> sum = 1217 + 56 = 1273px < 1400px -> usage absorbs 127px so table fills 1400px without bloating actions
    expect(accountCol.style.width).toBe('56px')
    expect(table.style.minWidth).toBe('1400px')
    expect(table.style.width).toBe('1400px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="usage"]')!.style.width).toBe('435px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="actions"]')!.style.width).toBe('176px')

    window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 2 }))
    expect(tableLayoutStyle(defaultKeys)).toEqual({ minWidth: '1273px', width: '1273px' })
    expect(tableLayoutStyle(defaultKeys, 1400)).toEqual({ minWidth: '1400px', width: '1400px', '--acct-viewport-w': '1400px' })
    expect(resolvedColumnWidths(defaultKeys, 1400).usage).toBe(435)
    expect(resolvedColumnWidths(defaultKeys, 1400).actions).toBe(176)

    // Double-click restores account to flexible column and restores usage/actions to defaults
    accountGrip.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    syncTableLayout(table)
    expect(table.style.width).toBe('')
    expect(table.style.minWidth).toBe('1517px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="usage"]')!.style.width).toBe('308px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="actions"]')!.style.width).toBe('176px')
  })

  it('pins the accounts actions column sticky to the right edge and lets users shrink it tightly to the button width', () => {
    const { host, table } = mountAccountsTable()
    const tbody = document.createElement('tbody')
    tbody.innerHTML = '<tr><td class="cell-actions" style="padding: 7px 8px"><div class="acct-actions"><button>切号</button><button>余额</button><button>设置</button><button>…</button></div></td></tr>'
    table.appendChild(tbody)
    const buttons = [...tbody.querySelectorAll('button')]
    const btnWidths = [40, 40, 40, 28]
    buttons.forEach((btn, idx) => {
      btn.getBoundingClientRect = () => ({ width: btnWidths[idx] } as DOMRect)
    })
    bindColumnGrips(host, () => {})

    const actionsCol = table.querySelector<HTMLTableColElement>('col[data-col="actions"]')!
    actionsCol.getBoundingClientRect = () => ({ width: 220 } as DOMRect)
    const actionsGrip = table.querySelector<HTMLElement>('th[data-col="actions"] .col-grip')!

    // 40+40+40+28 + 3*4 gap + 16 pad + 2 tol = 178px (even when starting from 220px!)
    actionsGrip.dispatchEvent(new PointerEvent('pointerdown', { button: 0, clientX: 800, pointerId: 3, bubbles: true }))
    window.dispatchEvent(new PointerEvent('pointermove', { buttons: 1, clientX: 650, pointerId: 3 }))
    expect(actionsCol.style.width).toBe('178px')
    window.dispatchEvent(new PointerEvent('pointerup', { pointerId: 3 }))
    actionsGrip.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))

    expect(PAGE_ACCOUNTS_CSS).toContain('.acct-table thead th[data-col="actions"]')
    expect(PAGE_ACCOUNTS_CSS).toContain('.acct-table tbody td.cell-actions')
    expect(PAGE_ACCOUNTS_CSS).toContain('position: sticky;')
    expect(PAGE_ACCOUNTS_CSS).toContain('right: 0;')
    expect(PAGE_ACCOUNTS_CSS).toContain('min-width: 104px;')
    expect(PAGE_ACCOUNTS_CSS).toContain('overflow: hidden;')
    expect(PAGE_ACCOUNTS_CSS).toContain('color-mix(in srgb, var(--primary) 12%, var(--surface))')
    expect(PAGE_ACCOUNTS_CSS).toContain('color-mix(in srgb, var(--primary) 16%, var(--surface))')
    expect(PAGE_ACCOUNTS_CSS).not.toContain('color-mix(in srgb, var(--primary-soft) 100%, var(--surface))')
  })

  it('includes registered fingerprint column in models minWidth enforcement', () => {
    const visibleKeys = ['check', 'model', 'fingerprint', 'rate', 'pricing', 'spec', 'alias', 'act']
    document.body.innerHTML = `
      <div class="page" data-page="gateway">
        <div class="models-table-wrap">
          <table class="models-table">
            <colgroup>
              ${visibleKeys.map(key => `<col data-col="${key}" />`).join('')}
            </colgroup>
            <thead>
              <tr>
                ${visibleKeys.map(key => `<th data-col="${key}">${key}</th>`).join('')}
              </tr>
            </thead>
          </table>
        </div>
      </div>
    `
    const wrap = document.querySelector<HTMLElement>('.models-table-wrap')!
    Object.defineProperty(wrap, 'clientWidth', { configurable: true, value: 1100 })
    ;(window as unknown as Record<string, unknown>).wbModelsPanel = {
      visibleColumns: () => visibleKeys.map(key => ({ key })),
    }
    localStorage.setItem('agent2api-col-widths:models', JSON.stringify({ _v: 4, alias: 400 }))
    loadTableColumnsScript()
    const api = (window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns
    api?.repaint?.('models')
    const table = document.querySelector<HTMLTableElement>('table.models-table')!
    // 38 + 216 + 112 + 64 + 156 + 128 + 400 + 128 = 1242 > 1100 (grows to fit cleanly with horizontal scroll)
    expect(table.querySelector<HTMLTableColElement>('col[data-col="fingerprint"]')!.style.width).toBe('112px')
    expect(table.querySelector<HTMLTableColElement>('col[data-col="alias"]')!.style.width).toBe('400px')
    expect(table.style.minWidth).toBe('1242px')
    expect(table.style.width).toBe('1242px')
  })
})
