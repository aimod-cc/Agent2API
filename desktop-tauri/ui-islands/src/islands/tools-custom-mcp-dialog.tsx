import * as React from 'react'
import {
  Alert, Badge, Button, Checkbox, Dialog, DialogBody, DialogContent, DialogFooter,
  DialogHeader, DialogTitle, Field, FieldDescription, FieldLabel, Input,
  SegmentedControl, Spinner, Textarea,
} from '@ui'
import { t } from '../i18n'
import { toast } from './assistant-state'
import { parseMcpJsonSnippet, type ParsedMcpCandidate } from './tools-mcp-json-parse'
import {
  createCustomMcp, customMcpTransportLabel, fetchCustomMcp, isLocalInstallScope, updateCustomMcp,
  type CustomMcpSavePayload, type CustomMcpTransport, type KeyValueInput, type ToolInstallScope, type ToolService,
} from './tools-data'

type KvRow = { id: number; key: string; value: string; maskedValue?: string }
type TabMode = 'form' | 'json'

let rowSeed = 1
const nextRowId = () => rowSeed++

function KvEditor({
  label,
  keyPlaceholder,
  valuePlaceholder,
  rows,
  onChange,
}: {
  label: string
  keyPlaceholder: string
  valuePlaceholder: string
  rows: KvRow[]
  onChange: (rows: KvRow[]) => void
}) {
  const addRow = () => onChange([...rows, { id: nextRowId(), key: '', value: '' }])
  const removeRow = (id: number) => onChange(rows.filter(item => item.id !== id))
  const updateRow = (id: number, patch: Partial<KvRow>) => onChange(rows.map(item => (item.id === id ? { ...item, ...patch } : item)))

  return <Field>
    <div className='flex items-center justify-between'>
      <FieldLabel>{label}</FieldLabel>
      <Button type='button' size='sm' variant='ghost' onClick={addRow}>+ {t('添加一项')}</Button>
    </div>
    {rows.length ? <div className='flex flex-col gap-2'>
      {rows.map(row => <div key={row.id} className='flex items-center gap-2'>
        <Input
          className='w-[38%]'
          value={row.key}
          placeholder={keyPlaceholder}
          onChange={event => updateRow(row.id, { key: event.currentTarget.value })}
        />
        <Input
          className='min-w-0 flex-1'
          type='password'
          value={row.value}
          placeholder={row.maskedValue ? t('已保存（{hint}），留空保持不变', { hint: row.maskedValue }) : valuePlaceholder}
          onChange={event => updateRow(row.id, { value: event.currentTarget.value })}
        />
        <Button type='button' size='sm' variant='ghost' onClick={() => removeRow(row.id)}>{t('移除')}</Button>
      </div>)}
    </div> : <div className='text-xs text-subtle'>{t('暂无配置项，可按需添加')}</div>}
  </Field>
}

function toKvInputs(rows: KvRow[]): KeyValueInput[] {
  const result: KeyValueInput[] = []
  for (const row of rows) {
    const key = row.key.trim()
    if (!key) continue
    if (row.maskedValue && !row.value) {
      result.push({ key, keep: true })
    } else {
      result.push({ key, value: row.value })
    }
  }
  return result
}

const JSON_PLACEHOLDER = `{
  "mcpServers": {
    "context7": {
      "command": "npx",
      "args": ["-y", "@upstash/context7-mcp"]
    }
  }
}`

export function CustomMcpDialog({
  editingId,
  scope = 'server',
  onClose,
  onSaved,
}: {
  editingId?: string | null
  scope?: ToolInstallScope
  onClose: () => void
  onSaved: (service?: ToolService) => void
}) {
  const editing = Boolean(editingId)
  const desktop = isLocalInstallScope(scope)
  const [mode, setMode] = React.useState<TabMode>('form')
  const [loading, setLoading] = React.useState(editing)
  const [busy, setBusy] = React.useState(false)
  const [error, setError] = React.useState('')
  const [notice, setNotice] = React.useState('')

  // 表单字段
  const [serverName, setServerName] = React.useState('')
  const [displayName, setDisplayName] = React.useState('')
  const [description, setDescription] = React.useState('')
  const [transport, setTransport] = React.useState<CustomMcpTransport>('stdio')
  const [url, setUrl] = React.useState('')
  const [headers, setHeaders] = React.useState<KvRow[]>([])
  const [command, setCommand] = React.useState('')
  const [argsText, setArgsText] = React.useState('')
  const [envRows, setEnvRows] = React.useState<KvRow[]>([])
  const [cwd, setCwd] = React.useState('')
  const [timeoutText, setTimeoutText] = React.useState('60')

  // JSON 导入状态
  const [rawJson, setRawJson] = React.useState('')
  const [parsedList, setParsedList] = React.useState<ParsedMcpCandidate[]>([])
  const [selectedImport, setSelectedImport] = React.useState<string[]>([])

  React.useEffect(() => {
    if (!editingId) return
    let alive = true
    setLoading(true); setError('')
    fetchCustomMcp(editingId)
      .then(({ mcp }) => {
        if (!alive) return
        setServerName(mcp.server_name)
        setDisplayName(mcp.name)
        setDescription(mcp.description || '')
        setTransport(mcp.transport)
        setUrl(mcp.url || '')
        setHeaders((mcp.headers || []).map(item => ({ id: nextRowId(), key: item.key, value: '', maskedValue: item.masked_value })))
        setCommand(mcp.command || '')
        setArgsText((mcp.args || []).join('\n'))
        setEnvRows((mcp.env || []).map(item => ({ id: nextRowId(), key: item.key, value: '', maskedValue: item.masked_value })))
        setCwd(mcp.cwd || '')
        setTimeoutText(String(mcp.timeout_seconds ?? 60))
      })
      .catch(failure => { if (alive) setError(failure instanceof Error ? failure.message : String(failure)) })
      .finally(() => { if (alive) setLoading(false) })
    return () => { alive = false }
  }, [editingId])

  const applyCandidateToForm = (candidate: ParsedMcpCandidate) => {
    const { payload } = candidate
    setServerName(candidate.server_name)
    setDisplayName(payload.name || candidate.server_name)
    setDescription(payload.description || '')
    setTransport(payload.transport)
    setUrl(payload.url || '')
    setHeaders((payload.headers || []).map(item => ({ id: nextRowId(), key: item.key, value: item.value || '' })))
    setCommand(payload.command || '')
    setArgsText((payload.args || []).join('\n'))
    setEnvRows((payload.env || []).map(item => ({ id: nextRowId(), key: item.key, value: item.value || '' })))
    setCwd(payload.cwd || '')
    setTimeoutText(String(payload.timeout_seconds ?? 60))
    setMode('form')
    setNotice(t('已解析配置并填入表单，请核对后保存。'))
    setError('')
  }

  const handleParseJson = () => {
    setError(''); setNotice('')
    const { items, error: parseErr } = parseMcpJsonSnippet(rawJson)
    if (parseErr) { setError(parseErr); setParsedList([]); return }
    if (items.length === 1) {
      applyCandidateToForm(items[0])
      return
    }
    setParsedList(items)
    setSelectedImport(items.map(item => item.server_name).filter(Boolean))
  }

  const toggleCandidate = (name: string) => {
    setSelectedImport(current => current.includes(name) ? current.filter(item => item !== name) : [...current, name])
  }

  const submitBatchImport = async () => {
    const targets = parsedList.filter(item => selectedImport.includes(item.server_name))
    if (!targets.length) { setError(t('请至少选择一个要导入的 MCP')); return }
    setBusy(true); setError('')
    let ok = 0
    const failures: string[] = []
    for (const item of targets) {
      try {
        await createCustomMcp(item.payload)
        ok += 1
      } catch (failure) {
        failures.push(`${item.server_name}：${failure instanceof Error ? failure.message : String(failure)}`)
      }
    }
    setBusy(false)
    if (ok > 0) {
      toast(t('已添加 {count} 个自定义 MCP', { count: ok }), 'ok')
      onSaved()
    }
    if (failures.length) {
      setError(failures.join('\n'))
    } else {
      onClose()
    }
  }

  const submitForm = async () => {
    setError(''); setNotice('')
    const cleanServerName = serverName.trim()
    if (!editing && !cleanServerName) { setError(t('请填写服务标识')); return }
    const parsedTimeout = timeoutText.trim() === '' ? 0 : Number(timeoutText.trim())
    if (!Number.isInteger(parsedTimeout) || (parsedTimeout !== 0 && (parsedTimeout < 5 || parsedTimeout > 600))) {
      setError(t('超时需填写 0（跟随客户端默认）或 5～600 之间的整数'))
      return
    }
    const args = argsText.split(/\r?\n/).map(line => line.trim()).filter(Boolean)
    const payload: CustomMcpSavePayload = {
      ...(editing ? {} : { server_name: cleanServerName }),
      name: displayName.trim() || cleanServerName,
      description: description.trim(),
      transport,
      timeout_seconds: parsedTimeout,
      ...(transport === 'stdio'
        ? { command: command.trim(), args, env: toKvInputs(envRows), cwd: cwd.trim() }
        : { url: url.trim(), headers: toKvInputs(headers) }),
    }
    setBusy(true)
    try {
      const result = editingId
        ? await updateCustomMcp(editingId, payload)
        : await createCustomMcp(payload)
      toast(editing ? t('自定义 MCP 已更新') : t('自定义 MCP 已添加'), 'ok')
      onSaved(result.service)
      onClose()
    } catch (failure) {
      setError(failure instanceof Error ? failure.message : String(failure))
    } finally {
      setBusy(false)
    }
  }

  const pickCwd = () => {
    const bridge = (window as unknown as { workbuddyDesktop?: { pickFolder?: (initial?: string) => Promise<{ path?: string }> } }).workbuddyDesktop
    void bridge?.pickFolder?.(cwd)
      .then(result => { if (result.path) setCwd(result.path) })
      .catch(failure => setError(failure instanceof Error ? failure.message : String(failure)))
  }

  return <Dialog open onOpenChange={(open, details) => { if (!open) { if (busy) details.cancel(); else onClose() } }}>
    <DialogContent className='max-w-2xl'>
      <DialogHeader>
        <DialogTitle>{editing ? t('编辑自定义 MCP') : t('添加自定义 MCP')}</DialogTitle>
      </DialogHeader>
      <DialogBody className='flex max-h-[70vh] flex-col gap-3 overflow-y-auto'>
        {!editing && <SegmentedControl
          value={mode}
          onValueChange={value => { if (value === 'form' || value === 'json') { setMode(value); setError('') } }}
          options={[
            { value: 'form', label: t('表单填写') },
            { value: 'json', label: t('粘贴 JSON 导入') },
          ]}
          aria-label={t('添加方式')}
        />}

        {loading ? <div className='flex items-center gap-2 py-8 text-sm text-subtle'><Spinner />{t('正在加载配置…')}</div>
          : mode === 'json' ? <>
            <Field>
              <FieldLabel>{t('MCP 配置 JSON')}</FieldLabel>
              <Textarea
                rows={9}
                value={rawJson}
                placeholder={JSON_PLACEHOLDER}
                className='font-mono text-xs'
                onChange={event => setRawJson(event.currentTarget.value)}
              />
              <FieldDescription>{t('支持直接粘贴 Claude、Cursor、OpenCode、VS Code 等常见 MCP JSON 配置，单条将自动填入表单，多条支持批量导入。')}</FieldDescription>
            </Field>
            <div className='flex items-center gap-2'>
              <Button type='button' variant='outline' size='sm' disabled={busy || !rawJson.trim()} onClick={handleParseJson}>
                {t('解析配置')}
              </Button>
            </div>
            {parsedList.length > 1 && <div className='flex flex-col gap-2 rounded-md border border-border p-3'>
              <div className='text-sm font-medium'>{t('识别到 {count} 个 MCP，请勾选要导入的项目', { count: parsedList.length })}</div>
              <div className='flex max-h-[220px] flex-col gap-1.5 overflow-auto'>
                {parsedList.map(item => <label key={item.server_name} className='flex cursor-pointer items-center gap-2 rounded-sm px-2 py-1.5 text-sm hover:bg-nav-hover'>
                  <Checkbox checked={selectedImport.includes(item.server_name)} onCheckedChange={() => toggleCandidate(item.server_name)} />
                  <span className='min-w-0 flex-1'>
                    <span className='font-medium'>{item.server_name}</span>
                    <Badge variant='outline' className='ml-2'>{customMcpTransportLabel(item.payload.transport)}</Badge>
                    <span className='block truncate text-[11px] text-subtle'>
                      {item.payload.transport === 'stdio'
                        ? [item.payload.command, ...(item.payload.args || [])].join(' ')
                        : item.payload.url}
                    </span>
                  </span>
                  <Button type='button' size='sm' variant='ghost' onClick={event => { event.preventDefault(); applyCandidateToForm(item) }}>
                    {t('填入表单')}
                  </Button>
                </label>)}
              </div>
            </div>}
          </>
          : <>
            {notice && <Alert variant='success'>{notice}</Alert>}
            <div className='grid grid-cols-1 gap-3 sm:grid-cols-2'>
              <Field>
                <FieldLabel>{t('服务标识')}</FieldLabel>
                <Input
                  value={serverName}
                  disabled={editing}
                  placeholder='context7'
                  onChange={event => setServerName(event.currentTarget.value)}
                />
                <FieldDescription>{editing ? t('已写入客户端的标识不可修改') : t('写入客户端配置的键名，仅支持字母、数字、- 和 _')}</FieldDescription>
              </Field>
              <Field>
                <FieldLabel>{t('显示名称')}</FieldLabel>
                <Input
                  value={displayName}
                  placeholder={t('可选，默认同服务标识')}
                  onChange={event => setDisplayName(event.currentTarget.value)}
                />
              </Field>
            </div>
            <Field>
              <FieldLabel>{t('简介')}</FieldLabel>
              <Input
                value={description}
                placeholder={t('可选，用于说明该 MCP 的用途')}
                onChange={event => setDescription(event.currentTarget.value)}
              />
            </Field>
            <Field>
              <FieldLabel>{t('连接类型')}</FieldLabel>
              <SegmentedControl
                value={transport}
                onValueChange={value => { if (value === 'stdio' || value === 'http' || value === 'sse') setTransport(value) }}
                options={[
                  { value: 'stdio', label: t('本地命令') },
                  { value: 'http', label: t('远程 HTTP') },
                  { value: 'sse', label: t('远程 SSE') },
                ]}
                aria-label={t('连接类型')}
              />
            </Field>

            {transport === 'stdio' ? <>
              <Field>
                <FieldLabel>{t('启动命令')}</FieldLabel>
                <Input
                  value={command}
                  placeholder='npx'
                  onChange={event => setCommand(event.currentTarget.value)}
                />
              </Field>
              <Field>
                <FieldLabel>{t('命令参数')}</FieldLabel>
                <Textarea
                  rows={3}
                  value={argsText}
                  placeholder={t('可选，每行填写一个参数，如 -y')}
                  className='font-mono text-xs'
                  onChange={event => setArgsText(event.currentTarget.value)}
                />
              </Field>
              <Field>
                <FieldLabel>{t('工作目录')}</FieldLabel>
                <div className='flex gap-2'>
                  <Input value={cwd} placeholder={t('可选，命令执行时的工作目录')} onChange={event => setCwd(event.currentTarget.value)} />
                  {desktop && <Button type='button' variant='outline' onClick={pickCwd}>{t('选择目录')}</Button>}
                </div>
              </Field>
              <KvEditor
                label={t('环境变量')}
                keyPlaceholder='API_KEY'
                valuePlaceholder={t('环境变量值')}
                rows={envRows}
                onChange={setEnvRows}
              />
            </> : <>
              <Field>
                <FieldLabel>{t('服务地址')}</FieldLabel>
                <Input
                  value={url}
                  placeholder='https://mcp.example.com/mcp'
                  onChange={event => setUrl(event.currentTarget.value)}
                />
              </Field>
              <KvEditor
                label={t('请求头')}
                keyPlaceholder='Authorization'
                valuePlaceholder='Bearer ...'
                rows={headers}
                onChange={setHeaders}
              />
            </>}

            <Field className='w-[200px]'>
              <FieldLabel>{t('执行超时（秒）')}</FieldLabel>
              <Input
                type='number'
                min={0}
                max={600}
                value={timeoutText}
                onChange={event => setTimeoutText(event.currentTarget.value)}
              />
              <FieldDescription>{t('填 0 表示跟随客户端默认')}</FieldDescription>
            </Field>
          </>}

        {error && <Alert variant='destructive' className='whitespace-pre-wrap'>{error}</Alert>}
      </DialogBody>
      <DialogFooter>
        <Button variant='outline' disabled={busy} onClick={onClose}>{t('取消')}</Button>
        {mode === 'json' && !editing
          ? (parsedList.length > 1
            ? <Button disabled={busy || !selectedImport.length} onClick={() => void submitBatchImport()}>
              {busy ? <Spinner /> : null}{t('批量导入（{count}）', { count: selectedImport.length })}
            </Button>
            : <Button disabled={busy || !rawJson.trim()} onClick={handleParseJson}>{t('解析并下一步')}</Button>)
          : <Button disabled={busy || loading} onClick={() => void submitForm()}>
            {busy ? <Spinner /> : null}{editing ? t('保存修改') : t('添加')}
          </Button>}
      </DialogFooter>
    </DialogContent>
  </Dialog>
}
