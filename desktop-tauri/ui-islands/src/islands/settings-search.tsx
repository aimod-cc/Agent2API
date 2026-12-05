import * as React from 'react'
import { Card, InputGroup, InputGroupAddon, InputGroupButton, InputGroupInput, cn } from '@ui'
import { t } from '../i18n'
import { shared } from './settings-model'
import {
  splitSearchTokens,
  type SettingsSearchEntry,
  type SettingsSearchGroup,
} from './settings-search-index'

function iconHtml(name: string, size: number): string {
  return shared().wbIcons?.icon?.(name, size) || ''
}

function SearchIcon() {
  return (
    <svg width='14' height='14' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='1.8' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <circle cx='11' cy='11' r='7.5' />
      <path d='m20 20-3.8-3.8' />
    </svg>
  )
}

function ClearIcon() {
  return (
    <svg width='13' height='13' viewBox='0 0 24 24' fill='none' stroke='currentColor' strokeWidth='2' strokeLinecap='round' strokeLinejoin='round' aria-hidden='true'>
      <path d='M18 6 6 18M6 6l12 12' />
    </svg>
  )
}

function HighlightText({ text, tokens }: { text: string; tokens: string[] }) {
  if (!text || !tokens.length) return <>{text}</>
  const escaped = tokens
    .map(token => token.replace(/[.*+?^${}()|[\]\\]/g, '\\$&'))
    .sort((a, b) => b.length - a.length)
  const regex = new RegExp(`(${escaped.join('|')})`, 'gi')
  const parts = text.split(regex)
  if (parts.length <= 1) return <>{text}</>
  return (
    <>
      {parts.map((part, index) => (
        index % 2 === 1
          ? <mark key={index} className='settings-search-mark'>{part}</mark>
          : <React.Fragment key={index}>{part}</React.Fragment>
      ))}
    </>
  )
}

export function SettingsSearchInput({
  value,
  onChange,
  onMove,
  onSubmit,
  onClear,
}: {
  value: string
  onChange: (next: string) => void
  onMove: (delta: number) => void
  onSubmit: () => void
  onClear: () => void
}) {
  const inputRef = React.useRef<HTMLInputElement | null>(null)

  return (
    <div className='settings-search-box'>
      <InputGroup className='h-8'>
        <InputGroupInput
          ref={inputRef}
          id='settings-search-input'
          type='text'
          role='searchbox'
          value={value}
          autoComplete='off'
          spellCheck={false}
          aria-label={t('搜索设置')}
          placeholder={t('搜索设置…')}
          onChange={event => onChange(event.target.value)}
          onKeyDown={event => {
            if (event.key === 'ArrowDown') {
              event.preventDefault()
              onMove(1)
            } else if (event.key === 'ArrowUp') {
              event.preventDefault()
              onMove(-1)
            } else if (event.key === 'Enter' && value.trim()) {
              event.preventDefault()
              onSubmit()
            } else if (event.key === 'Escape' && value) {
              event.preventDefault()
              onClear()
            }
          }}
        />
        <InputGroupAddon align='inline-start'>
          <SearchIcon />
        </InputGroupAddon>
        {value ? (
          <InputGroupAddon align='inline-end'>
            <InputGroupButton
              size='icon-xs'
              aria-label={t('清空搜索')}
              onClick={() => {
                onClear()
                inputRef.current?.focus()
              }}
            >
              <ClearIcon />
            </InputGroupButton>
          </InputGroupAddon>
        ) : null}
      </InputGroup>
    </div>
  )
}

export function SettingsSearchResults({
  query,
  groups,
  activeIndex,
  onHoverIndex,
  onSelect,
}: {
  query: string
  groups: SettingsSearchGroup[]
  activeIndex: number
  onHoverIndex: (index: number) => void
  onSelect: (entry: SettingsSearchEntry) => void
}) {
  const tokens = React.useMemo(() => splitSearchTokens(query), [query])

  if (!groups.length) {
    return (
      <Card render={<section />} className='panel'>
        <div className='flex flex-col items-center justify-center gap-1.5 px-6 py-12 text-center'>
          <div className='text-[13.5px] font-medium text-foreground'>{t('没有找到相关设置')}</div>
          <div className='text-[12px] text-muted-foreground'>
            {t('试试更换关键词，例如「退出登录」「主题」「超时」「备份」')}
          </div>
        </div>
      </Card>
    )
  }

  let runningIndex = 0

  return (
    <div className='settings-search-results flex flex-col gap-4' role='listbox' aria-label={t('设置搜索结果')}>
      {groups.map(group => (
        <section key={group.category} className='flex flex-col gap-1.5'>
          <div className='flex items-center gap-1.5 px-1 text-[12px] font-medium text-muted-foreground'>
            <span
              className='inline-grid size-4 place-items-center'
              aria-hidden
              dangerouslySetInnerHTML={{ __html: iconHtml(group.icon, 14) }}
            />
            <span>{group.label}</span>
          </div>
          <Card className='divide-y divide-hairline overflow-hidden'>
            {group.items.map(match => {
              const index = runningIndex++
              const selected = index === activeIndex
              return (
                <button
                  key={match.entry.id}
                  type='button'
                  role='option'
                  aria-selected={selected}
                  className={cn(
                    'settings-search-item flex w-full cursor-pointer items-center justify-between gap-3 border-0 bg-transparent px-4 py-3 text-left transition-colors',
                    selected ? 'bg-surface-2' : 'hover:bg-surface-2/70',
                  )}
                  onMouseEnter={() => onHoverIndex(index)}
                  onClick={() => onSelect(match.entry)}
                >
                  <div className='min-w-0 flex-1'>
                    <div className='text-[13.5px] font-medium text-foreground'>
                      <HighlightText text={match.entry.title} tokens={tokens} />
                    </div>
                    {match.entry.summary ? (
                      <div className='mt-0.5 line-clamp-2 text-[12px] leading-relaxed text-muted-foreground'>
                        <HighlightText text={match.entry.summary} tokens={tokens} />
                      </div>
                    ) : null}
                  </div>
                  <span
                    className='shrink-0 text-muted-foreground'
                    aria-hidden
                    dangerouslySetInnerHTML={{ __html: iconHtml('caretRight', 14) }}
                  />
                </button>
              )
            })}
          </Card>
        </section>
      ))}
    </div>
  )
}

let highlightTimer: number | null = null
let highlightedEl: HTMLElement | null = null

function locateTargetCard(
  pane: HTMLElement,
  entry: SettingsSearchEntry,
  allowFallback: boolean,
): HTMLElement | null {
  if (entry.selector) {
    const direct = pane.querySelector<HTMLElement>(entry.selector)
    if (direct) {
      return direct.closest<HTMLElement>('section.panel, [data-slot="card"]') || direct
    }
  }
  if (entry.heading) {
    const wanted = entry.heading.trim().toLowerCase()
    const heads = pane.querySelectorAll<HTMLElement>('[data-slot="card-title"], .panel-head h2, h2, h3')
    for (const head of heads) {
      if ((head.textContent?.trim().toLowerCase() || '') === wanted) {
        return head.closest<HTMLElement>('section.panel, [data-slot="card"]') || head
      }
    }
  }
  return allowFallback ? pane.querySelector<HTMLElement>('section.panel, [data-slot="card"]') : null
}

/**
 * 跳转到目标分类后滚动并短暂高亮目标卡片。
 * 若目标在折叠面板内（如「Cline 伪装头」），自动展开以便直接操作。
 */
export function scrollAndHighlightSetting(
  panesRoot: HTMLElement | null,
  entry: SettingsSearchEntry,
  allowFallback = true,
): boolean {
  if (!panesRoot) return false
  const pane = panesRoot.querySelector<HTMLElement>(`.settings-pane[data-cat="${entry.category}"]`)
  if (!pane) return false
  const card = locateTargetCard(pane, entry, allowFallback)
  if (!card) return false

  if (card.classList.contains('panel-fold') && !card.hasAttribute('data-open')) {
    card.querySelector<HTMLElement>('[data-slot="collapsible-trigger"], button')?.click()
  }

  if (highlightTimer !== null) {
    window.clearTimeout(highlightTimer)
    highlightTimer = null
  }
  if (highlightedEl) {
    highlightedEl.classList.remove('settings-search-hit')
    highlightedEl = null
  }

  card.scrollIntoView({ behavior: 'smooth', block: 'center' })
  // 强制重排，确保连续两次搜到同一张卡也能重播高亮动画
  void card.offsetWidth
  card.classList.add('settings-search-hit')
  highlightedEl = card
  highlightTimer = window.setTimeout(() => {
    card.classList.remove('settings-search-hit')
    if (highlightedEl === card) highlightedEl = null
    highlightTimer = null
  }, 1800)
  return true
}
