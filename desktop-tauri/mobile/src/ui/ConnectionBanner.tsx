import { t } from '../core/i18n'
import {
  dismissMobileConnectionBanner,
  probeMobileBackend,
  useMobileConnection,
} from '../core/network'
import { useStore } from '../core/store'
import { GlyphIcon } from './icons'

export function ConnectionBanner() {
  const { packaged, server } = useStore()
  const conn = useMobileConnection()

  if ((packaged && !server) || !conn.visible || conn.dismissed) {
    return null
  }

  return (
    <div className='fc-conn-banner-wrap' role='status' aria-live='polite'>
      <div className='fc-conn-banner' title={conn.reason || undefined}>
        <span className='fc-conn-spinner' aria-hidden='true' />
        <span className='fc-conn-text'>{t('未连接上服务器，正在等待连接…')}</span>
        <div className='fc-conn-actions'>
          <button
            type='button'
            className='fc-conn-retry'
            disabled={conn.probing}
            onClick={() => void probeMobileBackend()}
          >
            {t('重试')}
          </button>
          <button
            type='button'
            className='fc-conn-close'
            aria-label={t('关闭')}
            title={t('关闭')}
            onClick={dismissMobileConnectionBanner}
          >
            <GlyphIcon name='close' size={14} />
          </button>
        </div>
      </div>
    </div>
  )
}
