import * as React from 'react'
import {
  Alert,
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogTitle,
} from '@ui'
import { t } from './i18n'

type IslandErrorBoundaryProps = {
  mode?: 'page' | 'inline' | 'dialog'
  scope: string
  title?: string
  onDismiss?: () => void
  children: React.ReactNode
}

type IslandErrorBoundaryState = {
  error: Error | null
  attempt: number
}

/**
 * 通用页面与弹窗错误边界：正常渲染时不引入额外 DOM 节点，异常时保留外层壳与操作入口，
 * 避免单个弹窗或子区块渲染报错把整个页面卸载成不可恢复的空白页。
 */
export class IslandErrorBoundary extends React.Component<
  IslandErrorBoundaryProps,
  IslandErrorBoundaryState
> {
  state: IslandErrorBoundaryState = { error: null, attempt: 0 }

  static getDerivedStateFromError(error: Error): Partial<IslandErrorBoundaryState> {
    return { error }
  }

  componentDidCatch(error: Error, info: React.ErrorInfo): void {
    console.error(`[${this.props.scope}] render error`, error, info)
  }

  private handleRetry = (): void => {
    this.setState(prev => ({ error: null, attempt: prev.attempt + 1 }))
  }

  render(): React.ReactNode {
    if (!this.state.error) {
      return <React.Fragment key={this.state.attempt}>{this.props.children}</React.Fragment>
    }

    const { mode = 'inline', title, onDismiss } = this.props

    if (mode === 'dialog') {
      return (
        <Dialog open onOpenChange={open => { if (!open) onDismiss?.() }}>
          <DialogContent className='max-w-md'>
            {title ? (
              <DialogHeader>
                <DialogTitle>{title}</DialogTitle>
              </DialogHeader>
            ) : null}
            <DialogBody>
              <Alert variant='destructive'>{t('界面渲染异常，请重试或关闭后重新打开。')}</Alert>
            </DialogBody>
            <DialogFooter>
              <Button type='button' variant='outline' size='sm' onClick={this.handleRetry}>
                {t('重试')}
              </Button>
              {onDismiss ? (
                <Button type='button' variant='ghost' size='sm' onClick={onDismiss}>
                  {t('关闭')}
                </Button>
              ) : null}
            </DialogFooter>
          </DialogContent>
        </Dialog>
      )
    }

    const notice = (
      <div className={mode === 'page' ? 'p-6' : undefined}>
        <Alert variant='destructive' className='flex flex-wrap items-center justify-between gap-3'>
          <div className='min-w-0 flex-1 text-[12.5px]'>
            {t('界面渲染异常，请重试或关闭后重新打开。')}
          </div>
          <div className='flex shrink-0 items-center gap-1.5'>
            <Button type='button' variant='outline' size='sm' onClick={this.handleRetry}>
              {t('重试')}
            </Button>
            {onDismiss ? (
              <Button type='button' variant='ghost' size='sm' onClick={onDismiss}>
                {t('关闭')}
              </Button>
            ) : null}
          </div>
        </Alert>
      </div>
    )

    return notice
  }
}
