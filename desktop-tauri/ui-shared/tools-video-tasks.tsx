import * as React from 'react'
import { Alert, Badge, Button, Card, CardContent, CardHeader, CardTitle, Empty, Spinner, confirmDialog } from '@ui'
import { t } from '../ui-kit/src/i18n'
import type { ImageAccountOption } from './tools-image-types'

export type VideoTask = {
  task_id: string
  prompt_preview?: string | null
  duration_seconds?: number | null
  aspect_ratio?: string | null
  media_kind: 'video' | string
  status: 'queued' | 'processing' | 'cancel_pending' | 'completed' | 'failed' | 'canceled' | string
  resource_id?: string | null
  error_code?: string | null
  error_message?: string | null
  cancel_requested?: boolean
  poll_attempts?: number
  created_at: number
  updated_at: number
}

export type RuntimeDiagnostic = {
  success?: boolean | null
  accounts?: number
  failed?: number
  skipped?: number
  results?: Array<{ account?: string; name?: string; success?: boolean; message?: string }>
}

export type VideoTaskApi = {
  diagnose?: () => Promise<RuntimeDiagnostic>
  list: (accountId: string) => Promise<VideoTask[]>
  create: (accountId: string, request: {
    prompt: string; duration_seconds: number; aspect_ratio: string; idempotency_key: string
  }) => Promise<VideoTask>
  cancel: (accountId: string, taskId: string) => Promise<VideoTask>
  deleteAsset: (accountId: string, resourceId: string) => Promise<unknown>
  download: (accountId: string, task: VideoTask) => Promise<void>
}

const STATUS: Record<string, string> = {
  queued: t('排队中'),
  processing: t('生成中'),
  cancel_pending: t('等待取消确认'),
  completed: t('已完成'),
  failed: t('失败'),
  canceled: t('已取消'),
}

function statusVariant(status: string): 'success' | 'destructive' | 'outline' {
  if (status === 'completed') return 'success'
  if (status === 'failed') return 'destructive'
  return 'outline'
}

export function VideoTaskManager({ api, accounts }: {
  api: VideoTaskApi
  accounts: ImageAccountOption[]
}) {
  const available = React.useMemo(
    () => accounts.filter(account => account.provider === 'muse'),
    [accounts],
  )
  const [accountId, setAccountId] = React.useState(available[0]?.id || '')
  const selectedAccount = available.find(account => account.id === accountId)
  const [prompt, setPrompt] = React.useState('')
  const [duration, setDuration] = React.useState(8)
  const [aspect, setAspect] = React.useState('16:9')
  const [tasks, setTasks] = React.useState<VideoTask[]>([])
  const [loading, setLoading] = React.useState(false)
  const [busy, setBusy] = React.useState('')
  const [error, setError] = React.useState('')
  const [diagnostic, setDiagnostic] = React.useState<RuntimeDiagnostic | null>(null)
  const requestSequence = React.useRef(0)

  React.useEffect(() => {
    if (!available.some(account => account.id === accountId)) {
      setAccountId(available[0]?.id || '')
    }
  }, [available, accountId])

  const load = React.useCallback(async () => {
    const sequence = ++requestSequence.current
    const selectedAccount = accountId
    if (!selectedAccount) { setTasks([]); setLoading(false); return }
    setLoading(true)
    try {
      const next = await api.list(selectedAccount)
      if (sequence === requestSequence.current) { setTasks(next); setError('') }
    } catch (failure) {
      if (sequence === requestSequence.current) setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      if (sequence === requestSequence.current) setLoading(false)
    }
  }, [api, accountId])

  React.useEffect(() => {
    setTasks([])
    void load()
    const timer = window.setInterval(() => {
      if (!document.hidden) void load()
    }, 10_000)
    return () => {
      window.clearInterval(timer)
      requestSequence.current += 1
    }
  }, [load])

  const diagnose = async () => {
    if (!api.diagnose || busy) return
    setBusy('diagnose')
    setError('')
    setDiagnostic(null)
    try {
      setDiagnostic(await api.diagnose())
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setBusy('')
    }
  }

  const create = async (event: React.FormEvent) => {
    event.preventDefault()
    if (!accountId || !selectedAccount?.enabled || !prompt.trim() || busy) return
    if (!Number.isInteger(duration) || duration < 1 || duration > 60) {
      setError(t('视频时长必须在 1 至 60 秒之间'))
      return
    }
    setBusy('create')
    setError('')
    try {
      const key = `muse-video-${Date.now()}-${Math.random().toString(36).slice(2)}`
      await api.create(accountId, {
        prompt: prompt.trim(),
        duration_seconds: duration,
        aspect_ratio: aspect,
        idempotency_key: key,
      })
      setPrompt('')
      await load()
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setBusy('')
    }
  }

  const cancel = async (task: VideoTask) => {
    if (!await confirmDialog(
      t('提交取消请求？系统会向当前账号的 Muse 浏览器页面发送停止信号；如果页面暂时没有停止控件，工作器仍会在安全节点处理取消。'),
      { destructive: true },
    )) return
    setBusy(task.task_id)
    setError('')
    try {
      const updated = await api.cancel(accountId, task.task_id)
      setTasks(current => current.map(item => item.task_id === task.task_id ? updated : item))
      await load()
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setBusy('')
    }
  }

  const removeAsset = async (task: VideoTask) => {
    if (!task.resource_id || !await confirmDialog(
      t('确定删除这个视频文件吗？任务记录会保留，但文件将无法下载。'),
      { destructive: true },
    )) return
    setBusy(task.task_id)
    setError('')
    try {
      await api.deleteAsset(accountId, task.resource_id)
      await load()
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setBusy('')
    }
  }

  const download = async (task: VideoTask) => {
    setBusy(task.task_id)
    setError('')
    try {
      await api.download(accountId, task)
    } catch (failure) {
      setError(t(failure instanceof Error ? failure.message : String(failure)))
    } finally {
      setBusy('')
    }
  }

  return <Card>
    <CardHeader>
      <CardTitle>{t('Muse 视频任务管理')}</CardTitle>
      <Button className='ml-auto' size='sm' variant='outline' disabled={loading || !accountId} onClick={() => void load()}>
        {loading ? <Spinner /> : null}{t('刷新')}
      </Button>
    </CardHeader>
    <CardContent className='flex flex-col gap-3'>
      <p className='text-xs text-subtle'>{t('视频任务先进入持久化队列，再由账号隔离的 Chromium 工作器执行。时长与比例作为提示词偏好，不保证是 Muse 原生控制项。')}</p>
      {api.diagnose ? <div className='flex flex-wrap items-center gap-2'>
        <Button size='sm' variant='outline' disabled={Boolean(busy)} onClick={() => void diagnose()}>
          {busy === 'diagnose' ? <Spinner /> : null}{t('检查浏览器与代理环境')}
        </Button>
        <span className='text-xs text-subtle'>{t('只检查运行环境，不会启动浏览器或发起生成。')}</span>
      </div> : null}
      {diagnostic ? <Alert variant={diagnostic.success === true ? 'success' : 'warning'}>
        <div className='flex flex-col gap-1'>
          <strong>{t('运行环境检查')}: {diagnostic.success === true ? t('正常') : t('发现问题或部分账号不可用')}</strong>
          <span>{t('检查账号')}: {diagnostic.accounts ?? 0} · {t('异常')}: {diagnostic.failed ?? 0} · {t('跳过')}: {diagnostic.skipped ?? 0}</span>
          {diagnostic.results?.map((item, index) => <span key={item.account || index} className='text-xs'>
            {item.name || item.account || t('账号')}：{item.message || (item.success ? t('正常') : t('检查失败'))}
          </span>)}
        </div>
      </Alert> : null}
      {error ? <Alert variant='destructive'>{error}</Alert> : null}
      {!available.length ? <Alert variant='warning'>{t('没有可用的 Muse 账号。请先启用 Muse 插件并导入有效登录 Cookie。')}</Alert> : <>
        <form className='flex flex-col gap-3 rounded-md border border-border p-3' onSubmit={event => void create(event)}>
          <label className='flex flex-col gap-1 text-sm'>
            <span className='font-medium'>{t('Muse 账号')}</span>
            <select className='h-9 rounded-md border border-border bg-background px-2' value={accountId}
              disabled={Boolean(busy)} onChange={event => setAccountId(event.currentTarget.value)}>
              {available.map(account => <option key={account.id} value={account.id}>{account.name || account.id}{account.enabled ? '' : ` (${t('已停用')})`}</option>)}
            </select>
          </label>
          <label className='flex flex-col gap-1 text-sm'>
            <span className='font-medium'>{t('视频提示词')}</span>
            <textarea className='min-h-24 rounded-md border border-border bg-background p-2 text-sm'
              maxLength={32 * 1024} value={prompt} disabled={Boolean(busy)}
              placeholder={t('描述要生成的视频内容、镜头和风格…')}
              onChange={event => setPrompt(event.currentTarget.value)} />
          </label>
          <div className='grid grid-cols-2 gap-3'>
            <label className='flex flex-col gap-1 text-sm'>
              <span className='font-medium'>{t('期望时长（秒）')}</span>
              <input className='h-9 rounded-md border border-border bg-background px-2' type='number'
                min={1} max={60} step={1} value={duration} disabled={Boolean(busy)}
                onChange={event => setDuration(Number(event.currentTarget.value))} />
            </label>
            <label className='flex flex-col gap-1 text-sm'>
              <span className='font-medium'>{t('期望比例')}</span>
              <select className='h-9 rounded-md border border-border bg-background px-2' value={aspect}
                disabled={Boolean(busy)} onChange={event => setAspect(event.currentTarget.value)}>
                {['16:9', '9:16', '1:1', '4:3', '3:4'].map(value => <option key={value} value={value}>{value}</option>)}
              </select>
            </label>
          </div>
          {!selectedAccount?.enabled ? <Alert variant='warning'>{t('账号已停用：仍可查看历史和下载文件，但不能创建新任务。')}</Alert> : null}
          <div><Button type='submit' disabled={Boolean(busy) || !prompt.trim() || !accountId || !selectedAccount?.enabled}>
            {busy === 'create' ? <Spinner /> : null}{t('加入视频生成队列')}
          </Button></div>
        </form>
        <div className='flex items-center justify-between gap-2'>
          <span className='text-sm font-medium'>{t('任务记录')}</span>
          <span className='text-xs text-subtle'>{t('每 10 秒自动刷新')}</span>
        </div>
        {loading && !tasks.length ? <Spinner /> : null}
        {!loading && !tasks.length ? <Empty>{t('当前账号暂无视频任务。')}</Empty> : null}
        {tasks.map(task => <div key={task.task_id} className='flex flex-col gap-2 rounded-md border border-border p-3'>
          <div className='flex flex-wrap items-center gap-2'>
            <Badge variant={statusVariant(task.status)}>{STATUS[task.status] || task.status}</Badge>
            <span className='text-xs text-subtle'>{new Date(task.created_at).toLocaleString()}</span>
            {task.status === 'completed' && task.resource_id ? <>
              <Button className='ml-auto' size='sm' variant='outline'
                disabled={Boolean(busy)} onClick={() => void download(task)}>
                {busy === task.task_id ? <Spinner /> : null}{t('下载视频')}
              </Button>
              <Button size='sm' variant='ghost' disabled={Boolean(busy)}
                onClick={() => void removeAsset(task)}>{t('删除文件')}</Button>
            </> : null}
            {task.status === 'completed' && !task.resource_id
              ? <span className='ml-auto text-xs text-subtle'>{t('视频文件已清理')}</span> : null}
            {['queued', 'processing', 'cancel_pending'].includes(task.status) ? <Button className='ml-auto' size='sm' variant='ghost'
              disabled={Boolean(busy) || task.status === 'cancel_pending'} onClick={() => void cancel(task)}>{t('取消')}</Button> : null}
          </div>
          <div className='break-all text-xs text-subtle'>{task.task_id}</div>
          {task.prompt_preview ? <p className='whitespace-pre-wrap text-sm'>{task.prompt_preview}</p> : null}
          {task.duration_seconds || task.aspect_ratio
            ? <p className='text-xs text-subtle'>{task.duration_seconds ? `${task.duration_seconds} s` : ''}{task.duration_seconds && task.aspect_ratio ? ' · ' : ''}{task.aspect_ratio || ''}</p> : null}
          {task.error_message ? <p className='whitespace-pre-wrap text-xs text-warning'>{task.error_message}</p> : null}
          {task.resource_id && task.status === 'completed'
            ? <p className='break-all text-xs text-subtle'>{t('媒体资源 ID')}: {task.resource_id}</p> : null}
        </div>)}
      </>}
    </CardContent>
  </Card>
}


export function downloadToolVideoBlob(task: VideoTask, blob: Blob): void {
  const extension = blob.type === 'video/webm' ? 'webm' : 'mp4'
  const url = URL.createObjectURL(blob)
  const anchor = document.createElement('a')
  anchor.href = url
  anchor.download = `muse-video-${task.task_id.slice(0, 12)}.${extension}`
  document.body.append(anchor)
  anchor.click()
  anchor.remove()
  window.setTimeout(() => URL.revokeObjectURL(url), 60_000)
}
