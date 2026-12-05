import { useLayoutEffect, useMemo, useRef, useState, type ReactNode } from 'react'
import {
  Badge,
  Button,
  Empty,
  EmptyDescription,
  EmptyTitle,
  InputGroup,
  InputGroupAddon,
  InputGroupButton,
  InputGroupInput,
  NavItem,
  NavList,
  SegmentedControl,
  SidebarGroupLabel,
  Spinner,
} from '@ui'
import { t } from '../ui-kit/src/i18n'
import type { DocsBundle, DocsPageItem, DocsSection, DocsSyncMeta } from './docs-bundle'
import { buildArticleMarkdown, DocsMarkdown } from './docs-markdown'
import { ProviderDocsTable } from './provider-docs-view'
import { documentText, type PluginProviderDocumentation } from './provider-docs'

type DocumentationBrowserProps = {
  origin: string
  bundle: DocsBundle | null
  meta: DocsSyncMeta | null
  loading: boolean
  refreshing: boolean
  packs: PluginProviderDocumentation[]
  addresses: ReactNode
  notice?: ReactNode
  onCopy: (text: string, label: string) => void | Promise<void>
  onRefresh: () => void | Promise<void>
}

type FlatDocEntry = {
  sectionId: string
  sectionTitle: string
  groupId: string
  groupTitle: string
  page: DocsPageItem
  searchHaystack: string
}

function formatSyncTime(ms: number): string {
  if (!ms) return ''
  try {
    const date = new Date(ms)
    const month = String(date.getMonth() + 1).padStart(2, '0')
    const day = String(date.getDate()).padStart(2, '0')
    const hour = String(date.getHours()).padStart(2, '0')
    const minute = String(date.getMinutes()).padStart(2, '0')
    return `${month}-${day} ${hour}:${minute}`
  } catch {
    return ''
  }
}

export function DocumentationBrowser({
  origin,
  bundle,
  meta,
  loading,
  refreshing,
  packs,
  addresses,
  notice,
  onCopy,
  onRefresh,
}: DocumentationBrowserProps) {
  const locale = (window as unknown as { wbI18n?: { locale(): string } }).wbI18n?.locale() || 'zh-Hans'
  const sections: DocsSection[] = bundle?.sections ?? []

  const providerSearchExtra = useMemo(() => packs.flatMap(pack => [
    pack.name,
    documentText(pack.description, locale),
    ...pack.providers.flatMap(provider => [
      provider.id,
      provider.label,
      ...provider.notes.map(note => documentText(note, locale)),
      ...Object.values(provider.capabilities).map(capability => documentText(capability.note, locale)),
    ]),
  ]).join('\n'), [packs, locale])

  const entries = useMemo<FlatDocEntry[]>(() => {
    const list: FlatDocEntry[] = []
    for (const section of sections) {
      for (const group of section.groups) {
        for (const page of group.pages) {
          const extra = page.slot === 'providers' ? providerSearchExtra : ''
          list.push({
            sectionId: section.id,
            sectionTitle: section.title,
            groupId: group.id,
            groupTitle: group.title,
            page,
            searchHaystack: [
              section.title,
              group.title,
              page.title,
              page.description,
              page.path || '',
              page.markdown,
              extra,
            ].join('\n').toLowerCase(),
          })
        }
      }
    }
    return list
  }, [sections, providerSearchExtra])

  const [selected, setSelected] = useState('')
  const [query, setQuery] = useState('')
  const [menuOpen, setMenuOpen] = useState(false)
  const articleRef = useRef<HTMLElement>(null)
  const headingRef = useRef<HTMLHeadingElement>(null)
  const searchRef = useRef<HTMLInputElement>(null)
  const focusArticle = useRef(false)

  const active = entries.find(entry => entry.page.id === selected) ?? entries[0]
  const activeSection = sections.find(section => section.id === active?.sectionId) ?? sections[0]
  const sectionEntries = useMemo(
    () => entries.filter(entry => entry.sectionId === activeSection?.id),
    [entries, activeSection],
  )
  const currentIndex = sectionEntries.findIndex(entry => entry.page.id === active?.page.id)
  const previous = currentIndex > 0 ? sectionEntries[currentIndex - 1] : undefined
  const next = currentIndex >= 0 && currentIndex < sectionEntries.length - 1 ? sectionEntries[currentIndex + 1] : undefined

  const searching = query.trim().length > 0
  const searchResults = useMemo(() => {
    if (!searching) return []
    const terms = query.trim().toLowerCase().split(/\s+/).filter(Boolean)
    return entries.filter(entry => terms.every(term => entry.searchHaystack.includes(term)))
  }, [entries, query, searching])

  const activeMarkdown = useMemo(
    () => (active ? buildArticleMarkdown(active.page, origin, packs, locale) : ''),
    [active, origin, packs, locale],
  )

  useLayoutEffect(() => {
    if (active && selected !== active.page.id) setSelected(active.page.id)
    if (articleRef.current) articleRef.current.scrollTop = 0
    if (focusArticle.current) {
      focusArticle.current = false
      headingRef.current?.focus({ preventScroll: true })
    }
  }, [active, selected])

  function navigate(id: string) {
    focusArticle.current = true
    setSelected(id)
    setMenuOpen(false)
    setQuery('')
    if (active && id === active.page.id) {
      if (articleRef.current) articleRef.current.scrollTop = 0
      headingRef.current?.focus({ preventScroll: true })
      focusArticle.current = false
    }
  }

  function switchSection(sectionId: string) {
    const first = entries.find(entry => entry.sectionId === sectionId)
    if (first) navigate(first.page.id)
  }

  function clearSearch() {
    setQuery('')
    searchRef.current?.focus()
  }

  function pageLink(entry: FlatDocEntry, direction: 'previous' | 'next') {
    return (
      <Button
        variant='ghost'
        className={`docs-page-link docs-page-link-${direction}`}
        onClick={() => navigate(entry.page.id)}
      >
        <span className='docs-page-link-label'>
          {direction === 'previous' ? t('上一章') : t('下一章')}
        </span>
        <span className='docs-page-link-title'>{entry.page.title}</span>
        <span className='docs-page-link-arrow' aria-hidden='true'>{direction === 'previous' ? '←' : '→'}</span>
      </Button>
    )
  }

  const syncLabel = meta?.source === 'remote'
    ? (meta.syncedAt ? t('官网同步 · {time}', { time: formatSyncTime(meta.syncedAt) }) : t('已同步官网文档'))
    : t('内置文档')

  const sectionOptions = sections.map(section => ({ value: section.id, label: section.title }))

  return (
    <div className='docs-browser' data-menu-open={menuOpen ? 'true' : undefined}>
      <div className='docs-layout'>
        <aside className='docs-sidebar' aria-label={t('文档目录')}>
          <div className='docs-sidebar-head'>
            <div className='docs-sidebar-title'>{t('文档中心')}</div>
            {sectionOptions.length > 1 && activeSection ? (
              <SegmentedControl
                className='docs-section-switcher'
                value={activeSection.id}
                onValueChange={switchSection}
                aria-label={t('文档分类')}
                options={sectionOptions}
              />
            ) : null}
            <InputGroup className='docs-search'>
              <InputGroupInput
                ref={searchRef}
                type='search'
                value={query}
                autoComplete='off'
                placeholder={t('搜索文档、参数或接口…')}
                aria-label={t('搜索文档')}
                onChange={event => { setQuery(event.currentTarget.value); setMenuOpen(true) }}
                onKeyDown={event => {
                  if (event.key === 'Escape') {
                    event.preventDefault()
                    clearSearch()
                  } else if (event.key === 'Enter' && !event.nativeEvent.isComposing && searching && searchResults[0]) {
                    event.preventDefault()
                    navigate(searchResults[0].page.id)
                  }
                }}
              />
              <InputGroupAddon aria-hidden='true'>⌕</InputGroupAddon>
              {query ? (
                <InputGroupAddon align='inline-end'>
                  <InputGroupButton size='icon-xs' title={t('清除搜索')} aria-label={t('清除搜索')} onClick={clearSearch}>×</InputGroupButton>
                </InputGroupAddon>
              ) : null}
            </InputGroup>
            {active ? (
              <Button
                variant='ghost'
                className='docs-menu-toggle'
                aria-expanded={menuOpen || searching}
                aria-controls='docs-navigation'
                onClick={() => { if (searching) setQuery(''); setMenuOpen(!menuOpen) }}
              >
                <span className='docs-menu-current'>{active.page.title}</span>
                <span className='docs-menu-action'>{menuOpen || searching ? t('收起目录') : t('展开目录')}</span>
                <span aria-hidden='true'>{menuOpen || searching ? '−' : '+'}</span>
              </Button>
            ) : null}
          </div>

          <nav id='docs-navigation' className='docs-navigation' aria-label={t('文档目录')}>
            {searching ? (
              <>
                <div className='docs-search-summary' role='status'>
                  {t('找到 {count} 个章节', { count: searchResults.length })}
                </div>
                {searchResults.length ? (
                  <NavList className='docs-search-list'>
                    {searchResults.map(entry => (
                      <NavItem
                        key={entry.page.id}
                        active={active?.page.id === entry.page.id}
                        title={entry.page.title}
                        className='docs-search-item'
                        aria-controls='docs-article'
                        onClick={() => navigate(entry.page.id)}
                      >
                        <span className='docs-search-item-inner'>
                          <span className='docs-search-item-title'>{entry.page.title}</span>
                          <Badge variant='outline' shape='tag' className='docs-search-tag'>{entry.sectionTitle}</Badge>
                        </span>
                      </NavItem>
                    ))}
                  </NavList>
                ) : (
                  <Empty className='docs-search-empty'>
                    <EmptyTitle>{t('没有找到匹配的文档')}</EmptyTitle>
                    <EmptyDescription>{t('试试接口路径、参数名或其他关键词。')}</EmptyDescription>
                    <Button variant='outline' size='sm' onClick={clearSearch}>{t('清除搜索')}</Button>
                  </Empty>
                )}
              </>
            ) : activeSection ? (
              activeSection.groups.map(group => (
                <section key={group.id} className='docs-nav-group' aria-labelledby={`docs-group-${group.id}`}>
                  <SidebarGroupLabel id={`docs-group-${group.id}`} className='docs-group-head'>
                    <svg
                      className='docs-group-icon'
                      viewBox='0 0 24 24'
                      fill='none'
                      stroke='currentColor'
                      strokeWidth={1.7}
                      strokeLinecap='round'
                      strokeLinejoin='round'
                      aria-hidden='true'
                      focusable='false'
                    >
                      <path d='M3 7V6a2 2 0 0 1 2-2h4l3 3h7a2 2 0 0 1 2 2v1M3 7v11a2 2 0 0 0 2 2h14l3-10H6L3 20' />
                    </svg>
                    <span>{group.title}</span>
                  </SidebarGroupLabel>
                  <NavList className='docs-nav-chapters'>
                    {group.pages.map(page => (
                      <NavItem
                        key={page.id}
                        active={active?.page.id === page.id}
                        title={page.title}
                        className='docs-nav-item'
                        aria-controls='docs-article'
                        onClick={() => navigate(page.id)}
                        icon={(
                          <svg
                            className='docs-chapter-icon'
                            viewBox='0 0 24 24'
                            fill='none'
                            stroke='currentColor'
                            strokeWidth={1.7}
                            strokeLinecap='round'
                            strokeLinejoin='round'
                            aria-hidden='true'
                            focusable='false'
                          >
                            <path d='M14 3H6a2 2 0 0 0-2 2v14a2 2 0 0 0 2 2h12a2 2 0 0 0 2-2V9l-6-6Z' />
                            <path d='M14 3v6h6M8 13h8M8 17h5' />
                          </svg>
                        )}
                      >
                        {page.title}
                      </NavItem>
                    ))}
                  </NavList>
                </section>
              ))
            ) : null}
          </nav>

          <div className='docs-sidebar-foot'>
            <span className='docs-sync-status' title={meta?.lastError || syncLabel}>
              {syncLabel}
            </span>
            <Button
              variant='ghost'
              size='xs'
              className='docs-sync-btn'
              disabled={refreshing || loading}
              onClick={() => void onRefresh()}
            >
              {refreshing ? <Spinner className='size-3' /> : null}
              <span>{refreshing ? t('同步中…') : t('检查更新')}</span>
            </Button>
          </div>
        </aside>

        <article id='docs-article' ref={articleRef} className='docs-article' aria-labelledby='docs-article-title'>
          <div className='docs-article-inner'>
            {notice}
            {meta?.fallback ? (
              <div role='status' className='docs-fallback-note'>
                {t('当前语言暂未完整翻译，文档正文已自动显示为英文。')}
              </div>
            ) : null}

            {/* 地址节点由 port-panel 更新，切换章节时必须保留，不能随正文卸载。 */}
            {active ? (
              <>
                <header className='docs-article-head'>
                  <div className='docs-article-head-top'>
                    <div className='docs-breadcrumb'>
                      <span>{active.sectionTitle}</span>
                      <span aria-hidden='true'>/</span>
                      <span>{active.groupTitle}</span>
                    </div>
                    <Button
                      variant='outline'
                      size='sm'
                      className='docs-copy-md-btn'
                      onClick={() => void onCopy(activeMarkdown, t('{title}（Markdown）', { title: active.page.title }))}
                    >
                      {t('复制 Markdown')}
                    </Button>
                  </div>
                  <h2 id='docs-article-title' ref={headingRef} tabIndex={-1}>{active.page.title}</h2>
                  {active.page.description ? <p>{active.page.description}</p> : null}
                  {active.page.path ? <code className='docs-article-path'>{active.page.path}</code> : null}
                </header>

                <div hidden={active.page.slot !== 'addresses'}>{addresses}</div>

                {active.page.slot !== 'addresses' ? (
                  <DocsMarkdown markdown={active.page.markdown} origin={origin} onCopy={onCopy} />
                ) : null}

                {active.page.slot === 'providers' ? (
                  <div className='mt-6'>
                    <ProviderDocsTable packs={packs} />
                  </div>
                ) : null}

                <nav className='docs-pagination' aria-label={t('章节导航')}>
                  <div>{previous ? pageLink(previous, 'previous') : null}</div>
                  <div>{next ? pageLink(next, 'next') : null}</div>
                </nav>
              </>
            ) : loading ? (
              <div className='flex items-center gap-2 py-12 text-[13px] text-muted-foreground'>
                <Spinner className='size-4' />
                <span>{t('正在加载文档…')}</span>
              </div>
            ) : (
              <Empty>
                <EmptyTitle>{t('文档暂不可用')}</EmptyTitle>
                <Button variant='outline' size='sm' onClick={() => void onRefresh()}>{t('重试')}</Button>
              </Empty>
            )}
          </div>
        </article>
      </div>
    </div>
  )
}
