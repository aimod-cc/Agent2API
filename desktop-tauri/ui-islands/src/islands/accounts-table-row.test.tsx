import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it } from 'vitest'
import { ACCOUNTS_VIRTUAL_THRESHOLD, AccountsListBody } from './accounts-list-body'
import { AccountTableRow, type AccountRowColumn } from './accounts-table-row'
import type { AccountGroup } from './accounts-domain'
import type { AccountRecord } from './accounts-shared'

;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true

function installStubs(accounts: AccountRecord[]) {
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
  ;(window as unknown as { wbApp?: unknown }).wbApp = {
    getState: () => ({
      accounts: {
        accounts,
        summary: { total: accounts.length, enabled: 65, disabled: 0, limited: 1 },
      },
    }),
  }
}

function makeAccount(id: string, provider = 'workbuddy', index = 0): AccountRecord {
  return {
    id,
    name: `账号-${index}`,
    provider,
    enabled: index < 65,
    priority: index + 1,
    addedAt: 1_700_000_000_000 + index,
    cooldownUntil: index === 0 ? Date.now() + 60_000 : undefined,
  }
}

const ALL_COLUMNS: AccountRowColumn[] = [
  { key: 'pick', align: 'center' },
  { key: 'order', align: 'center' },
  { key: 'account', align: 'left' },
  { key: 'proxy', align: 'center' },
  { key: 'connections', align: 'center' },
  { key: 'status', align: 'center' },
  { key: 'limits', align: 'center' },
  { key: 'expiry', align: 'center' },
  { key: 'usage', align: 'center' },
  { key: 'dailyburn', align: 'right' },
  { key: 'actions', align: 'center' },
]

describe('AccountTableRow 与虚拟列表渲染稳定性', () => {
  let container: HTMLDivElement
  let root: Root
  let originalGetBoundingClientRect: typeof HTMLElement.prototype.getBoundingClientRect

  beforeEach(() => {
    container = document.createElement('div')
    document.body.appendChild(container)
    root = createRoot(container)
    originalGetBoundingClientRect = HTMLElement.prototype.getBoundingClientRect
  })

  afterEach(() => {
    HTMLElement.prototype.getBoundingClientRect = originalGetBoundingClientRect
    act(() => {
      root.unmount()
    })
    container.remove()
    delete window.wbI18n
    delete (window as unknown as { wbApp?: unknown }).wbApp
  })

  it('单行 AccountTableRow 全列首次渲染不触发 React #185 无限更新循环', async () => {
    const account = makeAccount('acc-1')
    installStubs([account])

    await act(async () => {
      root.render(
        <table>
          <tbody>
            <AccountTableRow
              account={account}
              rank={1}
              position={1}
              columns={ALL_COLUMNS}
              columnsKey={ALL_COLUMNS.map(column => `${column.key}:${column.align}`).join('|')}
              namesHidden={false}
            />
          </tbody>
        </table>,
      )
    })

    expect(container.textContent).toContain('账号-0')
  })

  it('超过虚拟滚动阈值时 AccountsListBody 与 AccountTableRow 稳定渲染且只挂载可视窗口', async () => {
    HTMLElement.prototype.getBoundingClientRect = function getBoundingClientRect() {
      if (this.tagName === 'TR') {
        const height = this.classList.contains('grp-band') ? 52 : 96
        return { width: 1000, height, top: 0, left: 0, right: 1000, bottom: height, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
      }
      if (this.tagName === 'THEAD') {
        return { width: 1000, height: 32, top: 0, left: 0, right: 1000, bottom: 32, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
      }
      if (this.classList.contains('acct-scroll')) {
        return { width: 1000, height: 480, top: 0, left: 0, right: 1000, bottom: 480, x: 0, y: 0, toJSON: () => ({}) } as DOMRect
      }
      return originalGetBoundingClientRect.call(this)
    }

    const totalAccounts = ACCOUNTS_VIRTUAL_THRESHOLD + 6
    const accounts = Array.from({ length: totalAccounts }, (_, index) => makeAccount(`acc-${index + 1}`, 'workbuddy', index))
    installStubs(accounts)

    const group: AccountGroup = {
      provider: 'workbuddy',
      label: 'WorkBuddy',
      accounts,
      members: accounts,
      queueMembers: accounts,
      rank: 1,
      enabled: totalAccounts - 1,
      disabled: 0,
      limited: 1,
    }

    function Harness() {
      const scrollRef = React.useRef<HTMLDivElement | null>(null)
      const attachScrollRef = React.useCallback((node: HTMLDivElement | null) => {
        if (node) {
          Object.defineProperty(node, 'clientHeight', { configurable: true, value: 480 })
          Object.defineProperty(node, 'offsetHeight', { configurable: true, value: 480 })
        }
        scrollRef.current = node
      }, [])

      return (
        <div ref={attachScrollRef} className='acct-scroll' style={{ height: 480, overflow: 'auto' }}>
          <table>
            <thead>
              <tr>
                {ALL_COLUMNS.map(col => <th key={col.key}>{col.key}</th>)}
              </tr>
            </thead>
            <AccountsListBody
              groups={[group]}
              accounts={accounts}
              collapsed={new Set()}
              columns={ALL_COLUMNS.length}
              columnDefs={ALL_COLUMNS}
              continuous={true}
              loading={false}
              total={accounts.length}
              scrollRef={scrollRef}
              loadMore={async () => {}}
              renderRow={(account, rank, index, measure) => (
                <AccountTableRow
                  key={account.id}
                  account={account}
                  rank={rank}
                  position={rank}
                  columns={ALL_COLUMNS}
                  columnsKey={ALL_COLUMNS.map(column => `${column.key}:${column.align}`).join('|')}
                  index={index}
                  measure={measure}
                  namesHidden={false}
                />
              )}
            />
          </table>
        </div>
      )
    }

    await act(async () => {
      root.render(<Harness />)
    })

    const rows = container.querySelectorAll('tr.acct-row')
    expect(rows.length).toBeGreaterThan(0)
    expect(rows.length).toBeLessThan(accounts.length)
  })
})
