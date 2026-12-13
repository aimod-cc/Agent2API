import { callJson, requestDirect } from './assistant-api'
import { ImageGenerationPanel } from '../../../ui-shared/tools-image-config'
import { downloadToolImageBlob } from '../../../ui-shared/tools-image-history'
import { downloadToolVideoBlob, type RuntimeDiagnostic, type VideoTask, type VideoTaskApi } from '../../../ui-shared/tools-video-tasks'
import type { ImageToolApi } from '../../../ui-shared/tools-image-types'

const BASE = '/api/tools/image-generation'
const api: ImageToolApi = {
  load: () => callJson('GET', `${BASE}/config`),
  save: config => callJson('PUT', `${BASE}/config`, config),
  jobs: () => callJson('GET', `${BASE}/jobs`),
  remove: id => callJson('DELETE', `${BASE}/jobs/${encodeURIComponent(id)}`),
  download: async file => {
    const bridge = (window as unknown as { workbuddyDesktop?: { saveToolImage?: (id: string) => Promise<unknown> } }).workbuddyDesktop
    if (bridge?.saveToolImage) { await bridge.saveToolImage(file.id); return }
    const response = await requestDirect(`${BASE}/files/${encodeURIComponent(file.id)}`, { method: 'GET' })
    if (!response.ok) throw new Error(`HTTP ${response.status}`)
    downloadToolImageBlob(file, await response.blob())
  },
}

const videoApi: VideoTaskApi = {
  diagnose: () => callJson<RuntimeDiagnostic>('POST', '/api/plugins/tasks/run', {
    provider: 'muse',
    task: 'runtime_diagnostics',
  }),
  list: async accountId => (await callJson<VideoTask[]>('GET',
    `/api/media/tasks?provider=muse&account=${encodeURIComponent(accountId)}&limit=50`))
    .filter(task => task.media_kind === 'video'),
  create: (accountId, request) => callJson<VideoTask>('POST',
    `/api/media/tasks?provider=muse&account=${encodeURIComponent(accountId)}`, request),
  cancel: (accountId, taskId) => callJson<VideoTask>('POST',
    `/api/media/tasks/${encodeURIComponent(taskId)}/cancel?provider=muse&account=${encodeURIComponent(accountId)}`),
  deleteAsset: (accountId, resourceId) => callJson('DELETE',
    `/api/media/assets/${encodeURIComponent(resourceId)}?provider=muse&account=${encodeURIComponent(accountId)}`),
  download: async (accountId, task) => {
    if (!task.resource_id) throw new Error('视频资源尚未准备好')
    const response = await requestDirect(
      `/api/media/assets/${encodeURIComponent(task.resource_id)}?provider=muse&account=${encodeURIComponent(accountId)}`,
      { method: 'GET' },
    )
    if (!response.ok) throw new Error(`HTTP ${response.status}`)
    downloadToolVideoBlob(task, await response.blob())
  },
}

export function ImageGenerationConfigPanel({ onChanged }: { onChanged: () => void }) {
  return <ImageGenerationPanel api={api} videoApi={videoApi} onChanged={onChanged} />
}
