import type { usePluginFileInstall } from '../../../ui-shared/plugins-file-install'

export { clampMaxPackBytes, LEGACY_MAX_PACK_BYTES, PluginFileInstallDialog, PluginFileInstallProgress, usePluginFileInstall } from '../../../ui-shared/plugins-file-install'
export type PluginFileInstallModel = ReturnType<typeof usePluginFileInstall>
