import * as React from 'react'
import {
  Card,
  CardContent,
  SegmentedControl,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  cn,
} from '@ui'
import { t } from '../i18n'
import {
  THEME_EVENT,
  THEME_MODES,
  ZOOM_EVENT,
  ZOOM_PERCENTS,
  readThemeMode,
  readZoomPercent,
  shared,
  type ThemeMode,
} from '../islands/settings-model'
import { setWizardStep } from './onboarding-state'

function CheckMark() {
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

const LOCALE_NAME_GETTERS: Record<string, () => string> = {
  'zh-Hans': () => t('简体中文'),
  'zh-Hant': () => t('繁体中文'),
  en: () => t('英语'),
  ja: () => t('日语'),
  ko: () => t('韩语'),
  'pt-BR': () => t('巴西葡萄牙语'),
}

export function OnboardingPreferencesStep() {
  const [theme, setTheme] = React.useState<ThemeMode>(readThemeMode)
  const [zoom, setZoom] = React.useState<number>(readZoomPercent)
  const isWeb = shared().workbuddyDesktop?.platform === 'web'

  const i18nApi = window.wbI18n
  const rawLocale = i18nApi?.rawLocale?.() ?? 'auto'
  const resolvedLocale = i18nApi?.locale?.() ?? 'zh-Hans'
  const locales = i18nApi?.LOCALES ?? []
  const resolvedLocaleLabel = locales.find(item => item.code === resolvedLocale)?.label ?? resolvedLocale

  React.useEffect(() => {
    const onTheme = (event: Event) => setTheme(String((event as CustomEvent).detail || 'system') as ThemeMode)
    const onZoom = (event: Event) => setZoom(Number((event as CustomEvent).detail) || 100)
    window.addEventListener(THEME_EVENT, onTheme)
    window.addEventListener(ZOOM_EVENT, onZoom)
    return () => {
      window.removeEventListener(THEME_EVENT, onTheme)
      window.removeEventListener(ZOOM_EVENT, onZoom)
    }
  }, [])

  function handleSelectLocale(code: string) {
    if (code === rawLocale) return
    setWizardStep('preferences')
    i18nApi?.setLocale(code)
  }

  function handleThemeChange(next: ThemeMode) {
    setTheme(next)
    const apply = shared().wbApp?.applyTheme
    if (apply) {
      apply(next)
      return
    }
    document.documentElement.dataset.theme = next
    try {
      localStorage.setItem('workbuddy-desktop-theme', next)
    } catch {
      /* ignore */
    }
  }

  function handleZoomChange(nextRaw: string | null) {
    if (!nextRaw) return
    const next = Number(nextRaw)
    if (!Number.isFinite(next)) return
    setZoom(next)
    shared().wbApp?.applyZoom?.(next)
  }

  const zoomLabel = zoom === 100 ? t('100%（默认）') : `${zoom}%`

  return (
    <div className='flex flex-col gap-4'>
      <div>
        <div className='mb-2 text-[12.5px] font-medium text-subtle'>{t('界面语言')}</div>
        <div className='grid grid-cols-2 gap-2.5 sm:grid-cols-3' role='radiogroup' aria-label={t('界面语言')}>
          <button
            type='button'
            role='radio'
            aria-checked={rawLocale === 'auto'}
            onClick={() => handleSelectLocale('auto')}
            className={cn(
              'ob-choice-card flex-row items-center justify-between gap-2 px-3 py-2.5 text-left',
              rawLocale === 'auto' && 'is-selected',
            )}
          >
            <div className='min-w-0'>
              <div className='truncate text-[13px] font-medium text-foreground'>{t('跟随系统')}</div>
              <div className='truncate text-[11.5px] text-muted-foreground'>{resolvedLocaleLabel}</div>
            </div>
            <span className={cn('ob-radio-dot', rawLocale === 'auto' && 'is-checked')}>
              {rawLocale === 'auto' && <CheckMark />}
            </span>
          </button>

          {locales.map(item => {
            const selected = rawLocale === item.code
            const localizedName = LOCALE_NAME_GETTERS[item.code]?.() ?? item.label
            const subtitle = localizedName !== item.label ? localizedName : ''
            return (
              <button
                key={item.code}
                type='button'
                role='radio'
                aria-checked={selected}
                onClick={() => handleSelectLocale(item.code)}
                className={cn(
                  'ob-choice-card flex-row items-center justify-between gap-2 px-3 py-2.5 text-left',
                  selected && 'is-selected',
                )}
              >
                <div className='min-w-0'>
                  <div className='truncate text-[13px] font-medium text-foreground'>{item.label}</div>
                  {subtitle ? (
                    <div className='truncate text-[11.5px] text-muted-foreground'>{subtitle}</div>
                  ) : null}
                </div>
                <span className={cn('ob-radio-dot', selected && 'is-checked')}>
                  {selected && <CheckMark />}
                </span>
              </button>
            )
          })}
        </div>
      </div>

      <Card>
        <CardContent className='divide-y divide-hairline p-0'>
          <div className='flex flex-wrap items-center justify-between gap-3 px-4 py-3.5'>
            <div className='text-[13px] font-medium text-foreground'>{t('显示模式')}</div>
            <SegmentedControl<ThemeMode>
              aria-label={t('显示模式')}
              options={THEME_MODES}
              value={theme}
              onValueChange={handleThemeChange}
            />
          </div>

          {!isWeb ? (
            <div className='flex flex-wrap items-center justify-between gap-3 px-4 py-3.5'>
              <div>
                <div className='text-[13px] font-medium text-foreground'>{t('界面缩放')}</div>
                <div className='text-[12px] text-muted-foreground'>
                  {t('按比例整体放大或缩小文字与控件')}
                </div>
              </div>
              <Select value={String(zoom)} onValueChange={handleZoomChange}>
                <SelectTrigger className='w-[144px]' aria-label={t('界面缩放比例')}>
                  <SelectValue>{zoomLabel}</SelectValue>
                </SelectTrigger>
                <SelectContent>
                  {ZOOM_PERCENTS.map(percent => (
                    <SelectItem key={percent} value={String(percent)}>
                      {percent === 100 ? t('100%（默认）') : `${percent}%`}
                    </SelectItem>
                  ))}
                </SelectContent>
              </Select>
            </div>
          ) : null}
        </CardContent>
      </Card>
    </div>
  )
}
