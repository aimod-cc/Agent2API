import * as React from 'react'

type CaptchaFrameMessage = {
  nonce?: unknown
  type?: unknown
  value?: unknown
}

export function useCaptchaPopupSession({
  onChange,
  parseResult,
  onBusyChange,
  onDismiss,
}: {
  onChange: (value: unknown) => void
  parseResult?: (value: unknown) => unknown
  onBusyChange?: (busy: boolean) => void
  onDismiss?: () => void
}) {
  const frame = React.useRef<HTMLIFrameElement>(null)
  const callbacks = React.useRef({ onChange, parseResult, onBusyChange, onDismiss })
  callbacks.current = { onChange, parseResult, onBusyChange, onDismiss }
  const nonce = React.useId()
  const [open, setOpen] = React.useState(false)
  const [ready, setReady] = React.useState(false)
  const [verified, setVerified] = React.useState(false)
  const [failed, setFailed] = React.useState(false)
  const [attempt, setAttempt] = React.useState(0)

  React.useEffect(() => {
    callbacks.current.onBusyChange?.(open)
  }, [open])

  React.useEffect(() => () => {
    callbacks.current.onBusyChange?.(false)
    callbacks.current.onChange(null)
  }, [])

  React.useEffect(() => {
    if (!open) return
    const closeWith = ({
      nextVerified,
      nextFailed,
      nextValue,
    }: {
      nextVerified: boolean
      nextFailed: boolean
      nextValue: unknown
    }) => {
      setOpen(false)
      setReady(false)
      setVerified(nextVerified)
      setFailed(nextFailed)
      callbacks.current.onChange(nextValue)
    }

    const receive = (event: MessageEvent<CaptchaFrameMessage>) => {
      if (event.source !== frame.current?.contentWindow || event.origin !== 'null' || event.data?.nonce !== nonce) return
      const kind = event.data.type
      if (kind === 'ready') {
        setReady(true)
        frame.current?.contentWindow?.postMessage({ nonce, type: 'start' }, '*')
        return
      }
      if (kind === 'verified') {
        const parsed = callbacks.current.parseResult
          ? callbacks.current.parseResult(event.data.value)
          : event.data.value
        if (!parsed) {
          closeWith({ nextVerified: false, nextFailed: true, nextValue: null })
          return
        }
        closeWith({ nextVerified: true, nextFailed: false, nextValue: parsed })
        return
      }
      if (kind === 'close' || kind === 'reset' || kind === 'error') {
        closeWith({ nextVerified: false, nextFailed: kind === 'error', nextValue: null })
        if (kind === 'close') callbacks.current.onDismiss?.()
      }
    }

    const timeout = window.setTimeout(() => {
      closeWith({ nextVerified: false, nextFailed: true, nextValue: null })
    }, 180000)

    window.addEventListener('message', receive)
    return () => {
      window.clearTimeout(timeout)
      window.removeEventListener('message', receive)
    }
  }, [nonce, open])

  const start = React.useCallback(() => {
    callbacks.current.onChange(null)
    setVerified(false)
    setFailed(false)
    setReady(false)
    setAttempt(value => value + 1)
    setOpen(true)
  }, [])

  const dismiss = React.useCallback(() => {
    setOpen(false)
    setReady(false)
    setVerified(false)
    callbacks.current.onChange(null)
  }, [])

  return {
    frame,
    nonce,
    open,
    ready,
    verified,
    failed,
    attempt,
    start,
    dismiss,
  }
}

function randomChannelHex(): string {
  const bytes = new Uint8Array(16)
  crypto.getRandomValues(bytes)
  return Array.from(bytes, byte => byte.toString(16).padStart(2, '0')).join('')
}

export function useHostedCaptchaPopupSession({
  engine,
  config,
  frameUrl,
  parseResult,
  onChange,
  onBusyChange,
  onDismiss,
}: {
  engine: string
  config: Record<string, unknown>
  frameUrl: string
  parseResult?: (value: unknown) => unknown
  onChange: (value: unknown) => void
  onBusyChange?: (busy: boolean) => void
  onDismiss?: () => void
}) {
  const frame = React.useRef<HTMLIFrameElement>(null)
  const callbacks = React.useRef({ config, parseResult, onChange, onBusyChange, onDismiss })
  callbacks.current = { config, parseResult, onChange, onBusyChange, onDismiss }
  const portRef = React.useRef<MessagePort | null>(null)
  const channelRef = React.useRef('')
  const targetOriginRef = React.useRef('')
  const connectedRef = React.useRef(false)
  const [open, setOpen] = React.useState(false)
  const [ready, setReady] = React.useState(false)
  const [verified, setVerified] = React.useState(false)
  const [failed, setFailed] = React.useState(false)
  const [errorCode, setErrorCode] = React.useState('')
  const [attempt, setAttempt] = React.useState(0)
  const [src, setSrc] = React.useState('')

  React.useEffect(() => {
    callbacks.current.onBusyChange?.(open)
  }, [open])

  React.useEffect(() => () => {
    portRef.current?.close()
    portRef.current = null
    callbacks.current.onBusyChange?.(false)
    callbacks.current.onChange(null)
  }, [])

  React.useEffect(() => {
    if (!open) return
    const closeWith = ({
      nextVerified,
      nextFailed,
      nextCode,
      nextValue,
    }: {
      nextVerified: boolean
      nextFailed: boolean
      nextCode: string
      nextValue: unknown
    }) => {
      portRef.current?.close()
      portRef.current = null
      connectedRef.current = false
      setOpen(false)
      setReady(false)
      setVerified(nextVerified)
      setFailed(nextFailed)
      setErrorCode(nextCode)
      callbacks.current.onChange(nextValue)
    }

    const timeout = window.setTimeout(() => {
      closeWith({ nextVerified: false, nextFailed: true, nextCode: 'timeout', nextValue: null })
    }, 180000)

    return () => {
      window.clearTimeout(timeout)
      portRef.current?.close()
      portRef.current = null
      connectedRef.current = false
    }
  }, [open, attempt])

  const start = React.useCallback(() => {
    portRef.current?.close()
    portRef.current = null
    connectedRef.current = false
    const channel = randomChannelHex()
    channelRef.current = channel
    const endpoint = new URL(frameUrl, window.location.href)
    endpoint.searchParams.set('channel', channel)
    targetOriginRef.current = endpoint.origin
    setSrc(endpoint.href)
    callbacks.current.onChange(null)
    setVerified(false)
    setFailed(false)
    setErrorCode('')
    setReady(false)
    setAttempt(value => value + 1)
    setOpen(true)
  }, [frameUrl])

  const dismiss = React.useCallback(() => {
    portRef.current?.close()
    portRef.current = null
    connectedRef.current = false
    setOpen(false)
    setReady(false)
    setVerified(false)
    setErrorCode('')
    callbacks.current.onChange(null)
  }, [])

  const onFrameLoad = React.useCallback(() => {
    if (!open || connectedRef.current || !frame.current?.contentWindow) return
    connectedRef.current = true
    const mc = new MessageChannel()
    portRef.current = mc.port1
    mc.port1.onmessage = event => {
      const data = event.data as { type?: unknown; value?: unknown } | null
      if (!data || typeof data !== 'object') return
      const kind = data.type
      if (kind === 'ready') {
        setReady(true)
        return
      }
      if (kind === 'verified') {
        const parsed = callbacks.current.parseResult
          ? callbacks.current.parseResult(data.value)
          : data.value
        if (!parsed) {
          mc.port1.close()
          portRef.current = null
          setOpen(false)
          setReady(false)
          setVerified(false)
          setFailed(true)
          setErrorCode('invalid')
          callbacks.current.onChange(null)
          return
        }
        mc.port1.close()
        portRef.current = null
        setOpen(false)
        setReady(false)
        setVerified(true)
        setFailed(false)
        setErrorCode('')
        callbacks.current.onChange(parsed)
        return
      }
      if (kind === 'close' || kind === 'error') {
        mc.port1.close()
        portRef.current = null
        setOpen(false)
        setReady(false)
        setVerified(false)
        setFailed(kind === 'error')
        const rawCode = kind === 'error' && data.value && typeof data.value === 'object'
          ? String((data.value as { code?: unknown }).code || '')
          : ''
        setErrorCode(rawCode)
        callbacks.current.onChange(null)
        if (kind === 'close') callbacks.current.onDismiss?.()
      }
    }
    const language = document.documentElement.lang || 'zh-Hans'
    const theme = document.documentElement.dataset.theme || 'auto'
    frame.current.contentWindow.postMessage(
      {
        type: 'agent2api-plugin-captcha-connect',
        channel: channelRef.current,
        engine,
        config: callbacks.current.config,
        language,
        theme,
      },
      targetOriginRef.current || '*',
      [mc.port2],
    )
  }, [engine, open])

  const onFrameError = React.useCallback(() => {
    portRef.current?.close()
    portRef.current = null
    connectedRef.current = false
    setOpen(false)
    setReady(false)
    setVerified(false)
    setFailed(true)
    setErrorCode('load')
    callbacks.current.onChange(null)
  }, [])

  return {
    frame,
    src,
    open,
    ready,
    verified,
    failed,
    errorCode,
    attempt,
    start,
    dismiss,
    onFrameLoad,
    onFrameError,
  }
}
