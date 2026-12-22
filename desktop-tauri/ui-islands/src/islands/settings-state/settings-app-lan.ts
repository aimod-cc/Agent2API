import { errorMessage, normalizeApp, shared, toast, type AppSettings } from '../settings-model'
import { t } from '../../i18n'
import { consumeBootstrapSection } from './settings-bootstrap'
import { beginBusy, endBusy, getBusyScope, getSnapshot, publish, publishApp, repaint } from './settings-store'

/* ─── 启动与托盘 ───────────────────────────── */

/**
 * 铺启动设置。传 undefined 不做事（React 侧本来就是派生渲染，没有「按旧值重绘」这回事）；
 * 传 null / 非对象按「主进程未返回」处理，但**保留当前开关值** —— 旧实现那时也没动 DOM 的
 * checked，刷新失败不该把用户刚拨的开关吞掉。
 */
export function renderSettings(data?: unknown): void {
  if (data === undefined) return
  if (!data || typeof data !== 'object') {
    publishApp({ status: 'unavailable' })
    return
  }
  const record = data as Record<string, unknown>
  // 硬件加速缺字段默认开启；其余字段保持原有解析口径。
  // lanIp / port / adminRegistered 是旁路读数，不在启动设置的响应里 —— 保留当前值。
  publishApp({
    status: 'ready',
    closeToTray: record.closeToTray === true,
    autostart: record.autostart === true,
    lanAccess: record.lanAccess === true,
    lanPanel: record.lanPanel === true,
    lightweightMode: record.lightweightMode === true,
    hardwareAcceleration: record.hardwareAcceleration !== false,
    floatIslandEnabled: record.floatIslandEnabled === true,
    floatIslandLaunchOnly: record.floatIslandLaunchOnly === true,
    showTrayIcon: record.showTrayIcon !== false,
    hideDockWhenMinimized: record.hideDockWhenMinimized === true,
  })
}

export async function loadSettings(): Promise<void> {
  try {
    renderSettings(await shared().workbuddyDesktop?.getAppSettings())
  } catch (error) {
    console.warn('读取应用设置失败:', errorMessage(error))
    renderSettings(null)
  }
}

/**
 * 局域网访问的旁路读数：本机 IP、网关端口、管理员注册状态。
 *
 * 三个查询互相独立、各自失败各自保持旧值 —— 它们只服务展示与流程提示，
 * 任何一个是空都不该影响设置开关本身。web 端（shim 没有这组方法）直接跳过：
 * 网页面板不渲染这一块。
 */
export async function loadLanExtras(): Promise<void> {
  const api = shared().workbuddyDesktop
  if (!api?.localIp) return
  try {
    publishApp({ lanIp: (await api.localIp()) || null })
  } catch { /* 查不到就不显示，地址展示退化成占位符 */ }
  try {
    const port = Number((await api.getBackendStatus?.())?.port) || 0
    if (port) publishApp({ port })
  } catch { /* 端口保持 0，地址展示退化 */ }
  try {
    const registered = (await api.panelAdminStatus?.())?.registered === true
    publishApp({ adminRegistered: registered })
  } catch { /* 状态保持「未查」；开启流程会再查一次拿最新值 */ }
}

/**
 * 拨动启动 / 托盘开关。patch 是**全量覆盖**（契约要求），其余项取快照里的
 * 当前值 —— 旧实现读的是 DOM 里那个 checkbox 的 checked，等价。
 * 忙碌中早退时什么都不写：受控开关的 checked 来自快照，界面自动「还原这一下拨动」。
 */
export async function saveToggle(
  kind: 'tray' | 'autostart' | 'lightweight' | 'floatIsland' | 'floatIslandLaunchOnly' | 'showTrayIcon' | 'hideDockWhenMinimized',
  next: boolean,
): Promise<void> {
  if (getBusyScope()) { repaint(); return }
  const previous = getSnapshot().app
  const nextShowTrayIcon = kind === 'showTrayIcon' ? next : previous.showTrayIcon
  const patch: AppSettings = {
    closeToTray: kind === 'tray' ? next : previous.closeToTray,
    autostart: kind === 'autostart' ? next : previous.autostart,
    // 网络访问归「网关 → 网络访问」面板管（它有自己的确认与重启流程），
    // 全量覆盖的 patch 里原样带上磁盘现值，避免把它悄悄抹掉
    lanAccess: previous.lanAccess,
    lanPanel: previous.lanPanel,
    lightweightMode: !nextShowTrayIcon
      ? false
      : kind === 'lightweight' ? next : previous.lightweightMode,
    hardwareAcceleration: previous.hardwareAcceleration,
    floatIslandEnabled: kind === 'floatIsland' ? next : previous.floatIslandEnabled,
    floatIslandLaunchOnly: kind === 'floatIslandLaunchOnly' ? next : previous.floatIslandLaunchOnly,
    showTrayIcon: nextShowTrayIcon,
    hideDockWhenMinimized: !nextShowTrayIcon
      ? false
      : kind === 'hideDockWhenMinimized' ? next : previous.hideDockWhenMinimized,
  }
  beginBusy('app')
  publishApp(patch)
  const label = kind === 'autostart'
    ? t('开机自动启动')
    : kind === 'lightweight'
      ? t('轻量模式')
      : kind === 'floatIsland'
        ? t('桌面灵动岛悬浮窗')
        : kind === 'floatIslandLaunchOnly'
          ? t('启动时仅显示灵动岛')
          : kind === 'showTrayIcon'
            ? t('显示顶部菜单栏托盘图标')
            : kind === 'hideDockWhenMinimized'
              ? t('隐藏到托盘时隐藏程序坞图标')
              : t('关闭窗口时最小化到托盘')
  try {
    const api = shared().workbuddyDesktop
    if (!api) throw new Error(t('主进程桥不可用'))
    const saved = await api.saveAppSettings(patch)
    // 以主进程返回的设置为准渲染，避免界面与真实状态不一致（旁路读数保留当前值）
    publishApp({ status: 'ready', ...normalizeApp(saved, patch) })
    toast(t('✅ 已更新「{label}」', { label }))
  } catch (error) {
    // 回滚到拨动前的状态（旧实现：已知状态按状态回滚，未知状态只把刚切的这项切回去）
    publishApp(previous)
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
  } finally {
    endBusy()
  }
}

/* ─── 局域网访问（仅桌面端；流程说明见各函数） ── */

/**
 * 拨动「允许局域网访问」。开与关都先过确认框：开启意味着监听地址出回环
 * （安全语义变化 + 可能要先注册管理员），关闭意味着局域网设备马上断开，
 * 且两者都要**重启应用**才生效 —— 这些都该让用户先知道。
 * 确认前开关不落快照（受控组件自动弹回），保存成功后随重启以新值重来。
 */
export function toggleLan(next: boolean): void {
  if (getBusyScope()) { repaint(); return }
  publish({ lanConfirm: { mode: next ? 'enable' : 'disable', panel: getSnapshot().app.lanPanel } })
}

/** 拨动「同时开放网页管理面板」（仅在局域网访问开启时可拨；同样要重启应用） */
export function toggleLanPanel(next: boolean): void {
  if (getBusyScope()) { repaint(); return }
  publish({ lanConfirm: { mode: 'panel', panel: next } })
}

/** 确认框的出口（与 resolveRetentionConfirm 同形）：确认 true / 取消与关窗 false */
export function resolveLanConfirm(accepted: boolean): void {
  const current = getSnapshot().lanConfirm
  publish({ lanConfirm: null })
  if (!current || !accepted) return
  if (current.mode === 'disable') { void applyLan(false, false); return }
  if (current.mode === 'panel') { void applyLan(true, current.panel); return }
  void proceedEnable()
}

/**
 * 开启流程：确认后先查管理员注册状态（现场查一次，不用加载时的旧值 ——
 * 从加载到确认之间状态可能变过）。已注册直接应用；没注册进注册步，
 * 注册成功后无缝继续（就是用户在确认框里读到的那句「将跳转注册」）。
 */
async function proceedEnable(): Promise<void> {
  const api = shared().workbuddyDesktop
  if (!api?.panelAdminStatus) { toast(t('当前环境不支持网络访问设置'), 'err'); return }
  beginBusy('lan')
  let registered: boolean
  try {
    registered = (await api.panelAdminStatus())?.registered === true
  } catch (error) {
    endBusy()
    toast(t('查询管理员状态失败：{message}', { message: errorMessage(error) }), 'err')
    return
  }
  endBusy()
  publishApp({ adminRegistered: registered })
  if (registered) {
    await applyLan(true, getSnapshot().app.lanPanel)
    return
  }
  publish({ lanRegister: { busy: false, error: '' } })
}

/**
 * 注册表单提交：校验 → 注册 → 直接继续开启流程。校验口径与后端一致
 * （账号 64 字符以内、密码至少 8 位）；「管理员已存在」由壳命令折叠成
 * `existed: true`，这里当作成功继续 —— 流程只关心「现在有没有管理员」。
 */
export async function submitLanRegister(username: string, password: string): Promise<void> {
  if (getBusyScope()) return
  const api = shared().workbuddyDesktop
  if (!api?.panelRegister) return
  const name = username.trim()
  if (!name || name.length > 64) {
    publish({ lanRegister: { busy: false, error: t('请填写管理员账号（64 字符以内）') } })
    return
  }
  if (password.length < 8) {
    publish({ lanRegister: { busy: false, error: t('密码至少 8 位') } })
    return
  }
  publish({ lanRegister: { busy: true, error: '' } })
  try {
    await api.panelRegister(name, password)
    // 用户在注册期间关掉了弹窗：中止开启流程（管理员已注册的事实保留，无害，
    // 下次开启会直接跳过注册步），不能替一个已经取消的用户把应用重启了
    if (getSnapshot().lanRegister === null) return
    publish({ lanRegister: null })
    publishApp({ adminRegistered: true })
    await applyLan(true, getSnapshot().app.lanPanel)
  } catch (error) {
    publish({ lanRegister: { busy: false, error: errorMessage(error) } })
  }
}

/** 注册步的取消：整个开启流程中止，开关保持原状（管理员若已注册就留着，无害） */
export function cancelLanRegister(): void {
  publish({ lanRegister: null })
}

/**
 * 应用切换：写设置并重启（「自动补首把 Key」的判断在壳命令里，返回值据此提示）。
 * 成功路径上应用马上重启、页面重载，这里的 toast 多半只闪一下 —— 但失败路径
 * （写盘失败、管理员校验被拒）必须如实地把开关弹回去，靠 loadSettings 回滚。
 */
async function applyLan(enabled: boolean, panel: boolean): Promise<void> {
  if (getBusyScope()) return
  const api = shared().workbuddyDesktop
  if (!api?.changeLanAccess) { toast(t('当前环境不支持网络访问设置'), 'err'); return }
  beginBusy('lan')
  publishApp({ lanAccess: enabled, lanPanel: panel })
  try {
    const result = await api.changeLanAccess(enabled, panel) as { createdKey?: unknown } | null | undefined
    if (result?.createdKey) toast(t('✅ 已自动创建网关 Key「默认」（可在「网关 Key」页查看）'))
    toast(t('✅ 设置已保存，应用正在重启…'))
  } catch (error) {
    toast(t('保存失败：{message}', { message: errorMessage(error) }), 'err')
    await loadSettings() // 回滚到磁盘上的真实值
  } finally {
    endBusy()
  }
}


/* ─── 面板账户（设置页「账户」分类）── */

export async function loadAccount(): Promise<void> {
  try {
    const state = await consumeBootstrapSection('panelAccount', () => shared().workbuddyDesktop?.getPanelAccount())
    publish({
      account: {
        status: 'ready',
        registered: state?.registered === true,
        username: typeof state?.username === 'string' ? state.username : '',
        password: getSnapshot().account.password,
        usernameDialog: getSnapshot().account.usernameDialog,
      },
    })
  } catch (error) {
    publish({ account: { ...getSnapshot().account, status: 'unavailable' } })
    console.warn('读取面板账户失败:', errorMessage(error))
  }
}

/** 打开改密码弹窗（表单值由弹窗自己持有，这里只管开关与忙碌态） */
export function openPasswordDialog(): void {
  if (!getSnapshot().account.registered) return
  publish({ account: { ...getSnapshot().account, password: { busy: false, error: '' } } })
}

/** 关闭改密码弹窗（忙碌中不允许关 —— 请求还在路上，关掉就看不到结果） */
export function closePasswordDialog(): void {
  if (getSnapshot().account.password?.busy) return
  publish({ account: { ...getSnapshot().account, password: null } })
}

/**
 * 提交改密码。校验口径与后端一致（新密码至少 8 位、不能与旧密码相同），
 * 前端先挡一道只是为了少一次往返；真正的判据在 `panel_change_password`。
 */
export async function submitPasswordChange(oldPassword: string, newPassword: string): Promise<void> {
  const current = getSnapshot().account.password
  if (!current || current.busy) return
  if (!oldPassword) {
    publish({ account: { ...getSnapshot().account, password: { busy: false, error: t('请输入当前密码') } } })
    return
  }
  if (newPassword.length < 8) {
    publish({ account: { ...getSnapshot().account, password: { busy: false, error: t('新密码至少 8 位') } } })
    return
  }
  if (newPassword === oldPassword) {
    publish({ account: { ...getSnapshot().account, password: { busy: false, error: t('新密码不能与当前密码相同') } } })
    return
  }
  publish({ account: { ...getSnapshot().account, password: { busy: true, error: '' } } })
  try {
    await shared().workbuddyDesktop?.changePanelPassword(oldPassword, newPassword)
    // 其他会话已被后端撤销，本机这条仍然有效 —— 关掉弹窗、提示即可
    publish({ account: { ...getSnapshot().account, password: null } })
    toast(t('✅ 密码已修改，其他设备的登录已失效'))
  } catch (error) {
    publish({
      account: {
        ...getSnapshot().account,
        password: { busy: false, error: errorMessage(error) },
      },
    })
  }
}

/** 打开修改管理员账号弹窗 */
export function openUsernameDialog(): void {
  if (!getSnapshot().account.registered) return
  publish({ account: { ...getSnapshot().account, usernameDialog: { busy: false, error: '' } } })
}

/** 关闭修改管理员账号弹窗（忙碌中不允许关） */
export function closeUsernameDialog(): void {
  if (getSnapshot().account.usernameDialog?.busy) return
  publish({ account: { ...getSnapshot().account, usernameDialog: null } })
}

/** 提交修改管理员账号 */
export async function submitUsernameChange(currentPassword: string, newUsername: string): Promise<void> {
  const current = getSnapshot().account.usernameDialog
  if (!current || current.busy) return
  const trimmed = newUsername.trim()
  if (!currentPassword) {
    publish({ account: { ...getSnapshot().account, usernameDialog: { busy: false, error: t('请输入当前密码') } } })
    return
  }
  if (!trimmed || trimmed.length > 64) {
    publish({ account: { ...getSnapshot().account, usernameDialog: { busy: false, error: t('请填写管理员账号（1-64 字符）') } } })
    return
  }
  if (trimmed === getSnapshot().account.username) {
    publish({ account: { ...getSnapshot().account, usernameDialog: { busy: false, error: t('新账号不能与当前账号相同') } } })
    return
  }
  const api = shared().workbuddyDesktop
  if (!api?.changePanelUsername) {
    publish({ account: { ...getSnapshot().account, usernameDialog: { busy: false, error: t('当前版本服务端暂不支持修改管理员账号') } } })
    return
  }
  publish({ account: { ...getSnapshot().account, usernameDialog: { busy: true, error: '' } } })
  try {
    const res = await api.changePanelUsername(currentPassword, trimmed)
    const updatedName = typeof res?.username === 'string' && res.username ? res.username : trimmed
    publish({
      account: {
        ...getSnapshot().account,
        username: updatedName,
        usernameDialog: null,
      },
    })
    toast(t('✅ 管理员账号已修改为「{name}」，其他设备的登录已失效', { name: updatedName }))
  } catch (error) {
    publish({
      account: {
        ...getSnapshot().account,
        usernameDialog: { busy: false, error: errorMessage(error) },
      },
    })
  }
}

