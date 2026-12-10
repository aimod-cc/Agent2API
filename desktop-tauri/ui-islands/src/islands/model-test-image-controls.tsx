import * as React from 'react'
import { Button, Label, Select, SelectContent, SelectItem, SelectTrigger, SelectValue } from '@ui'
import { prepareImage } from './assistant-images'
import { errorMessage, toast } from './models-panel-state'
import { t } from '../i18n'

export const DEFAULT_IMAGE_GENERATE_PROMPT = '一只坐在窗台晒太阳的橘猫'
export const DEFAULT_IMAGE_EDIT_PROMPT = '把画面改成温暖的日落色调'
const MAX_REFERENCE_IMAGES = 4

export const IMAGE_SIZE_OPTIONS: ReadonlyArray<{ value: string; label: string }> = [
  { value: '', label: '自动（默认）' },
  { value: '1024x1024', label: '1024 × 1024（1:1）' },
  { value: '1024x1536', label: '1024 × 1536（2:3）' },
  { value: '1536x1024', label: '1536 × 1024（3:2）' },
  { value: '512x512', label: '512 × 512' },
]

/** 生成一张 512×512 极简风景 PNG，方便无现成图片时一键测试图片编辑模型。 */
export function createSampleReferenceImage(): string {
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

export function ModelTestImageControls({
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
  const inputRef = React.useRef<HTMLInputElement>(null)
  const [busy, setBusy] = React.useState(false)
  const sizeLabel = IMAGE_SIZE_OPTIONS.find(item => item.value === size)?.label || t('自动（默认）')

  async function handleFiles(files: FileList | null): Promise<void> {
    if (!files || !files.length) return
    const remain = MAX_REFERENCE_IMAGES - images.length
    if (remain <= 0) {
      toast(t('最多选择 {n} 张参考图', { n: MAX_REFERENCE_IMAGES }), 'err')
      return
    }
    const picked = Array.from(files).slice(0, remain)
    setBusy(true)
    try {
      const next = [...images]
      for (const file of picked) {
        if (!/^image\/(png|jpeg|webp)$/i.test(file.type)) {
          toast(t('仅支持 PNG、JPEG、WebP 格式图片'), 'err')
          continue
        }
        next.push(await prepareImage(file))
      }
      onImagesChange(next)
    } catch (error) {
      toast(errorMessage(error), 'err')
    } finally {
      setBusy(false)
      if (inputRef.current) inputRef.current.value = ''
    }
  }

  function handleAddSample(): void {
    if (images.length >= MAX_REFERENCE_IMAGES) return
    const sample = createSampleReferenceImage()
    if (!sample) {
      toast(t('无法生成示例图片'), 'err')
      return
    }
    onImagesChange([...images, sample])
  }

  return (
    <div className='flex flex-col gap-3'>
      <div className='flex flex-col gap-1.5'>
        <Label htmlFor='model-test-image-size'>{t('输出尺寸')}</Label>
        <Select value={size} onValueChange={next => onSizeChange(String(next))}>
          <SelectTrigger id='model-test-image-size' className='w-full'>
            <SelectValue className='min-w-0 truncate'>
              {size ? sizeLabel : t('自动（默认）')}
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            {IMAGE_SIZE_OPTIONS.map(opt => (
              <SelectItem key={opt.value || '__auto__'} value={opt.value}>
                {opt.value ? opt.label : t('自动（默认）')}
              </SelectItem>
            ))}
          </SelectContent>
        </Select>
      </div>

      {editing ? (
        <div className='flex flex-col gap-2'>
          <div className='flex items-center gap-2'>
            <Label>{t('参考图（{cur}/{max}）', { cur: images.length, max: MAX_REFERENCE_IMAGES })}</Label>
            <input
              ref={inputRef}
              type='file'
              accept='image/png,image/jpeg,image/webp'
              multiple
              className='hidden'
              onChange={event => { void handleFiles(event.currentTarget.files) }}
            />
            <div className='ml-auto flex items-center gap-1.5'>
              <Button
                type='button'
                variant='ghost'
                size='xs'
                disabled={busy || images.length >= MAX_REFERENCE_IMAGES}
                onClick={handleAddSample}
              >
                {t('使用示例图')}
              </Button>
              <Button
                type='button'
                variant='outline'
                size='xs'
                disabled={busy || images.length >= MAX_REFERENCE_IMAGES}
                onClick={() => inputRef.current?.click()}
              >
                {busy ? t('处理中…') : t('选择参考图')}
              </Button>
            </div>
          </div>

          {images.length > 0 ? (
            <div className='flex flex-wrap gap-2'>
              {images.map((src, index) => (
                <div
                  key={`${index}-${src.slice(0, 32)}`}
                  className='relative size-16 overflow-hidden rounded-md border border-border bg-surface-inset'
                >
                  <img
                    src={src}
                    alt={t('参考图 {n}', { n: index + 1 })}
                    className='size-full object-cover'
                  />
                  <button
                    type='button'
                    aria-label={t('移除参考图')}
                    className='absolute top-0.5 right-0.5 flex size-4 cursor-pointer items-center justify-center rounded-full border-0 bg-black/65 text-[11px] leading-none text-white'
                    onClick={() => onImagesChange(images.filter((_, idx) => idx !== index))}
                  >
                    ×
                  </button>
                </div>
              ))}
            </div>
          ) : (
            <div className='rounded-md border border-dashed border-border bg-surface-inset px-3 py-2.5 text-xs text-subtle'>
              {t('图片编辑测试需要至少 1 张参考图（PNG / JPEG / WebP），也可点右上角「使用示例图」快速测试。')}
            </div>
          )}
        </div>
      ) : null}
    </div>
  )
}
