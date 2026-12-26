/**
 * 标签（tags）的**数据层**：读定义 / 按对象取标签 / 整份保存。
 *
 * 标签定义与绑定由后端 `/api/tags` 整份读写（存在 `kv` 表的 `tags` 行，见
 * `config::tags`）。首屏 `/api/session` 与账号列表快照都会带一份 `tags`，本模块
 * 优先用本地最新保存值（`store.tags`），缺省回落快照，保证「保存后立刻生效」。
 *
 * 绑定存储在后端是「目标 → 标签 id 数组」；这里按三类目标（账号 / 提供商 / 模型）
 * 提供同一套取值函数，调用方只关心「这个对象挂了哪些标签」。
 */
import { errorMessage, shared, toast, type TagDefinition, type TagsSettings } from './accounts-shared'
import { patch, snapshot, getStore } from './accounts-store'
import { t } from '../i18n'

const EMPTY_TAGS: TagsSettings = { definitions: [], accounts: {}, providers: {}, models: {} }

/** 当前生效的标签设置：本地保存值优先，其次快照，最后空。 */
export function tagsSettings(): TagsSettings {
  const source = getStore().tags || snapshot()?.tags
  if (!source || !Array.isArray(source.definitions)) return EMPTY_TAGS
  return {
    definitions: source.definitions,
    accounts: source.accounts && typeof source.accounts === 'object' ? source.accounts : {},
    providers: source.providers && typeof source.providers === 'object' ? source.providers : {},
    models: source.models && typeof source.models === 'object' ? source.models : {},
  }
}

/** 全部标签定义。 */
export function tagDefinitions(): TagDefinition[] {
  return tagsSettings().definitions
}

/** 按 id 取一条标签定义；找不到返回 null。 */
export function tagDefinitionById(id: string): TagDefinition | null {
  return tagDefinitions().find(tag => tag.id === id) || null
}

/** 某类目标（账号 / 提供商 / 模型）绑定的标签 id 列表。 */
export function tagIdsOf(kind: 'accounts' | 'providers' | 'models', target: string): string[] {
  if (!target) return []
  const map = tagsSettings()[kind]
  return Array.isArray(map[target]) ? map[target] : []
}

/** 某类目标绑定的标签定义（过滤掉指向已删定义的孤儿 id）。 */
export function tagsOf(kind: 'accounts' | 'providers' | 'models', target: string): TagDefinition[] {
  const ids = tagIdsOf(kind, target)
  if (!ids.length) return []
  const definitions = tagDefinitions()
  return ids.map(id => definitions.find(tag => tag.id === id)).filter((tag): tag is TagDefinition => Boolean(tag))
}

/** 模型标签的目标键：`provider:model`（与后端 `tag_model_key` 同口径）。 */
export function modelTagKey(provider: string, model: string): string {
  return `${provider}:${model}`
}

/** 标签配色：与后端 `config::tags::ALLOWED_COLORS` 逐项一致。 */
export const TAG_COLORS: ReadonlyArray<{ key: string; label: string; hex: string }> = [
  { key: 'blue', label: '蓝色', hex: '#2563eb' },
  { key: 'emerald', label: '绿色', hex: '#10b981' },
  { key: 'amber', label: '琥珀', hex: '#f59e0b' },
  { key: 'violet', label: '紫色', hex: '#8b5cf6' },
  { key: 'rose', label: '玫红', hex: '#f43f5e' },
  { key: 'slate', label: '灰蓝', hex: '#64748b' },
]

/** 标签颜色 → 展示用十六进制；未知值回落蓝色（与后端归一化一致）。 */
export function tagColorHex(color: string | undefined): string {
  return TAG_COLORS.find(item => item.key === color)?.hex ?? '#2563eb'
}

/** 标签颜色 → Badge 的 variant（复用项目语义色，不另造一套）。 */
export function tagBadgeVariant(color: string | undefined): 'info' | 'success' | 'warning' | 'brand' | 'destructive' | 'outline' {
  switch (color) {
    case 'emerald': return 'success'
    case 'amber': return 'warning'
    case 'violet': return 'brand'
    case 'rose': return 'destructive'
    case 'slate': return 'outline'
    default: return 'info'
  }
}

/** 接受一份新的标签设置（保存响应或快照），写入本地 store 并重绘。 */
export function acceptTags(next: TagsSettings | null | undefined): void {
  if (!next || !Array.isArray(next.definitions)) return
  patch({
    tags: {
      definitions: next.definitions,
      accounts: next.accounts && typeof next.accounts === 'object' ? next.accounts : {},
      providers: next.providers && typeof next.providers === 'object' ? next.providers : {},
      models: next.models && typeof next.models === 'object' ? next.models : {},
    },
  })
}

/** 整份保存标签设置；成功返回 true 并写入本地 store。 */
export async function saveTags(next: TagsSettings): Promise<boolean> {
  const api = shared().workbuddyDesktop
  if (!api?.saveTags) {
    toast(t('标签保存接口不可用，请更新网关后重试'), 'err')
    return false
  }
  try {
    const saved = await api.saveTags(next)
    acceptTags(saved && Array.isArray(saved.definitions) ? saved : next)
    return true
  } catch (error) {
    toast(t('保存标签失败：{message}', { message: errorMessage(error) }), 'err')
    return false
  }
}