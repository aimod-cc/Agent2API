import * as React from 'react'
import {
  Button,
  Card,
  CardContent,
  CardHeader,
  NavItem,
  NavList,
  Sidebar,
  SidebarContent,
  SidebarFooter,
  SidebarGroupLabel,
  SidebarHeader,
  Spinner,
  cn,
} from '@ui'
import { BrandLogo } from '../../../ui-shared/brand-logo'
import { useDesktopBranding } from '../branding'
import { t } from '../i18n'
import { hasServerSettings } from '../islands/desktop-connection'
import { OnboardingPreferencesStep } from './onboarding-preferences-step'
import { OnboardingServerStep, type ServerStepHandle } from './onboarding-server-step'
import {
  completeWizard,
  reopenWizard,
  setWizardStep,
  startFeatureTour,
  useOnboarding,
  type WizardStepId,
} from './onboarding-state'

function StepCheck() {
  return (
    <svg
      width='11'
      height='11'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='2.2'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M20 6 9 17l-5-5' />
    </svg>
  )
}

function ArrowRight() {
  return (
    <svg
      width='14'
      height='14'
      viewBox='0 0 24 24'
      fill='none'
      stroke='currentColor'
      strokeWidth='1.85'
      strokeLinecap='round'
      strokeLinejoin='round'
      aria-hidden='true'
    >
      <path d='M5 12h14' />
      <path d='m13 6 6 6-6 6' />
    </svg>
  )
}

export function OnboardingWizard() {
  const onboarding = useOnboarding()
  const branding = useDesktopBranding()
  const serverRef = React.useRef<ServerStepHandle | null>(null)
  const [serverBusy, setServerBusy] = React.useState(false)

  if (onboarding.stage !== 'wizard') return null

  const canConfigServer = hasServerSettings()
  const steps: Array<{ id: WizardStepId; label: string }> = canConfigServer
    ? [
        { id: 'preferences', label: t('语言与外观') },
        { id: 'server', label: t('服务器连接') },
      ]
    : [{ id: 'preferences', label: t('语言与外观') }]

  const activeStep: WizardStepId =
    canConfigServer && onboarding.wizardStep === 'server' ? 'server' : 'preferences'
  const stepIndex = steps.findIndex(s => s.id === activeStep)
  const isLastStep = stepIndex >= steps.length - 1

  const title =
    activeStep === 'server' ? t('选择网关运行方式') : t('选择语言与界面外观')
  const subtitle =
    activeStep === 'server'
      ? t('可直接使用本机内置服务，也可作为客户端连接已部署的远端服务器')
      : t('进入软件后仍可在「设置 → 显示」中随时调整')

  async function handlePrimaryAction() {
    if (!isLastStep) {
      setWizardStep('server')
      return
    }
    if (activeStep === 'server' && serverRef.current) {
      await serverRef.current.submit()
      return
    }
    completeWizard({ startTourNow: true })
  }

  return (
    <div className='ob-wizard-layer' role='dialog' aria-modal='true' aria-label={t('初始设置')}>
      <Sidebar className='sidebar'>
        <SidebarHeader className='brand'>
          <div className='brand-logo'>
            <BrandLogo branding={branding} size={32} />
          </div>
          <div className='brand-text min-w-0'>
            <h1 className='truncate' title={branding.displayName}>
              {branding.displayName}
            </h1>
          </div>
        </SidebarHeader>

        <NavList render={<SidebarContent />} className='nav pt-1' aria-label={t('初始设置')}>
          <SidebarGroupLabel className='nav-group-label'>{t('初始设置')}</SidebarGroupLabel>
          {steps.map((step, index) => {
            const active = index === stepIndex
            const done = index < stepIndex || (index <= onboarding.completedMaxIndex && !active)
            const locked = index > Math.max(onboarding.completedMaxIndex, stepIndex)
            return (
              <NavItem
                key={step.id}
                active={active}
                className={cn('nav-item', active && 'active', locked && 'opacity-55')}
                icon={
                  <span
                    className={cn(
                      'ob-step-num',
                      active && 'is-active',
                      done && !active && 'is-done',
                    )}
                  >
                    {done && !active ? <StepCheck /> : index + 1}
                  </span>
                }
                onClick={() => {
                  if (!locked && !serverBusy) setWizardStep(step.id)
                }}
              >
                <span className='label truncate'>{step.label}</span>
              </NavItem>
            )
          })}
        </NavList>

        <SidebarFooter className='sidebar-foot'>
          <Button
            variant='ghost'
            size='sm'
            disabled={serverBusy}
            className='w-full justify-center text-muted-foreground'
            onClick={() => completeWizard({ startTourNow: false })}
          >
            {t('跳过并直接进入')}
          </Button>
        </SidebarFooter>
      </Sidebar>

      <main className='flex min-h-0 flex-col overflow-hidden bg-background'>
        <div className='flex-1 overflow-y-auto px-6 py-7'>
          <div className='mx-auto flex w-full max-w-[680px] flex-col gap-5'>
            <div>
              <h2 className='m-0 text-[20px] font-semibold tracking-tight text-foreground'>
                {title}
              </h2>
              <p className='mt-1 mb-0 text-[12.5px] text-muted-foreground'>{subtitle}</p>
            </div>

            {activeStep === 'preferences' ? (
              <OnboardingPreferencesStep />
            ) : (
              <OnboardingServerStep ref={serverRef} onBusyChange={setServerBusy} />
            )}
          </div>
        </div>

        <footer className='shrink-0 border-t border-border bg-surface/70 px-6 py-3.5'>
          <div className='mx-auto flex w-full max-w-[680px] items-center justify-between gap-3'>
            <div>
              {stepIndex > 0 ? (
                <Button
                  variant='outline'
                  disabled={serverBusy}
                  onClick={() => setWizardStep('preferences')}
                >
                  {t('上一步')}
                </Button>
              ) : steps.length > 1 ? (
                <span className='font-mono text-[12px] text-muted-foreground tabular-nums'>
                  {stepIndex + 1} / {steps.length}
                </span>
              ) : null}
            </div>

            <Button size='lg' disabled={serverBusy} onClick={() => void handlePrimaryAction()}>
              {serverBusy ? <Spinner className='size-3.5' /> : null}
              {isLastStep ? t('完成并进入') : t('下一步')}
              {!serverBusy ? <ArrowRight /> : null}
            </Button>
          </div>
        </footer>
      </main>
    </div>
  )
}

/** 设置 → 通用中的重开入口卡片 */
export function OnboardingSettingsCard() {
  return (
    <Card render={<section />} className='panel'>
      <CardHeader className='panel-head'>
        <h2>{t('新手引导')}</h2>
      </CardHeader>
      <CardContent className='panel-body'>
        <div className='flex flex-col gap-3'>
          <div className='flex flex-wrap items-center justify-between gap-3'>
            <div className='min-w-0'>
              <div className='text-[13px] font-medium text-foreground'>{t('界面功能导览')}</div>
              <div className='text-[12px] text-muted-foreground'>
                {t('在主界面逐步高亮介绍添加账号、创建网关 Key 与客户端接管的位置')}
              </div>
            </div>
            <Button variant='outline' onClick={() => startFeatureTour(0)}>
              {t('重新播放导览')}
            </Button>
          </div>

          <div className='flex flex-wrap items-center justify-between gap-3 border-t border-hairline pt-3'>
            <div className='min-w-0'>
              <div className='text-[13px] font-medium text-foreground'>{t('初始设置向导')}</div>
              <div className='text-[12px] text-muted-foreground'>
                {t('重新打开首次启动时的语言外观与服务器连接设置页')}
              </div>
            </div>
            <Button variant='outline' onClick={reopenWizard}>
              {t('重新打开向导')}
            </Button>
          </div>
        </div>
      </CardContent>
    </Card>
  )
}
