import { t } from '../i18n'
import type { AgentClient, AgentModel, AgentProfile } from './agent-types'

export function modelFields(client: AgentClient, profile?: AgentProfile): Array<keyof AgentModel> {
  if (client.modelFields) return client.modelFields.filter(field => client.id !== 'kimi-code' || field !== 'maxOutputTokens' || profile?.protocol === 'anthropic')
  if (client.id === 'claude-code' || client.id === 'claude-desktop') return []
  if (client.id === 'codex') return ['contextWindow', 'supportsTools', 'supportsImages']
  const defaults: Array<keyof AgentModel> = ['contextWindow', 'maxOutputTokens', 'supportsTools', 'supportsImages', 'supportsReasoning']
  if (client.id === 'kimi-code' && profile?.protocol !== 'anthropic') return defaults.filter(field => field !== 'maxOutputTokens')
  return defaults
}

const CLIENT_EFFORT_LEVELS: Record<string, string[]> = {
  'claude-code': ['low', 'medium', 'high', 'xhigh'],
  codex: ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max', 'ultra'],
  zed: ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'],
  dsh: ['off', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max'],
}

const STANDARD_REASONING_LEVELS = ['none', 'minimal', 'low', 'medium', 'high', 'xhigh', 'max']
const REASONING_LEVELS_CLIENTS = new Set([
  'codex',
  'opencode',
  'workbuddy',
  'vscode-copilot',
  'crush',
  'cline',
  'dsh',
  'zcode',
  'kimi-code',
])

export function isLegacyKimiClient(client: AgentClient): boolean {
  return client.id === 'kimi-code' && /(?:^|[/\\])\.kimi[/\\]config\.toml$/.test(client.resolvedPath)
}

export function supportsModelReasoningLevels(client: AgentClient): boolean {
  if (!REASONING_LEVELS_CLIENTS.has(client.id)) return false
  if (isLegacyKimiClient(client)) return false
  return true
}

export function supportsModelDefaultEffort(client: AgentClient): boolean {
  if (!client.supportsEffort) return false
  if (['cline', 'dsh', 'zcode'].includes(client.id)) return false
  if (isLegacyKimiClient(client)) return false
  return true
}

export function allowedReasoningLevels(client: AgentClient, protocol?: string): string[] {
  if (client.id === 'opencode' && protocol === 'anthropic') {
    return ['none', 'low', 'medium', 'high', 'xhigh', 'max']
  }
  return CLIENT_EFFORT_LEVELS[client.id] ?? STANDARD_REASONING_LEVELS
}

export function commonReasoningLevels(client: AgentClient, protocol?: string): string[] {
  const allowed = allowedReasoningLevels(client, protocol)
  const preferred = ['low', 'medium', 'high', 'xhigh'].filter(level => allowed.includes(level))
  return preferred.length > 0 ? preferred : allowed.slice(0, 4)
}

export function defaultModelLevels(client: AgentClient, protocol?: string): string[] {
  if (client.id === 'opencode' && protocol === 'anthropic') return ['none', 'low', 'medium', 'high', 'xhigh', 'max']
  return CLIENT_EFFORT_LEVELS[client.id] ?? ['low', 'medium', 'high']
}

export function modelLevels(client: AgentClient, levels: string[], protocol?: string): string[] {
  const allowed = allowedReasoningLevels(client, protocol)
  if (client.id === 'opencode' && protocol === 'anthropic') {
    const normalized = new Set(
      levels
        .map(level => ['off', 'disabled'].includes(level) ? 'none' : level)
        .filter(level => allowed.includes(level)),
    )
    return allowed.filter(level => normalized.has(level))
  }
  const normalized = levels
    .map(level => client.id === 'dsh'
      ? (['none', 'disabled'].includes(level) ? 'off' : level === 'mid' ? 'medium' : level)
      : (client.id === 'codex' && ['off', 'disabled'].includes(level) ? 'none' : level))
    .filter(level => !CLIENT_EFFORT_LEVELS[client.id] || CLIENT_EFFORT_LEVELS[client.id].includes(level))
  const unique = [...new Set(normalized)]
  const ordered = allowed.filter(level => unique.includes(level))
  const extras = unique.filter(level => !allowed.includes(level))
  return [...ordered, ...extras]
}

export function highestReasoningLevel(client: AgentClient, levels: string[], protocol?: string): string {
  if (!supportsModelDefaultEffort(client)) return ''
  const ordered = modelLevels(client, levels, protocol).filter(level => level !== 'none' && level !== 'off')
  return ordered[ordered.length - 1] ?? ''
}

export function sameReasoningLevels(client: AgentClient, a: string[], b: string[], protocol?: string): boolean {
  const sa = modelLevels(client, a, protocol)
  const sb = modelLevels(client, b, protocol)
  return sa.length === sb.length && sa.every((item, idx) => item === sb[idx])
}

export function reasoningLevelHint(level: string): string {
  return {
    none: t('不开启思考'),
    off: t('关闭思考'),
    minimal: t('极简思考'),
    low: t('轻量快速'),
    medium: t('速度与深度平衡'),
    high: t('复杂问题深度思考'),
    xhigh: t('超高深度思考'),
    max: t('最大思考深度'),
    ultra: t('极限思考（支持模型生效）'),
  }[level] || level
}

export function modelFieldNote(client: AgentClient): string {
  if (client.id === 'claude-code') return t('Claude Code 支持多模型菜单和逐模型思考等级；上下文及输入能力由客户端识别，不把自动压缩阈值冒充上下文窗口。')
  if (client.id === 'claude-desktop') return t('接入本网关支持任意模型与路由组，并自动声明 1M 上下文；默认模型将排在 Claude Desktop 模型菜单首位。自定义服务直连模式下模型列表可留空，手动填写需使用 claude-sonnet-* / claude-opus-* / claude-haiku-* / claude-fable-* 名称。')
  if (client.id === 'codex') return t('Codex 的模型目录支持逐模型上下文、图片和思考档位，不提供可写的逐模型输出上限。')
  if (client.id === 'kimi-code') return t('Kimi Code 只能追加能力声明，不能关闭内置识别的能力。输出上限仅新版 Anthropic 协议生效；旧版不写入思考档位。')
  return ''
}
