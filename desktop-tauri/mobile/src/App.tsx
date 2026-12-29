import { useEffect, useState } from 'react'
import { serverIdentity } from './core/servers'
import { store, useStore, type TabId } from './core/store'
import { ConnectionBanner } from './ui/ConnectionBanner'
import { NavigationDock, ToastHost } from './ui/components'
import { AccountDetailSheet } from './views/AccountSheets'
import { AddAccountSheet } from './views/CheckinAndAddSheets'
import { AccountsView } from './views/AccountsView'
import { AuthGateView, ServerSetupView } from './views/AuthView'
import { ChatView } from './views/ChatView'
import { CheckinView } from './views/CheckinView'
import { DashboardView } from './views/DashboardView'
import { KeyEditorSheet, ModelMappingSheet, ModelTestSheet } from './views/ForwardingSheets'
import { MobileBatchFingerprintSheet } from './views/MobileBatchFingerprintSheet'
import { KeysView } from './views/KeysView'
import { ModelsView } from './views/ModelsView'
import { NavCustomizerSheet } from './views/NavCustomizerSheet'
import { RoutingView } from './views/RoutingView'
import { ScheduledView } from './views/ScheduledView'
import {
  ForwardingConfigSheet,
  LogsSheet,
  PasswordSheet,
  RequestsSheet,
  ServersSheet,
} from './views/SettingsSheets'
import { NotificationSheet } from './views/NotificationSheet'
import { OauthSheet } from './views/OauthSheet'
import { PluginUpdatesSheet } from './views/PluginUpdatesSheet'
import { PricingSheet } from './views/PricingSheet'
import { UsageScheduleSheet } from './views/UsageScheduleSheet'
import { SettingsView } from './views/SettingsView'
import { MobileClaimVerificationNotice } from './views/MobileClaimVerificationNotice'
import { MobileTaskCaptchaNotice } from './views/MobileTaskCaptchaNotice'

function ActiveSheetHost() {
  const { sheet } = useStore()
  if (!sheet) return null
  const close = () => store.closeSheet()

  switch (sheet.kind) {
    case 'servers':
      return <ServersSheet onClose={close} />
    case 'nav-customizer':
      return <NavCustomizerSheet onClose={close} />
    case 'add-account':
      return <AddAccountSheet defaultProvider={sheet.defaultProvider} onClose={close} />
    case 'account-detail':
      return (
        <AccountDetailSheet
          account={sheet.account}
          initialQuotaTab={sheet.initialQuotaTab}
          onClose={close}
        />
      )
    case 'model-test':
      return <ModelTestSheet model={sheet.model} initialMode={sheet.initialMode} onClose={close} />
    case 'model-batch-fingerprint':
      return <MobileBatchFingerprintSheet models={sheet.models} onClose={close} />
    case 'model-mappings':
      return <ModelMappingSheet onClose={close} />
    case 'key-editor':
      return <KeyEditorSheet item={sheet.item} onClose={close} />
    case 'requests':
      return <RequestsSheet onClose={close} />
    case 'logs':
      return <LogsSheet onClose={close} />
    case 'forwarding-config':
      return <ForwardingConfigSheet onClose={close} />
    case 'usage-schedule':
      return <UsageScheduleSheet onClose={close} />
    case 'password':
      return <PasswordSheet onClose={close} />
    case 'notifications':
      return <NotificationSheet onClose={close} />
    case 'oauth':
      return <OauthSheet onClose={close} />
    case 'plugin-updates':
      return <PluginUpdatesSheet onClose={close} />
    case 'pricing':
      return (
        <PricingSheet
          initialProvider={sheet.provider}
          initialModel={sheet.model}
          initialPricing={sheet.pricing}
          onClose={close}
        />
      )
    default:
      return null
  }
}

export function App() {
  const { tab, packaged, server, authLost } = useStore()
  const serverKey = serverIdentity()
  const [visitedTabs, setVisitedTabs] = useState<TabId[]>(() => [tab])

  useEffect(() => {
    setVisitedTabs([tab])
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [serverKey, authLost])

  useEffect(() => {
    setVisitedTabs(prev => (prev.includes(tab) ? prev : [...prev, tab]))
  }, [tab])

  useEffect(() => {
    if (server?.base) {
      void store.refresh(true)
    }
  }, [server?.base])

  useEffect(() => {
    const cap = (
      window as Window & {
        Capacitor?: {
          Plugins?: {
            App?: {
              addListener?: (
                eventName: string,
                cb: () => void,
              ) => Promise<{ remove: () => void }> | { remove: () => void }
            }
          }
        }
      }
    ).Capacitor

    const sub = cap?.Plugins?.App?.addListener?.('backButton', () => {
      const current = store.getState()
      if (current.sheet) {
        store.closeSheet()
      } else if (!current.navTabs.includes(current.tab)) {
        store.returnFromSubPage()
      } else if (current.tab !== 'dashboard') {
        store.setTab('dashboard')
      }
    })

    return () => {
      if (sub && typeof (sub as Promise<{ remove: () => void }>).then === 'function') {
        void (sub as Promise<{ remove: () => void }>).then(h => h.remove())
      }
    }
  }, [])

  if (packaged && !server) {
    return (
      <>
        <ServerSetupView />
        <ActiveSheetHost />
        <ToastHost />
      </>
    )
  }

  if (authLost) {
    return (
      <>
        <AuthGateView mode={authLost} />
        <ConnectionBanner />
        <ActiveSheetHost />
        <ToastHost />
      </>
    )
  }

  const renderTabPane = (id: TabId) => {
    const active = tab === id
    let content = null
    switch (id) {
      case 'dashboard':
        content = <DashboardView active={active} />
        break
      case 'checkin':
        content = <CheckinView active={active} />
        break
      case 'scheduled':
        content = <ScheduledView active={active} />
        break
      case 'accounts':
        content = <AccountsView active={active} />
        break
      case 'models':
        content = <ModelsView active={active} />
        break
      case 'routing':
        content = <RoutingView active={active} />
        break
      case 'keys':
        content = <KeysView active={active} />
        break
      case 'chat':
        content = <ChatView active={active} />
        break
      case 'settings':
        content = <SettingsView active={active} />
        break
    }
    return (
      <div
        key={`${serverKey}:${id}`}
        className={`fc-tab-pane ${active ? 'is-active' : ''}`}
        aria-hidden={!active}
      >
        {content}
      </div>
    )
  }

  const mountedTabs = visitedTabs.includes(tab) ? visitedTabs : [...visitedTabs, tab]

  return (
    <>
      {mountedTabs.map(renderTabPane)}
      <ConnectionBanner />
      <MobileClaimVerificationNotice />
      <MobileTaskCaptchaNotice />
      <NavigationDock />
      <ActiveSheetHost />
      <ToastHost />
    </>
  )
}
