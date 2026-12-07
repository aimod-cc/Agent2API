import * as React from 'react'
import {
  Alert,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogDescription,
  DialogHeader,
  DialogTitle,
  DialogTrigger,
  Table,
  TableBody,
  TableCell,
  TableHead,
  TableHeader,
  TableRow,
} from '@ui'
import { t } from '../ui-kit/src/i18n'
import type { DocsPageItem } from './docs-bundle'
import {
  documentText,
  PROVIDER_CAPABILITY_KEYS,
  type PluginProviderDocumentation,
  type ProviderCapabilityKey,
  type ProviderCapabilityStatus,
} from './provider-docs'

const DEFAULT_ORIGIN = 'http://127.0.0.1:3065'
const PUBLIC_DOCS_SITE_ORIGIN = 'https://agent2api.dev'

export function resolveGatewayOrigin(text: string, origin: string): string {
  const clean = (origin || DEFAULT_ORIGIN).replace(/\/+$/, '')
  return text.replace(/\{\{GATEWAY_ORIGIN\}\}/g, clean)
}

function escapeCell(value: string): string {
  return value.replace(/\|/g, '\\|').replace(/\r?\n/g, ' ').trim()
}

function capabilitySymbol(status: ProviderCapabilityStatus | undefined): string {
  switch (status) {
    case 'supported': return '✓'
    case 'implemented_unverified': return t('待实测')
    case 'unsupported': return '✗'
    case 'not_applicable': return '—'
    default: return '?'
  }
}

export function buildProviderPacksMarkdown(packs: PluginProviderDocumentation[], locale: string): string {
  if (!packs.length) return ''
  const labels: Record<ProviderCapabilityKey, string> = {
    chat: t('LLM 请求'),
    refresh: t('Token 自动续期'),
    model_refresh: t('在线模型列表'),
    usage: t('余额查询'),
    checkin: t('签到'),
    claims: t('领取类'),
  }
  const chunks: string[] = []
  for (const pack of packs) {
    const title = pack.id === 'builtin-subscriptions' ? t('本体订阅') : t(pack.name)
    chunks.push(`## ${title} (v${pack.version})`)
    const desc = documentText(pack.description, locale)
    if (desc) chunks.push('', desc)
    const headers = [t('提供商'), ...PROVIDER_CAPABILITY_KEYS.map(key => labels[key]), t('说明')]
    chunks.push('', `| ${headers.map(escapeCell).join(' | ')} |`)
    chunks.push(`| ${headers.map(() => '---').join(' | ')} |`)
    for (const provider of pack.providers) {
      const notes = provider.notes.map(note => documentText(note, locale)).filter(Boolean)
      for (const key of PROVIDER_CAPABILITY_KEYS) {
        const note = documentText(provider.capabilities[key]?.note, locale)
        if (note) notes.push(`${labels[key]}：${note}`)
      }
      const uniqueNotes = [...new Set(notes)]
      const stateTag = !provider.enabled ? ` (${t('已停用')})` : !provider.loaded ? ` (${t('未加载')})` : ''
      const row = [
        `${t(provider.label)}${stateTag}`,
        ...PROVIDER_CAPABILITY_KEYS.map(key => capabilitySymbol(provider.capabilities[key]?.status)),
        uniqueNotes.length ? uniqueNotes.join('；') : '—',
      ]
      chunks.push(`| ${row.map(escapeCell).join(' | ')} |`)
    }
    chunks.push('')
  }
  return chunks.join('\n').trim()
}

export function buildArticleMarkdown(
  page: DocsPageItem,
  origin: string,
  packs: PluginProviderDocumentation[],
  locale: string,
): string {
  const parts: string[] = [`# ${page.title}`]
  if (page.description) parts.push('', `> ${page.description}`)
  if (page.path) parts.push('', `\`${page.path}\``)
  const resolved = resolveGatewayOrigin(page.markdown, origin).replace(
    /(!\[[^\]]*\]\()(\/docs-images\/[^)\s]+)/g,
    `$1${PUBLIC_DOCS_SITE_ORIGIN}$2`,
  )
  if (resolved.trim()) parts.push('', resolved.trim())
  if (page.slot === 'providers' && packs.length) {
    const tableMd = buildProviderPacksMarkdown(packs, locale)
    if (tableMd) parts.push('', tableMd)
  }
  return `${parts.join('\n').trim()}\n`
}

type Block =
  | { kind: 'heading'; level: number; text: string }
  | { kind: 'paragraph'; text: string }
  | { kind: 'image'; alt: string; src: string; title?: string }
  | { kind: 'code'; lang: string; code: string }
  | { kind: 'quote'; lines: string[] }
  | { kind: 'list'; ordered: boolean; items: string[] }
  | { kind: 'table'; headers: string[]; rows: string[][] }
  | { kind: 'hr' }

const IMAGE_LINE_RE = /^\s*!\[([^\]]*)\]\(([^)\s]+)(?:\s+"([^"]*)")?\)\s*$/

function isTableDivider(line: string): boolean {
  return /^\s*\|?\s*:?-+:?\s*(?:\|\s*:?-+:?\s*)+\|?\s*$/.test(line)
}

function splitTableRow(line: string): string[] {
  const trimmed = line.trim().replace(/^\|/, '').replace(/\|$/, '')
  const cells: string[] = []
  let current = ''
  for (let i = 0; i < trimmed.length; i += 1) {
    if (trimmed[i] === '\\' && trimmed[i + 1] === '|') {
      current += '|'
      i += 1
    } else if (trimmed[i] === '|') {
      cells.push(current.trim())
      current = ''
    } else {
      current += trimmed[i]
    }
  }
  cells.push(current.trim())
  return cells
}

function parseBlocks(markdown: string): Block[] {
  const lines = markdown.replace(/\r\n/g, '\n').split('\n')
  const blocks: Block[] = []
  let i = 0

  while (i < lines.length) {
    const line = lines[i]
    if (!line.trim()) {
      i += 1
      continue
    }

    const fence = /^\s*(`{3,}|~{3,})\s*([A-Za-z0-9_+#.-]*)\s*$/.exec(line)
    if (fence) {
      const marker = fence[1][0]
      const minLen = fence[1].length
      const lang = fence[2] || ''
      const codeLines: string[] = []
      i += 1
      while (i < lines.length) {
        if (new RegExp(`^\\s*${marker}{${minLen},}\\s*$`).test(lines[i])) {
          i += 1
          break
        }
        codeLines.push(lines[i])
        i += 1
      }
      blocks.push({ kind: 'code', lang, code: codeLines.join('\n') })
      continue
    }

    if (/^\s*(?:(?:\*\s*){3,}|(?:-\s*){3,}|(?:_\s*){3,})$/.test(line)) {
      blocks.push({ kind: 'hr' })
      i += 1
      continue
    }

    const heading = /^\s*(#{1,6})\s+(.*)$/.exec(line)
    if (heading) {
      blocks.push({ kind: 'heading', level: heading[1].length, text: heading[2].trim() })
      i += 1
      continue
    }

    if (line.includes('|') && i + 1 < lines.length && isTableDivider(lines[i + 1])) {
      const headers = splitTableRow(line)
      i += 2
      const rows: string[][] = []
      while (i < lines.length && lines[i].trim() && lines[i].includes('|')) {
        rows.push(splitTableRow(lines[i]))
        i += 1
      }
      blocks.push({ kind: 'table', headers, rows })
      continue
    }

    if (/^\s*>\s?/.test(line)) {
      const quoteLines: string[] = []
      while (i < lines.length && /^\s*>\s?/.test(lines[i])) {
        quoteLines.push(lines[i].replace(/^\s*>\s?/, ''))
        i += 1
      }
      blocks.push({ kind: 'quote', lines: quoteLines })
      continue
    }

    const listMatch = /^\s*([-*+]|\d+[.)])\s+(.*)$/.exec(line)
    if (listMatch) {
      const ordered = /^\d/.test(listMatch[1])
      const items: string[] = []
      while (i < lines.length) {
        const m = ordered
          ? /^\s*\d+[.)]\s+(.*)$/.exec(lines[i])
          : /^\s*[-*+]\s+(.*)$/.exec(lines[i])
        if (m) {
          items.push(m[1])
          i += 1
        } else if (/^\s{2,}\S/.test(lines[i]) && items.length > 0) {
          items[items.length - 1] += `\n${lines[i].trim()}`
          i += 1
        } else {
          break
        }
      }
      blocks.push({ kind: 'list', ordered, items })
      continue
    }

    const imageLine = IMAGE_LINE_RE.exec(line)
    if (imageLine) {
      blocks.push({ kind: 'image', alt: imageLine[1].trim(), src: imageLine[2].trim(), title: imageLine[3]?.trim() || undefined })
      i += 1
      continue
    }

    const paraLines: string[] = [line.trim()]
    i += 1
    while (
      i < lines.length
      && lines[i].trim()
      && !IMAGE_LINE_RE.test(lines[i])
      && !/^\s*(?:`{3,}|~{3,}|#{1,6}\s|>\s?|[-*+]\s|\d+[.)]\s)/.test(lines[i])
      && !(lines[i].includes('|') && i + 1 < lines.length && isTableDivider(lines[i + 1]))
    ) {
      paraLines.push(lines[i].trim())
      i += 1
    }
    blocks.push({ kind: 'paragraph', text: paraLines.join(' ') })
  }

  return blocks
}

function safeLink(raw: string): string | null {
  const trimmed = raw.trim()
  if (/^https?:\/\//i.test(trimmed)) return trimmed
  if (trimmed === '/plugins') return 'https://agent2api.dev/plugins'
  return null
}

function renderInline(text: string, keyPrefix: string): React.ReactNode[] {
  const nodes: React.ReactNode[] = []
  const re = /(`+)([^`]+?)\1|\[([^\]]+)\]\(([^)\n]+)\)|\*\*([^*\n]+)\*\*|~~([^~\n]+)~~|\*([^*\n]+)\*/g
  let lastIndex = 0
  let match: RegExpExecArray | null
  let idx = 0

  while ((match = re.exec(text)) !== null) {
    if (match.index > lastIndex) {
      nodes.push(text.slice(lastIndex, match.index))
    }
    const key = `${keyPrefix}-${idx++}`
    if (match[2] !== undefined) {
      nodes.push(<code key={key} className='docs-inline-code'>{match[2]}</code>)
    } else if (match[3] !== undefined && match[4] !== undefined) {
      const href = safeLink(match[4])
      if (href) {
        nodes.push(
          <a key={key} href={href} target='_blank' rel='noreferrer' className='docs-inline-link'>
            {renderInline(match[3], key)}
          </a>,
        )
      } else {
        nodes.push(match[3])
      }
    } else if (match[5] !== undefined) {
      nodes.push(<strong key={key}>{renderInline(match[5], key)}</strong>)
    } else if (match[6] !== undefined) {
      nodes.push(<del key={key}>{renderInline(match[6], key)}</del>)
    } else if (match[7] !== undefined) {
      nodes.push(<em key={key}>{renderInline(match[7], key)}</em>)
    }
    lastIndex = re.lastIndex
  }

  if (lastIndex < text.length) {
    nodes.push(text.slice(lastIndex))
  }
  return nodes
}

function readEffectiveTheme(): 'light' | 'dark' {
  if (typeof document === 'undefined') return 'light'
  const mode = document.documentElement.dataset.theme || 'system'
  if (mode === 'dark') return 'dark'
  if (mode === 'light') return 'light'
  return window.matchMedia?.('(prefers-color-scheme: dark)').matches ? 'dark' : 'light'
}

function useEffectiveTheme(): 'light' | 'dark' {
  const [theme, setTheme] = React.useState<'light' | 'dark'>(readEffectiveTheme)

  React.useEffect(() => {
    const sync = () => setTheme(readEffectiveTheme())
    sync()
    const observer = new MutationObserver(sync)
    observer.observe(document.documentElement, { attributes: true, attributeFilter: ['data-theme', 'style'] })
    const mq = window.matchMedia?.('(prefers-color-scheme: dark)')
    mq?.addEventListener?.('change', sync)
    window.addEventListener('wb:theme', sync)
    return () => {
      observer.disconnect()
      mq?.removeEventListener?.('change', sync)
      window.removeEventListener('wb:theme', sync)
    }
  }, [])

  return theme
}

function applyThemeVariant(src: string, theme: 'light' | 'dark'): string {
  return src.replace(/-(light|dark)(\.(?:webp|png|jpe?g))(\?.*)?$/i, `-${theme}$2$3`)
}

function resolveDocImageUrls(raw: string, theme: 'light' | 'dark'): { primary: string; fallback?: string } | null {
  const trimmed = raw.trim()
  if (trimmed.startsWith('/docs-images/')) {
    const themed = applyThemeVariant(trimmed, theme)
    const rest = themed.slice('/docs-images/'.length)
    return {
      primary: `assets/docs/${rest}`,
      fallback: `${PUBLIC_DOCS_SITE_ORIGIN}${themed}`,
    }
  }
  if (trimmed.startsWith('assets/docs/')) {
    return { primary: applyThemeVariant(trimmed, theme) }
  }
  if (/^https?:\/\//i.test(trimmed)) {
    return { primary: applyThemeVariant(trimmed, theme) }
  }
  return null
}

function DocsFigure({
  alt,
  src,
  title,
  theme,
}: {
  alt: string
  src: string
  title?: string
  theme: 'light' | 'dark'
}) {
  const urls = resolveDocImageUrls(src, theme)
  const [useFallback, setUseFallback] = React.useState(false)

  React.useEffect(() => {
    setUseFallback(false)
  }, [urls?.primary])

  if (!urls) return null
  const activeSrc = useFallback && urls.fallback ? urls.fallback : urls.primary
  const caption = title || alt
  const zoomHint = t('点击放大查看')

  const handleError = () => {
    if (!useFallback && urls.fallback) setUseFallback(true)
  }

  return (
    <figure className='docs-md-figure'>
      <Dialog>
        <DialogTrigger
          render={
            <button
              type='button'
              className='docs-md-figure-trigger'
              aria-label={caption ? `${caption} · ${zoomHint}` : zoomHint}
            />
          }
        >
          <img src={activeSrc} alt={alt} loading='lazy' decoding='async' onError={handleError} />
          <span className='docs-md-figure-zoom' aria-hidden='true'>{zoomHint}</span>
        </DialogTrigger>
        <DialogContent className='docs-lightbox-dialog'>
          <DialogHeader className='docs-lightbox-header'>
            <DialogTitle>{caption || zoomHint}</DialogTitle>
            <DialogDescription>{t('点击空白处或按 Esc 关闭大图预览')}</DialogDescription>
          </DialogHeader>
          <DialogBody className='docs-lightbox-body'>
            <img src={activeSrc} alt={alt} decoding='async' onError={handleError} />
          </DialogBody>
        </DialogContent>
      </Dialog>
      {caption ? <figcaption className='docs-md-figcaption'>{caption}</figcaption> : null}
    </figure>
  )
}

export function DocsMarkdown({
  markdown,
  origin,
  onCopy,
}: {
  markdown: string
  origin: string
  onCopy: (text: string, label: string) => void | Promise<void>
}) {
  const theme = useEffectiveTheme()
  const resolved = React.useMemo(() => resolveGatewayOrigin(markdown, origin), [markdown, origin])
  const blocks = React.useMemo(() => parseBlocks(resolved), [resolved])

  return (
    <div className='docs-reference docs-md-body'>
      {blocks.map((block, index) => {
        const key = `b-${index}`
        switch (block.kind) {
          case 'heading': {
            if (block.level <= 2) return <h3 key={key} className='docs-md-h2'>{renderInline(block.text, key)}</h3>
            if (block.level === 3) return <h4 key={key} className='docs-md-h3'>{renderInline(block.text, key)}</h4>
            return <h5 key={key} className='docs-md-h4'>{renderInline(block.text, key)}</h5>
          }
          case 'paragraph':
            return <p key={key} className='docs-md-p'>{renderInline(block.text, key)}</p>
          case 'image':
            return (
              <DocsFigure
                key={key}
                alt={block.alt}
                src={block.src}
                title={block.title}
                theme={theme}
              />
            )
          case 'hr':
            return <hr key={key} className='docs-md-hr' />
          case 'quote':
            return (
              <Alert key={key} variant='default' className='docs-md-callout text-[12.5px] leading-relaxed'>
                <div className='flex flex-col gap-1.5'>
                  {block.lines.map((line, li) => (
                    <p key={`${key}-q-${li}`} className='m-0'>{renderInline(line, `${key}-q-${li}`)}</p>
                  ))}
                </div>
              </Alert>
            )
          case 'list': {
            const ListTag = block.ordered ? 'ol' : 'ul'
            return (
              <ListTag key={key} className={block.ordered ? 'docs-points docs-points-ordered' : 'docs-points'}>
                {block.items.map((item, li) => (
                  <li key={`${key}-li-${li}`}>
                    {item.split('\n').map((sub, si) => (
                      <React.Fragment key={`${key}-li-${li}-${si}`}>
                        {si > 0 ? <br /> : null}
                        {renderInline(sub, `${key}-li-${li}-${si}`)}
                      </React.Fragment>
                    ))}
                  </li>
                ))}
              </ListTag>
            )
          }
          case 'table':
            return (
              <div key={key} className='docs-block'>
                <Table className='text-[12px]'>
                  <TableHeader>
                    <TableRow>
                      {block.headers.map((header, hi) => (
                        <TableHead key={`${key}-h-${hi}`}>{renderInline(header, `${key}-h-${hi}`)}</TableHead>
                      ))}
                    </TableRow>
                  </TableHeader>
                  <TableBody>
                    {block.rows.map((row, ri) => (
                      <TableRow key={`${key}-r-${ri}`}>
                        {block.headers.map((_, ci) => (
                          <TableCell key={`${key}-r-${ri}-c-${ci}`} className='align-top leading-relaxed text-subtle'>
                            {renderInline(row[ci] ?? '', `${key}-r-${ri}-c-${ci}`)}
                          </TableCell>
                        ))}
                      </TableRow>
                    ))}
                  </TableBody>
                </Table>
              </div>
            )
          case 'code': {
            const label = block.lang ? `${block.lang.toUpperCase()} ${t('示例')}` : t('代码示例')
            return (
              <div key={key} className='docs-example min-w-0 overflow-hidden rounded-md border border-border'>
                <div className='docs-example-head flex items-center justify-between gap-2 border-b border-border bg-surface px-3 py-2'>
                  <span className='font-mono text-[11.5px] text-muted-foreground'>{block.lang || 'text'}</span>
                  <Button variant='ghost' size='sm' className='shrink-0' onClick={() => void onCopy(block.code, label)}>
                    {t('复制示例')}
                  </Button>
                </div>
                <pre className='m-0 max-h-[440px] overflow-auto bg-surface-inset p-3 text-[11.5px] leading-[1.7] text-foreground' tabIndex={0}>
                  <code className='font-mono' data-language={block.lang || 'text'}>{block.code}</code>
                </pre>
              </div>
            )
          }
        }
      })}
    </div>
  )
}
