import * as React from 'react'
import { Alert, Button, Dialog, DialogBody, DialogContent, DialogHeader, DialogTitle, Spinner } from '@ui'
import { requestDirect } from './assistant-api'
import { t } from '../i18n'

export type TestModelImage = {
  id: string
  url?: string
  mime?: string
  width?: number
  height?: number
  revised_prompt?: string
}

const MAX_CACHE = 24
const imageBlobCache = new Map<string, Promise<Blob>>()

function loadTestImageBlob(image: TestModelImage, signal?: AbortSignal): Promise<Blob> {
  const path = image.url && image.url.startsWith('/api/')
    ? image.url
    : `/api/models/test/images/${encodeURIComponent(image.id)}`
  const existing = imageBlobCache.get(image.id)
  const pending = existing || requestDirect(path, { method: 'GET' })
    .then(response => {
      if (!response.ok) throw new Error(`HTTP ${response.status}`)
      return response.blob()
    })
    .catch(error => {
      if (imageBlobCache.get(image.id) === pending) imageBlobCache.delete(image.id)
      throw error
    })

  imageBlobCache.delete(image.id)
  imageBlobCache.set(image.id, pending)
  while (imageBlobCache.size > MAX_CACHE) {
    const oldest = imageBlobCache.keys().next().value
    if (oldest !== undefined) imageBlobCache.delete(oldest)
    else break
  }

  if (!signal) return pending
  if (signal.aborted) return Promise.reject(new DOMException('Aborted', 'AbortError'))
  return new Promise<Blob>((resolve, reject) => {
    const onAbort = () => reject(new DOMException('Aborted', 'AbortError'))
    signal.addEventListener('abort', onAbort, { once: true })
    pending.then(
      blob => { signal.removeEventListener('abort', onAbort); resolve(blob) },
      error => { signal.removeEventListener('abort', onAbort); reject(error) },
    )
  })
}

async function saveTestImage(image: TestModelImage, blob: Blob): Promise<void> {
  const bridge = (window as unknown as {
    workbuddyDesktop?: { saveModelTestImage?: (id: string) => Promise<unknown> }
  }).workbuddyDesktop
  if (bridge?.saveModelTestImage) {
    await bridge.saveModelTestImage(image.id)
    return
  }
  const ext = image.mime === 'image/jpeg' ? 'jpg' : image.mime === 'image/webp' ? 'webp' : 'png'
  const url = URL.createObjectURL(blob)
  const link = document.createElement('a')
  link.href = url
  link.download = `model-test-${image.id.slice(0, 8)}.${ext}`
  document.body.append(link)
  link.click()
  link.remove()
  setTimeout(() => URL.revokeObjectURL(url), 60_000)
}

function formatMime(mime?: string): string {
  if (mime === 'image/jpeg') return 'JPEG'
  if (mime === 'image/webp') return 'WebP'
  return 'PNG'
}

const SingleImageCard = React.memo(function SingleImageCard({ image }: { image: TestModelImage }) {
  const [url, setUrl] = React.useState('')
  const [blob, setBlob] = React.useState<Blob | null>(null)
  const [error, setError] = React.useState('')
  const [saving, setSaving] = React.useState(false)
  const [open, setOpen] = React.useState(false)

  React.useEffect(() => {
    const controller = new AbortController()
    let objectUrl = ''
    setUrl('')
    setBlob(null)
    setError('')
    void loadTestImageBlob(image, controller.signal)
      .then(data => {
        if (controller.signal.aborted) return
        objectUrl = URL.createObjectURL(data)
        setUrl(objectUrl)
        setBlob(data)
      })
      .catch(failure => {
        if (!controller.signal.aborted) {
          setError(failure instanceof Error ? failure.message : String(failure))
        }
      })
    return () => {
      controller.abort()
      if (objectUrl) URL.revokeObjectURL(objectUrl)
    }
  }, [image.id, image.url])

  async function handleSave(): Promise<void> {
    if (!blob || saving) return
    setSaving(true)
    try {
      setError('')
      await saveTestImage(image, blob)
    } catch (failure) {
      setError(t('保存图片失败：{message}', { message: failure instanceof Error ? failure.message : String(failure) }))
    } finally {
      setSaving(false)
    }
  }

  const dims = image.width && image.height ? `${image.width} × ${image.height} · ${formatMime(image.mime)}` : formatMime(image.mime)

  return (
    <figure className='m-0 flex flex-col gap-2 rounded-sm border border-border bg-surface p-2'>
      {error ? (
        <Alert variant='destructive'>{error}</Alert>
      ) : url ? (
        <button
          type='button'
          className='flex w-full cursor-zoom-in items-center justify-center overflow-hidden rounded-sm border-0 bg-surface-inset p-0'
          aria-label={t('查看大图')}
          onClick={() => setOpen(true)}
        >
          <img
            src={url}
            alt={t('测试生成的图片')}
            decoding='async'
            className='block max-h-[280px] w-full object-contain'
          />
        </button>
      ) : (
        <div className='flex h-[160px] items-center justify-center rounded-sm bg-surface-inset'>
          <Spinner aria-label={t('正在加载图片…')} />
        </div>
      )}

      <figcaption className='flex flex-wrap items-center gap-2 text-[11.5px] text-subtle'>
        <span className='font-mono'>{dims}</span>
        {url ? (
          <div className='ml-auto flex items-center gap-1'>
            <Button type='button' variant='ghost' size='2xs' onClick={() => setOpen(true)}>
              {t('查看大图')}
            </Button>
            <Button type='button' variant='ghost' size='2xs' disabled={saving} onClick={() => { void handleSave() }}>
              {saving ? t('保存中…') : t('下载图片')}
            </Button>
          </div>
        ) : null}
      </figcaption>

      {image.revised_prompt ? (
        <p className='m-0 rounded-sm bg-surface-inset px-2.5 py-1.5 text-[11.5px] leading-[1.6] text-subtle'>
          <span className='font-medium text-foreground'>{t('改写提示词：')}</span>
          {image.revised_prompt}
        </p>
      ) : null}

      <Dialog open={open} onOpenChange={setOpen}>
        <DialogContent className='w-[min(860px,calc(100vw-48px))]'>
          <DialogHeader>
            <DialogTitle>{t('图片预览')} <span className='ml-2 font-mono text-xs font-normal text-subtle'>{dims}</span></DialogTitle>
          </DialogHeader>
          <DialogBody className='flex items-center justify-center'>
            {url ? (
              <img
                src={url}
                alt={t('测试生成的图片')}
                decoding='async'
                className='max-h-[75vh] max-w-full rounded-sm object-contain'
              />
            ) : null}
          </DialogBody>
        </DialogContent>
      </Dialog>
    </figure>
  )
})

export const ModelTestImageResult = React.memo(function ModelTestImageResult({
  images,
}: {
  images: TestModelImage[]
}) {
  return (
    <div className='grid grid-cols-1 gap-2.5 sm:grid-cols-[repeat(auto-fit,minmax(220px,1fr))]'>
      {images.map(image => <SingleImageCard key={image.id} image={image} />)}
    </div>
  )
})
