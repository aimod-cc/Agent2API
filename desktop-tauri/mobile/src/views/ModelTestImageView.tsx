import { useEffect, useRef, useState } from 'react'
import type { ModelTestImage } from '../core/api'
import { authHeaders, resolveUrl } from '../core/client'
import { store } from '../core/store'

export const DEFAULT_MOBILE_IMAGE_GENERATE_PROMPT = '一只坐在窗台晒太阳的橘猫'
export const DEFAULT_MOBILE_IMAGE_EDIT_PROMPT = '把画面改成温暖的日落色调'
const MAX_REF_IMAGES = 4

const SIZE_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: '', label: '自动' },
  { value: '1024x1024', label: '1024×1024' },
  { value: '1024x1536', label: '1024×1536' },
  { value: '1536x1024', label: '1536×1024' },
  { value: '512x512', label: '512×512' },
]

function createSampleImage(): string {
  const canvas = document.createElement('canvas')
  canvas.width = 512
  canvas.height = 512
  const ctx = canvas.getContext('2d')
  if (!ctx) return ''
  const sky = ctx.createLinearGradient(0, 0, 0, 320)
  sky.addColorStop(0, '#7cc4ff')
  sky.addColorStop(1, '#e6f4ff')
  ctx.fillStyle = sky
  ctx.fillRect(0, 0, 512, 512)
  ctx.fillStyle = '#ffd666'
  ctx.beginPath()
  ctx.arc(390, 110, 44, 0, Math.PI * 2)
  ctx.fill()
  ctx.fillStyle = '#8fd19e'
  ctx.beginPath()
  ctx.moveTo(0, 340)
  ctx.quadraticCurveTo(150, 250, 320, 330)
  ctx.quadraticCurveTo(430, 375, 512, 310)
  ctx.lineTo(512, 512)
  ctx.lineTo(0, 512)
  ctx.closePath()
  ctx.fill()
  ctx.fillStyle = '#5fb377'
  ctx.beginPath()
  ctx.moveTo(0, 390)
  ctx.quadraticCurveTo(220, 330, 512, 405)
  ctx.lineTo(512, 512)
  ctx.lineTo(0, 512)
  ctx.closePath()
  ctx.fill()
  ctx.fillStyle = '#8c5a3c'
  ctx.fillRect(138, 305, 18, 72)
  ctx.fillStyle = '#3b8c52'
  ctx.beginPath()
  ctx.arc(147, 290, 38, 0, Math.PI * 2)
  ctx.fill()
  return canvas.toDataURL('image/png')
}

function readDataUrl(file: File): Promise<string> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader()
    reader.onload = () => resolve(String(reader.result || ''))
    reader.onerror = () => reject(reader.error || new Error('读取图片失败'))
    reader.readAsDataURL(file)
  })
}

async function prepareRefImage(file: File): Promise<string> {
  const raw = await readDataUrl(file)
  const img = await new Promise<HTMLImageElement>((resolve, reject) => {
    const el = new Image()
    el.onload = () => resolve(el)
    el.onerror = () => reject(new Error('图片解码失败'))
    el.src = raw
  })
  const longest = Math.max(img.naturalWidth, img.naturalHeight)
  const scale = longest > 0 ? Math.min(1, 1600 / longest) : 1
  if (scale === 1 && raw.length <= 1_200_000) return raw
  const canvas = document.createElement('canvas')
  canvas.width = Math.max(1, Math.round(img.naturalWidth * scale))
  canvas.height = Math.max(1, Math.round(img.naturalHeight * scale))
  const ctx = canvas.getContext('2d')
  if (!ctx) return raw
  ctx.drawImage(img, 0, 0, canvas.width, canvas.height)
  const webp = canvas.toDataURL('image/webp', 0.86)
  return webp.length < raw.length ? webp : raw
}

export function ModelTestImageParams({
  editing,
  size,
  onSizeChange,
  images,
  onImagesChange,
}: {
  editing: boolean
  size: string
  onSizeChange: (next: string) => void
  images: string[]
  onImagesChange: (next: string[]) => void
}) {
  const inputRef = useRef<HTMLInputElement>(null)
  const [busy, setBusy] = useState(false)

  const handleFiles = async (files: FileList | null) => {
    if (!files || !files.length) return
    const remain = MAX_REF_IMAGES - images.length
    if (remain <= 0) {
      store.toast(`最多选择 ${MAX_REF_IMAGES} 张参考图`, 'danger')
      return
    }
    setBusy(true)
    try {
      const next = [...images]
      for (const file of Array.from(files).slice(0, remain)) {
        if (!/^image\/(png|jpeg|webp)$/i.test(file.type)) {
          store.toast('仅支持 PNG、JPEG、WebP 格式图片', 'danger')
          continue
        }
        next.push(await prepareRefImage(file))
      }
      onImagesChange(next)
    } catch (err) {
      store.toast(err instanceof Error ? err.message : '读取参考图失败', 'danger')
    } finally {
      setBusy(false)
      if (inputRef.current) inputRef.current.value = ''
    }
  }

  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
        <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
          输出尺寸
        </span>
        <div style={{ display: 'flex', flexWrap: 'wrap', gap: 6 }}>
          {SIZE_OPTIONS.map(opt => {
            const active = size === opt.value
            return (
              <button
                key={opt.value || '__auto__'}
                type='button'
                className={active ? 'fc-btn is-tonal is-sm is-pill' : 'fc-btn is-sm is-pill'}
                onClick={() => onSizeChange(opt.value)}
              >
                {opt.label}
              </button>
            )
          })}
        </div>
      </div>

      {editing ? (
        <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
              参考图（{images.length}/{MAX_REF_IMAGES}）
            </span>
            <input
              ref={inputRef}
              type='file'
              accept='image/png,image/jpeg,image/webp'
              multiple
              style={{ display: 'none' }}
              onChange={e => void handleFiles(e.currentTarget.files)}
            />
            <div style={{ display: 'flex', gap: 6 }}>
              <button
                type='button'
                className='fc-btn is-sm is-pill'
                disabled={busy || images.length >= MAX_REF_IMAGES}
                onClick={() => {
                  const sample = createSampleImage()
                  if (sample) onImagesChange([...images, sample])
                }}
              >
                示例图
              </button>
              <button
                type='button'
                className='fc-btn is-tonal is-sm is-pill'
                disabled={busy || images.length >= MAX_REF_IMAGES}
                onClick={() => inputRef.current?.click()}
              >
                {busy ? '处理中…' : '选图'}
              </button>
            </div>
          </div>

          {images.length > 0 ? (
            <div style={{ display: 'flex', flexWrap: 'wrap', gap: 8 }}>
              {images.map((src, index) => (
                <div
                  key={`${index}-${src.slice(0, 28)}`}
                  style={{
                    position: 'relative',
                    width: 60,
                    height: 60,
                    borderRadius: 10,
                    overflow: 'hidden',
                    border: '1px solid var(--fc-border)',
                  }}
                >
                  <img
                    src={src}
                    alt={`参考图 ${index + 1}`}
                    style={{ width: '100%', height: '100%', objectFit: 'cover', display: 'block' }}
                  />
                  <button
                    type='button'
                    aria-label='移除参考图'
                    onClick={() => onImagesChange(images.filter((_, idx) => idx !== index))}
                    style={{
                      position: 'absolute',
                      top: 2,
                      right: 2,
                      width: 18,
                      height: 18,
                      borderRadius: '50%',
                      border: 'none',
                      background: 'rgba(0,0,0,0.65)',
                      color: '#fff',
                      fontSize: 12,
                      lineHeight: '18px',
                      cursor: 'pointer',
                      padding: 0,
                    }}
                  >
                    ×
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <div className='fc-inner-block' style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
              图片编辑需要至少 1 张参考图，也可点「示例图」快速测试。
            </div>
          )}
        </div>
      ) : null}
    </div>
  )
}

function MobileImageCard({ image }: { image: ModelTestImage }) {
  const [src, setSrc] = useState('')
  const [blob, setBlob] = useState<Blob | null>(null)
  const [error, setError] = useState('')
  const [zoom, setZoom] = useState(false)

  useEffect(() => {
    const ac = new AbortController()
    let objectUrl = ''
    setSrc('')
    setBlob(null)
    setError('')
    const path = image.url && image.url.startsWith('/api/')
      ? image.url
      : `/api/models/test/images/${encodeURIComponent(image.id)}`
    fetch(resolveUrl(path), { headers: authHeaders({ Accept: 'image/*' }), signal: ac.signal })
      .then(async res => {
        if (!res.ok) throw new Error(`加载图片失败（HTTP ${res.status}）`)
        return res.blob()
      })
      .then(data => {
        if (ac.signal.aborted) return
        objectUrl = URL.createObjectURL(data)
        setSrc(objectUrl)
        setBlob(data)
      })
      .catch(err => {
        if (!ac.signal.aborted) {
          setError(err instanceof Error ? err.message : '加载图片失败')
        }
      })
    return () => {
      ac.abort()
      if (objectUrl) URL.revokeObjectURL(objectUrl)
    }
  }, [image.id, image.url])

  const handleDownload = () => {
    if (!blob) return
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

  const format = image.mime === 'image/jpeg' ? 'JPEG' : image.mime === 'image/webp' ? 'WebP' : 'PNG'
  const dims = image.width && image.height ? `${image.width} × ${image.height} · ${format}` : format

  return (
    <div className='fc-inner-block' style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      {error ? (
        <div style={{ color: 'var(--fc-danger)', fontSize: 12.5 }}>{error}</div>
      ) : src ? (
        <img
          src={src}
          alt='测试生成的图片'
          onClick={() => setZoom(true)}
          style={{
            display: 'block',
            width: '100%',
            maxHeight: 280,
            objectFit: 'contain',
            borderRadius: 8,
            cursor: 'zoom-in',
            background: 'var(--fc-inset)',
          }}
        />
      ) : (
        <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', padding: '18px 0', textAlign: 'center' }}>
          正在加载图片…
        </div>
      )}

      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8 }}>
        <span className='fc-mono' style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)' }}>
          {dims}
        </span>
        {src ? (
          <div style={{ display: 'flex', gap: 6 }}>
            <button type='button' className='fc-btn is-sm is-pill' onClick={() => setZoom(true)}>
              查看大图
            </button>
            <button type='button' className='fc-btn is-sm is-pill' onClick={handleDownload}>
              下载
            </button>
          </div>
        ) : null}
      </div>

      {image.revised_prompt ? (
        <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', lineHeight: 1.55 }}>
          改写提示词：{image.revised_prompt}
        </div>
      ) : null}

      {zoom && src ? (
        <div
          onClick={() => setZoom(false)}
          style={{
            position: 'fixed',
            inset: 0,
            zIndex: 9999,
            background: 'rgba(0,0,0,0.82)',
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'center',
            padding: 16,
          }}
        >
          <img
            src={src}
            alt='图片预览'
            style={{ maxWidth: '100%', maxHeight: '88vh', objectFit: 'contain', borderRadius: 8 }}
          />
        </div>
      ) : null}
    </div>
  )
}

export function ModelTestImageResults({ images }: { images: ModelTestImage[] }) {
  return (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 8 }}>
      {images.map(image => <MobileImageCard key={image.id} image={image} />)}
    </div>
  )
}
