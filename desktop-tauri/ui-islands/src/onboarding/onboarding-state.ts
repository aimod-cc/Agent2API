import * as React from 'react'
import { hasServerSettings, target } from '../islands/desktop-connection'

export type WizardStepId = 'preferences' | 'server'
export type ActiveStage = 'none' | 'wizard' | 'tour'

interface PersistedOnboarding {
  wizardDone: boolean
  tourDone: boolean
  pendingTour?: boolean
  wizardStep?: WizardStepId
}

export interface OnboardingSnapshot {
  stage: ActiveStage
  wizardStep: WizardStepId
  completedMaxIndex: number
  tourIndex: number
}

const STORAGE_KEY = 'workbuddy-onboarding-v1'

export const TOUR_PAGE_KEYS = ['accounts', 'keys', 'agent', 'plugins'] as const
export type TourPageKey = (typeof TOUR_PAGE_KEYS)[number]

function readRawPersisted(): PersistedOnboarding | null {
  try {
    const raw = localStorage.getItem(STORAGE_KEY)
    if (!raw) return null
    const parsed = JSON.parse(raw) as Partial<PersistedOnboarding>
    if (typeof parsed !== 'object' || parsed === null) return null
    return {
      wizardDone: parsed.wizardDone === true,
      tourDone: parsed.tourDone === true,
      pendingTour: parsed.pendingTour === true,
      wizardStep: parsed.wizardStep === 'server' ? 'server' : 'preferences',
    }
  } catch {
    return null
  }
}

function writePersisted(next: PersistedOnboarding): void {
  try {
    localStorage.setItem(STORAGE_KEY, JSON.stringify(next))
  } catch {
    /* 隐私模式或存储受限时不影响当次会话 */
  }
}

/**
 * 识别升级前已在使用本软件的老用户痕迹：
 * - 切换过页面会留下 `workbuddy-desktop-page`（首屏自动恢复时 persist:false 不会写它）
 * - 自定义或同步过侧边栏会留下 `workbuddy-sidebar-layout-v1`
 * - 已配置并连接了远端服务器（target() 非空）
 */
function hasExistingUserFootprint(): boolean {
  if (target()) return true
  try {
    if (localStorage.getItem('workbuddy-desktop-page')) return true
    if (localStorage.getItem('workbuddy-sidebar-layout-v1')) return true
  } catch {
    return false
  }
  return false
}

function createInitialSnapshot(): OnboardingSnapshot {
  const saved = readRawPersisted()
  if (saved) {
    if (!saved.wizardDone) {
      const step: WizardStepId = saved.wizardStep === 'server' && hasServerSettings() ? 'server' : 'preferences'
      return {
        stage: 'wizard',
        wizardStep: step,
        completedMaxIndex: step === 'server' ? 1 : 0,
        tourIndex: 0,
      }
    }
    if (saved.pendingTour) {
      writePersisted({ wizardDone: true, tourDone: false, pendingTour: false })
      return {
        stage: 'tour',
        wizardStep: 'preferences',
        completedMaxIndex: 0,
        tourIndex: 0,
      }
    }
    return {
      stage: 'none',
      wizardStep: 'preferences',
      completedMaxIndex: 0,
      tourIndex: 0,
    }
  }

  if (hasExistingUserFootprint()) {
    writePersisted({ wizardDone: true, tourDone: true })
    return {
      stage: 'none',
      wizardStep: 'preferences',
      completedMaxIndex: 0,
      tourIndex: 0,
    }
  }

  // 全新首次启动：记录 wizardDone:false，确保第 1 步切换语言整页刷新后仍停留在向导
  writePersisted({ wizardDone: false, tourDone: false, wizardStep: 'preferences' })
  return {
    stage: 'wizard',
    wizardStep: 'preferences',
    completedMaxIndex: 0,
    tourIndex: 0,
  }
}

let snapshot: OnboardingSnapshot = createInitialSnapshot()
const listeners = new Set<() => void>()

function publish(patch: Partial<OnboardingSnapshot>): void {
  snapshot = { ...snapshot, ...patch }
  for (const listener of listeners) listener()
}

export function subscribeOnboarding(listener: () => void): () => void {
  listeners.add(listener)
  return () => listeners.delete(listener)
}

export function getOnboardingSnapshot(): OnboardingSnapshot {
  return snapshot
}

export function useOnboarding(): OnboardingSnapshot {
  return React.useSyncExternalStore(subscribeOnboarding, getOnboardingSnapshot, getOnboardingSnapshot)
}

export function setWizardStep(step: WizardStepId): void {
  const nextIdx = step === 'server' ? 1 : 0
  const saved = readRawPersisted()
  if (!saved?.wizardDone) {
    writePersisted({
      wizardDone: false,
      tourDone: saved?.tourDone ?? false,
      wizardStep: step,
    })
  }
  publish({
    wizardStep: step,
    completedMaxIndex: Math.max(snapshot.completedMaxIndex, nextIdx),
  })
}

export function navigateAppPage(page: string): void {
  const host = window as unknown as { wbApp?: { showPage?: (name: string) => void } }
  host.wbApp?.showPage?.(page)
}

/**
 * 完成向导：
 * - willRestart=true：即将触发端口变更 / 局域网重启 / 远端切换重启，标记 pendingTour 让新窗口进入后自动弹出悬浮导览；
 * - startTourNow=true：无需重启直接进入主界面，切到第 1 站「账号」并立即开始 4 步悬浮提示；
 * - startTourNow=false（点「跳过并直接进入」）：直接进入主界面不弹导览。
 */
export function completeWizard(options: { willRestart?: boolean; startTourNow?: boolean } = {}): void {
  const saved = readRawPersisted()
  if (options.willRestart) {
    writePersisted({
      wizardDone: true,
      tourDone: saved?.tourDone ?? false,
      pendingTour: !saved?.tourDone,
    })
    return
  }
  if (options.startTourNow && !saved?.tourDone) {
    writePersisted({ wizardDone: true, tourDone: false, pendingTour: false })
    navigateAppPage(TOUR_PAGE_KEYS[0])
    publish({ stage: 'tour', tourIndex: 0 })
    return
  }
  writePersisted({ wizardDone: true, tourDone: saved?.tourDone ?? true, pendingTour: false })
  publish({ stage: 'none' })
}

/** 重新打开首次设置向导（从设置页手动触发） */
export function reopenWizard(): void {
  publish({
    stage: 'wizard',
    wizardStep: 'preferences',
    completedMaxIndex: hasServerSettings() ? 1 : 0,
  })
}

/** 启动或重播主界面 4 步悬浮提示 */
export function startFeatureTour(fromIndex = 0): void {
  const safeIndex = Math.max(0, Math.min(fromIndex, TOUR_PAGE_KEYS.length - 1))
  navigateAppPage(TOUR_PAGE_KEYS[safeIndex])
  publish({ stage: 'tour', tourIndex: safeIndex })
}

export function setFeatureTourStep(nextIndex: number): void {
  const safeIndex = Math.max(0, Math.min(nextIndex, TOUR_PAGE_KEYS.length - 1))
  navigateAppPage(TOUR_PAGE_KEYS[safeIndex])
  publish({ tourIndex: safeIndex })
}

export function closeFeatureTour(): void {
  writePersisted({ wizardDone: true, tourDone: true, pendingTour: false })
  publish({ stage: 'none' })
}

// 若重启后带着 pendingTour 进入主界面，等 app.js 就绪后自动切到第一站「账号」页
if (snapshot.stage === 'tour') {
  const syncFirstTourPage = () => navigateAppPage(TOUR_PAGE_KEYS[snapshot.tourIndex] || 'accounts')
  if (document.readyState === 'complete' || document.readyState === 'interactive') {
    window.setTimeout(syncFirstTourPage, 0)
  } else {
    window.addEventListener('wb:app-ready', syncFirstTourPage, { once: true })
  }
}
