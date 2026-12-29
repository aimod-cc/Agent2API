import { apiCall } from './client'
import type {
  SandboxOutcome,
  TaskJob,
  TaskJobRun,
  TaskJobsPayload,
  TaskPluginsPayload,
} from '../../../ui-shared/task-plugins-types'

export function fetchTaskPlugins(signal?: AbortSignal): Promise<TaskPluginsPayload> {
  return apiCall<TaskPluginsPayload>('/api/task-plugins', { signal })
}

export function fetchTaskJobs(signal?: AbortSignal): Promise<TaskJobsPayload> {
  return apiCall<TaskJobsPayload>('/api/task-jobs', { signal })
}

export function createTaskJob(payload: Record<string, unknown>): Promise<{ job: TaskJob }> {
  return apiCall<{ job: TaskJob }>('/api/task-jobs', { method: 'POST', body: payload })
}

export function updateTaskJob(id: string, payload: Record<string, unknown>): Promise<{ job: TaskJob }> {
  return apiCall<{ job: TaskJob }>(`/api/task-jobs/${encodeURIComponent(id)}`, {
    method: 'PUT',
    body: payload,
  })
}

export function patchTaskJob(id: string, payload: { enabled?: boolean; proxyId?: string }): Promise<{ job: TaskJob }> {
  return apiCall<{ job: TaskJob }>(`/api/task-jobs/${encodeURIComponent(id)}`, {
    method: 'PATCH',
    body: payload,
  })
}

export function deleteTaskJob(id: string): Promise<{ deleted: boolean }> {
  return apiCall<{ deleted: boolean }>(`/api/task-jobs/${encodeURIComponent(id)}`, {
    method: 'DELETE',
  })
}

export function runTaskJobNow(id: string): Promise<{ outcome: SandboxOutcome }> {
  return apiCall<{ outcome: SandboxOutcome }>(`/api/task-jobs/${encodeURIComponent(id)}/run`, {
    method: 'POST',
    body: {},
    noAuthReplay: true,
  })
}

export function stopTaskJob(id: string): Promise<{ stopped: boolean }> {
  return apiCall<{ stopped: boolean }>(`/api/task-jobs/${encodeURIComponent(id)}/stop`, {
    method: 'POST',
    body: {},
  })
}

export function triggerTaskJobAction(
  id: string,
  actionId: string,
  values: Record<string, unknown>,
): Promise<{ outcome: SandboxOutcome; job?: TaskJob }> {
  return apiCall<{ outcome: SandboxOutcome; job?: TaskJob }>(
    `/api/task-jobs/${encodeURIComponent(id)}/action`,
    {
      method: 'POST',
      body: { actionId, values },
      noAuthReplay: true,
    },
  )
}

export function fetchTaskJobRuns(id: string, limit = 50): Promise<{ runs: TaskJobRun[] }> {
  return apiCall<{ runs: TaskJobRun[] }>(
    `/api/task-jobs/${encodeURIComponent(id)}/runs?limit=${limit}`,
  )
}

export function clearTaskJobRuns(id: string): Promise<{ cleared: boolean }> {
  return apiCall<{ cleared: boolean }>(`/api/task-jobs/${encodeURIComponent(id)}/runs`, {
    method: 'DELETE',
  })
}

export function updateTaskPluginNotifyPermission(
  pluginId: string,
  notifyAllowed: boolean,
): Promise<unknown> {
  return apiCall(`/api/task-plugins/${encodeURIComponent(pluginId)}`, {
    method: 'PATCH',
    body: { notifyAllowed },
  })
}

export function updateTaskPluginCaptchaPermission(
  pluginId: string,
  captchaAllowed: boolean,
): Promise<unknown> {
  return apiCall(`/api/task-plugins/${encodeURIComponent(pluginId)}`, {
    method: 'PATCH',
    body: { captchaAllowed },
  })
}

import type { PluginCaptchaEngine } from '../../../ui-shared/plugin-captcha-frames'

export type MobileTaskCaptchaTask = {
  requestId: string
  pluginId: string
  pluginName: string
  jobId: string
  jobName: string
  title: string
  engine: PluginCaptchaEngine
  config: Record<string, unknown>
  expiresAt: number
  remainingMs: number
}

export function pollTaskCaptcha(
  clientId: string,
  ready: boolean,
): Promise<{ active?: boolean; task?: MobileTaskCaptchaTask | null; pollIntervalMs?: number }> {
  return apiCall('/api/task-plugins/captcha/poll', {
    method: 'POST',
    body: { clientId, ready },
    quiet: true,
  })
}

export function completeTaskCaptcha(payload: {
  clientId: string
  requestId: string
  status: 'verified' | 'cancelled' | 'timeout' | 'failed'
  result?: Record<string, unknown>
}): Promise<{ accepted?: boolean }> {
  return apiCall('/api/task-plugins/captcha/complete', {
    method: 'POST',
    body: payload,
    quiet: true,
  })
}
