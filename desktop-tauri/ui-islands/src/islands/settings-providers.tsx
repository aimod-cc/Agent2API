import { openPluginDetailsForProvider } from './plugins-navigation'

/** 兼容旧调用点：提供商专属设置已合并入「插件」详情弹窗。 */
export function openProviderSettings(provider = ''): void {
  openPluginDetailsForProvider(provider)
}
