import * as React from 'react'
import {
  Badge, Button, Dialog, DialogBody, DialogContent, DialogDescription, DialogFooter, DialogHeader, DialogTitle,
  Table, TableBody, TableCell, TableHead, TableHeader, TableRow,
} from '@ui'
import { ModelApiKeyField } from '../../../../ui-shared/model-api-key-field'
import { modelApiKeyAllows } from '../../../../ui-shared/model-api-key'
import { useRememberedModelApiKey } from '../../../../ui-shared/model-api-key-memory'
import { useModelApiKeys } from '../../../../ui-shared/use-model-api-keys'
import { t } from '../../i18n'
import { gatewayBase } from '../assistant-state'
import { imageCapabilitiesOf } from '../model-test-dialog'
import type { TestModelResponse } from '../model-test-result'
import type { ManageModel } from '../models-custom-source'
import { errorMessage } from '../models-panel-state'
import { batchTestPassed, runBatchTest, type BatchTestRequest, type BatchTestResult } from './batch-test'

type TestBridge = {
  getModelApiKeys(): Promise<unknown>
  testModel(request: BatchTestRequest, key: string): Promise<TestModelResponse | null | undefined>
  terminateStatsRequest(id: string): Promise<unknown>
}

function testBridge() {
  return (window as Window & { workbuddyDesktop?: Partial<TestBridge> }).workbuddyDesktop
}

function failureLabel(status?: number) {
  if (status === 401 || status === 403) return t('鉴权失败')
  if (status === 404) return t('模型不可用')
  if (status === 408 || status === 504) return t('请求超时')
  if (status === 429) return t('已限流')
  if (status && status >= 500) return t('网关或上游错误')
  return t('失败')
}

export function ModelBatchTestDialog({ models, selected, onClose }: {
  models: ManageModel[]
  selected: boolean
  onClose: () => void
}) {
  const keys = useModelApiKeys(async () => {
    const api = testBridge()
    if (!api?.getModelApiKeys) throw new Error(t('当前环境不支持读取 API Key'))
    return api.getModelApiKeys()
  })
  const remembered = useRememberedModelApiKey('model-test', gatewayBase)
  const key = keys.keys.find(item => item.id === remembered.value)
  const targets = models.map(model => {
    const image = imageCapabilitiesOf(model)
    const skip = key && !modelApiKeyAllows(key, model.id, model.provider)
      ? t('所选 API Key 无权调用此模型或提供商')
      : image.isImage && !image.supportsGen
        ? t('此模型需要参考图片或未启用图片生成，请单独测试')
        : undefined
    return { id: model.id, provider: model.provider, skip }
  })
  const [results, setResults] = React.useState<BatchTestResult[] | null>(null)
  const [busy, setBusy] = React.useState(false)
  const [stopping, setStopping] = React.useState(false)
  const task = React.useRef<ReturnType<typeof runBatchTest> | null>(null)

  React.useEffect(() => () => {
    const running = task.current
    task.current = null
    running?.cancel()
  }, [])

  function start() {
    const api = testBridge()
    if (task.current || !key || !keys.ready || keys.loading || !api?.testModel || !api.terminateStatsRequest) return
    const test = api.testModel.bind(api)
    const terminate = api.terminateStatsRequest.bind(api)
    setResults(targets.map(item => item.skip ? { state: 'skipped', reason: item.skip } : { state: 'queued' }))
    setStopping(false)
    setBusy(true)
    const running = runBatchTest(targets, request => test(request, key.key), terminate, (index, result) => {
      if (task.current !== running) return
      setResults(current => current?.map((entry, position) => position === index ? result : entry) ?? null)
    })
    task.current = running
    void running.done.finally(() => {
      if (task.current !== running) return
      task.current = null
      setBusy(false)
      setStopping(false)
    })
  }

  const entries: BatchTestResult[] = results ?? targets.map(target => target.skip
    ? { state: 'skipped', reason: target.skip } : { state: 'queued' })
  const count = entries.reduce((totals, entry) => {
    if (entry.state === 'done') totals[batchTestPassed(entry.response) ? 'passed' : 'failed']++
    if (entry.state === 'error') totals.failed++
    if (entry.state === 'skipped') totals.skipped++
    if (entry.state === 'cancelled') totals.cancelled++
    return totals
  }, { passed: 0, failed: 0, skipped: 0, cancelled: 0 })
  const completed = count.passed + count.failed + count.skipped + count.cancelled
  const supported = Boolean(testBridge()?.testModel && testBridge()?.terminateStatsRequest)

  return (
    <Dialog open onOpenChange={(open, details) => {
      if (open) return
      if (task.current) details.cancel()
      else onClose()
    }}>
      <DialogContent showCloseButton={!busy}>
        <DialogHeader>
          <DialogTitle>{t('批量检测')}</DialogTitle>
          <DialogDescription>{selected ? t('检测已选的 {n} 个模型', { n: models.length })
            : t('检测当前筛选出的 {n} 个模型', { n: models.length })}</DialogDescription>
        </DialogHeader>
        <DialogBody className='flex flex-col gap-3'>
          <ModelApiKeyField id='batch-model-api-key' {...keys} value={remembered.value}
            disabled={busy} t={t} onChange={remembered.select} onRefresh={() => void keys.refresh().catch(() => {})} />
          <p className='text-xs text-subtle'>{t('检测会发送真实请求并消耗额度。已发送的检测可在请求日志中查看。')}</p>
          {!supported ? <p role='status' className='text-sm text-destructive'>{t('当前环境不支持批量检测')}</p> : null}
          {results ? <div role='status' className='flex flex-wrap items-center gap-2 text-xs'>
            <span className='tabular-nums'>{t('检测进度 {done}/{total}', { done: completed, total: models.length })}</span>
            <Badge variant='outline'>{t('成功 {n}', { n: count.passed })}</Badge>
            <Badge variant='outline'>{t('失败 {n}', { n: count.failed })}</Badge>
            <Badge variant='outline'>{t('跳过 {n}', { n: count.skipped })}</Badge>
            {count.cancelled ? <Badge variant='outline'>{t('已取消 {n}', { n: count.cancelled })}</Badge> : null}
          </div> : null}
          <div className='max-h-[36vh] overflow-auto rounded-md border border-hairline'>
            <Table container={false} className='table-fixed'>
              <TableHeader className='sticky top-0 bg-background'>
                <TableRow><TableHead className='w-2/5'>{t('模型')}</TableHead><TableHead>{t('检测结果')}</TableHead></TableRow>
              </TableHeader>
              <TableBody>
                {entries.map((entry, index) => {
                  const model = models[index]
                  let status = t('等待检测')
                  let detail = ''
                  let duration: number | undefined
                  if (entry.state === 'skipped') { status = t('跳过'); detail = entry.reason }
                  if (entry.state === 'running') status = stopping ? t('正在取消') : t('检测中')
                  if (entry.state === 'cancelled') status = t('已取消')
                  if (entry.state === 'error') {
                    status = t('网关或上游错误')
                    detail = entry.error ? errorMessage(entry.error) : t('本机网关无响应')
                  }
                  if (entry.state === 'done') {
                    const passed = batchTestPassed(entry.response)
                    status = passed ? t('正常') : failureLabel(entry.response.status)
                    detail = entry.response.error || (passed ? '' : String(entry.response.status || ''))
                    duration = entry.response.duration_ms
                  }
                  return <TableRow key={JSON.stringify([model.provider, model.id, index])}>
                    <TableCell className='whitespace-normal break-all'>
                      <div>{model.name || model.id}</div>
                      <div className='text-xs text-subtle'>{model.providerLabel || model.provider}</div>
                    </TableCell>
                    <TableCell className='whitespace-normal break-words'>
                      <div className='flex flex-wrap gap-x-2'><span>{status}</span>
                        {typeof duration === 'number' && duration >= 0 ? <span className='tabular-nums text-subtle'>{duration} ms</span> : null}
                      </div>
                      {detail ? <div className='text-xs text-subtle'>{detail}</div> : null}
                    </TableCell>
                  </TableRow>
                })}
              </TableBody>
            </Table>
          </div>
        </DialogBody>
        <DialogFooter>
          {busy ? <Button variant='outline' disabled={stopping} onClick={() => {
            setStopping(true)
            task.current?.cancel()
          }}>{t('取消检测')}</Button> : <>
            <Button variant='outline' onClick={onClose}>{t('关闭')}</Button>
            <Button disabled={!supported || !remembered.ready || !key || !keys.ready || keys.loading || !targets.some(item => !item.skip)}
              onClick={start}>{results ? t('重新检测') : t('开始检测')}</Button>
          </>}
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
