// @vitest-environment happy-dom
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { COLUMNS as REQUEST_COLUMNS } from './requests/requests-page-state'

const REPO_ROOT = resolve(import.meta.dirname, '../../..')
const TABLE_COLUMNS_JS = readFileSync(resolve(REPO_ROOT, 'ui/table-columns.js'), 'utf-8')
const PAGE_REQUESTS_CSS = readFileSync(resolve(REPO_ROOT, 'ui/css/page-requests.css'), 'utf-8')
const MODELS_PANEL_STATE_TS = readFileSync(resolve(import.meta.dirname, 'models-panel-state.ts'), 'utf-8')

function extractModelsColumnKeys(): string[] {
  const match = MODELS_PANEL_STATE_TS.match(/const COLUMNS:\s*ColumnDecl\[\]\s*=\s*\[([\s\S]*?)\n\]/)
  if (!match) throw new Error('Could not locate COLUMNS in models-panel-state.ts')
  return [...match[1].matchAll(/key:\s*'([^']+)'/g)].map(item => item[1])
}

function loadTableColumnsScript(): void {
  window.eval(TABLE_COLUMNS_JS)
}

function extractRegisteredKeys(tableId: string): string[] {
  const blockRe = new RegExp(`id:\\s*'${tableId}'[\\s\\S]*?columns:\\s*\\[([\\s\\S]*?)\\],`)
  const match = TABLE_COLUMNS_JS.match(blockRe)
  if (!match) throw new Error(`Could not locate table ${tableId} in table-columns.js`)
  return [...match[1].matchAll(/key:\s*'([^']+)'/g)].map(item => item[1])
}

function splitCssTracks(value: string): string[] {
  const tracks: string[] = []
  let depth = 0
  let current = ''
  for (const ch of value.trim()) {
    if (ch === '(') depth += 1
    else if (ch === ')') depth -= 1
    if (ch === ' ' && depth === 0) {
      if (current) {
        tracks.push(current)
        current = ''
      }
    } else {
      current += ch
    }
  }
  if (current) tracks.push(current)
  return tracks
}

describe('table-columns registration & grid tracks (#1090, #1093)', () => {
  beforeEach(() => {
    document.body.innerHTML = ''
    localStorage.clear()
    delete (window as unknown as Record<string, unknown>).wbTableColumns
    delete (window as unknown as Record<string, unknown>).wbModelsPanel
    delete (window as unknown as Record<string, unknown>).wbRequestsPanel
    ;(window as unknown as Record<string, unknown>).wbI18n = { t: (s: string) => s }
  })

  afterEach(() => {
    document.body.innerHTML = ''
    localStorage.clear()
  })

  it('keeps models.columns in sync with models-panel-state.ts COLUMNS including fingerprint', () => {
    const expected = extractModelsColumnKeys()
    const registered = extractRegisteredKeys('models')
    expect(registered).toEqual(expected)
    expect(registered).toContain('fingerprint')
  })

  it('keeps requests.columns in sync with requests-page-state.ts COLUMNS including clientIp', () => {
    const expected = REQUEST_COLUMNS.map(column => column.key)
    const registered = extractRegisteredKeys('requests')
    expect(registered).toEqual(expected)
    expect(registered).toContain('clientIp')
  })

  it('renders grip, persists width, and counts minWidth for models fingerprint column', () => {
    const visibleKeys = ['check', 'model', 'fingerprint', 'pricing', 'spec', 'alias', 'act']
    document.body.innerHTML = `
      <div class="page" data-page="gateway">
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
    `
    ;(window as unknown as Record<string, unknown>).wbModelsPanel = {
      visibleColumns: () => visibleKeys.map(key => ({ key })),
    }

    localStorage.setItem('agent2api-col-widths:models', JSON.stringify({
      _v: 4,
      fingerprint: 210,
    }))

    loadTableColumnsScript()
    const api = (window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns
    api?.repaint?.('models')

    const table = document.querySelector<HTMLTableElement>('table.models-table')!
    const fpTh = table.querySelector<HTMLTableCellElement>('th[data-col="fingerprint"]')!
    const fpCol = table.querySelector<HTMLTableColElement>('col[data-col="fingerprint"]')!

    expect(fpTh.querySelector('.col-grip')).not.toBeNull()
    expect(fpCol.style.width).toBe('210px')
    // 38 + 216 + 210 + 156 + 128 + 342 + 128 = 1218
    expect(table.style.minWidth).toBe('1218px')

    // Double-clicking the fingerprint grip resets the override and recalculates minWidth with default 112px.
    const grip = fpTh.querySelector<HTMLElement>('.col-grip')!
    grip.dispatchEvent(new MouseEvent('dblclick', { bubbles: true }))
    expect(fpCol.style.width).toBe('')
    // 38 + 216 + 112 + 156 + 128 + 342 + 128 = 1120
    expect(table.style.minWidth).toBe('1120px')
  })

  it('writes complete --req-cols tracks and grips when clientIp or all hidden columns are visible', () => {
    const mountRequestsTable = (visibleCols: typeof REQUEST_COLUMNS) => {
      document.body.innerHTML = `
        <div id="req-list">
          <div class="req-head">
            ${visibleCols.map(column => `<div class="${column.sel.slice(1)}">${column.key}</div>`).join('')}
          </div>
        </div>
      `
      ;(window as unknown as Record<string, unknown>).wbRequestsPanel = {
        visibleColumns: () => visibleCols.map(column => ({ key: column.key })),
      }
    }

    // Scenario A: default columns + clientIp
    const withClientIp = REQUEST_COLUMNS.filter(column => column.visible !== false || column.key === 'clientIp')
    mountRequestsTable(withClientIp)
    loadTableColumnsScript()
    const api = (window as unknown as { wbTableColumns?: { repaint?: (id: string) => void } }).wbTableColumns
    api?.repaint?.('requests')

    const listA = document.querySelector<HTMLElement>('#req-list')!
    expect(listA.querySelector('.req-client-ip .col-grip')).not.toBeNull()
    expect(splitCssTracks(listA.style.getPropertyValue('--req-cols'))).toHaveLength(withClientIp.length)

    // Scenario B: all 14 columns visible with zero overrides must NOT fall back to 10-track CSS default
    mountRequestsTable(REQUEST_COLUMNS)
    api?.repaint?.('requests')

    const listB = document.querySelector<HTMLElement>('#req-list')!
    const tracksB = splitCssTracks(listB.style.getPropertyValue('--req-cols'))
    expect(tracksB).toHaveLength(REQUEST_COLUMNS.length)
    expect(listB.querySelector('.req-client-ip .col-grip')).not.toBeNull()
    expect(listB.querySelector('.req-id .col-grip')).not.toBeNull()
    expect(listB.querySelector('.req-error-cell .col-grip')).not.toBeNull()
    expect(listB.querySelector('.req-detail .col-grip')).not.toBeNull()
  })

  it('handles clientIp and id hidden columns inside <=1080px narrow media query', () => {
    const narrowIdx = PAGE_REQUESTS_CSS.indexOf('@media (max-width: 1080px)')
    expect(narrowIdx).toBeGreaterThan(-1)
    const narrowBlock = PAGE_REQUESTS_CSS.slice(narrowIdx)
    expect(narrowBlock).toContain('.req-head .req-client-ip')
    expect(narrowBlock).toContain('.req-head .req-id')
    expect(narrowBlock).toContain('.req-row .req-client-ip')
    expect(narrowBlock).toContain('.req-row .req-id')
  })
})
