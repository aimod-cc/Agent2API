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

export function defaultModelLevels(client: AgentClient, protocol?: string): string[] {
  if (client.id === 'opencode' && protocol === 'anthropic') return ['none', 'low', 'medium', 'high', 'xhigh', 'max']
  return CLIENT_EFFORT_LEVELS[client.id] ?? ['low', 'medium', 'high']
}

export function modelLevels(client: AgentClient, levels: string[], protocol?: string): string[] {
  if (client.id === 'opencode' && protocol === 'anthropic') return [...new Set(levels.map(level => ['off', 'disabled'].includes(level) ? 'none' : level).filter(level => ['none', 'low', 'medium', 'high', 'xhigh', 'max'].includes(level)))]
  return [...new Set(levels.map(level => client.id === 'dsh' ? ['none', 'disabled'].includes(level) ? 'off' : level === 'mid' ? 'medium' : level
    : client.id === 'codex' && ['off', 'disabled'].includes(level) ? 'none' : level)
    .filter(level => !CLIENT_EFFORT_LEVELS[client.id] || CLIENT_EFFORT_LEVELS[client.id].includes(level)))]
}

export function modelFieldNote(client: AgentClient): string {
  if (client.id === 'claude-code') return t('Claude Code 支持多模型菜单和逐模型思考等级；上下文及输入能力由客户端识别，不把自动压缩阈值冒充上下文窗口。')
  if (client.id === 'claude-desktop') return t('接入本网关支持任意模型与路由组，并自动声明 1M 上下文；默认模型将排在 Claude Desktop 模型菜单首位。自定义服务直连模式下模型列表可留空，手动填写需使用 claude-sonnet-* / claude-opus-* / claude-haiku-* / claude-fable-* 名称。')
  if (client.id === 'codex') return t('Codex 的模型目录支持逐模型上下文、图片和思考档位，不提供可写的逐模型输出上限。')
  if (client.id === 'kimi-code') return t('Kimi Code 只能追加能力声明，不能关闭内置识别的能力。输出上限仅新版 Anthropic 协议生效；旧版不写入思考档位。')
  return ''
}
