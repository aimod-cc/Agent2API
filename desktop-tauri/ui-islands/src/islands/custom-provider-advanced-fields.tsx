/**
 * 自定义提供商的「自定义请求头（headers）」与「自定义请求体（extraBody / extraBodyMode）」编辑区。
 *
 * 供「账号设置 → 连接设置」与「添加账号 → 新建自定义提供商」两处复用，保持完全一致的
 * 表单结构、即时校验提示与 @ui 视觉令牌。
 */

import * as React from 'react'
import {
  Button,
  Field,
  FieldDescription,
  FieldLabel,
  Input,
  SegmentedControl,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Textarea,
} from '@ui'
import {
  MAX_CUSTOM_HEADERS,
  MAX_HEADER_NAME_CHARS,
  MAX_HEADER_VALUE_CHARS,
  parseExtraBodyDraft,
  parseHeaderRows,
  type CustomHeaderRow,
  type ExtraBodyMode,
  type ImagesEditStyle,
} from '../../../ui-shared/custom-provider-payload'
import { DIALOG_SEG_CLASS } from './dialog-segmented'
import { t } from '../i18n'

const EXTRA_BODY_PLACEHOLDER = '{\n  "safety_identifier": "usr_9f81c2a0"\n}'

export function CustomProviderPayloadFields({
  idPrefix,
  headers,
  onHeadersChange,
  extraBodyText,
  onExtraBodyTextChange,
  extraBodyMode,
  onExtraBodyModeChange,
  imagesEditStyle,
  onImagesEditStyleChange,
  disabled = false,
}: {
  idPrefix: string
  headers: CustomHeaderRow[]
  onHeadersChange: (rows: CustomHeaderRow[]) => void
  extraBodyText: string
  onExtraBodyTextChange: (next: string) => void
  extraBodyMode: ExtraBodyMode
  onExtraBodyModeChange: (next: ExtraBodyMode) => void
  imagesEditStyle: ImagesEditStyle
  onImagesEditStyleChange: (next: ImagesEditStyle) => void
  disabled?: boolean
}): React.ReactElement {
  const headerValidation = React.useMemo(() => parseHeaderRows(headers, t), [headers])
  const bodyValidation = React.useMemo(() => parseExtraBodyDraft(extraBodyText, t), [extraBodyText])
  const canFormatBody = Boolean(extraBodyText.trim()) && 'extraBody' in bodyValidation

  function updateRow(index: number, patch: Partial<CustomHeaderRow>): void {
    onHeadersChange(headers.map((row, idx) => (idx === index ? { ...row, ...patch } : row)))
  }

  function removeRow(index: number): void {
    onHeadersChange(headers.filter((_, idx) => idx !== index))
  }

  function addRow(): void {
    if (disabled || headers.length >= MAX_CUSTOM_HEADERS) return
    onHeadersChange([...headers, { key: '', value: '' }])
  }

  function formatBody(): void {
    if (!('extraBody' in bodyValidation)) return
    const next = Object.keys(bodyValidation.extraBody).length
      ? JSON.stringify(bodyValidation.extraBody, null, 2)
      : ''
    onExtraBodyTextChange(next)
  }

  return (
    <>
      <Field className='acct-dlg-field acct-dlg-payload-field'>
        <div className='acct-dlg-field-head'>
          <FieldLabel>{t('自定义请求头')}</FieldLabel>
          <Button
            type='button'
            variant='outline'
            size='xs'
            disabled={disabled || headers.length >= MAX_CUSTOM_HEADERS}
            onClick={addRow}
          >
            {t('+ 添加请求头')}
          </Button>
        </div>
        {headers.length === 0 ? (
          <div className='acct-dlg-kv-empty'>
            {t('未配置；需要时可添加静态 HTTP 请求头，最多 {max} 条。', { max: MAX_CUSTOM_HEADERS })}
          </div>
        ) : (
          <div className='acct-dlg-kv-list'>
            {headers.map((row, index) => (
              <div key={index} className='acct-dlg-kv-row'>
                <Input
                  id={`${idPrefix}-header-key-${index}`}
                  className='mono'
                  spellCheck={false}
                  maxLength={MAX_HEADER_NAME_CHARS}
                  disabled={disabled}
                  placeholder={t('Header 名称，如 X-Tenant-Id')}
                  aria-label={t('请求头名称')}
                  value={row.key}
                  onChange={event => updateRow(index, { key: event.currentTarget.value })}
                />
                <Input
                  id={`${idPrefix}-header-val-${index}`}
                  className='mono'
                  spellCheck={false}
                  maxLength={MAX_HEADER_VALUE_CHARS}
                  disabled={disabled}
                  placeholder={t('Header 值')}
                  aria-label={t('请求头值')}
                  value={row.value}
                  onChange={event => updateRow(index, { value: event.currentTarget.value })}
                />
                <Button
                  type='button'
                  variant='ghost'
                  size='icon-xs'
                  disabled={disabled}
                  aria-label={t('移除请求头')}
                  className='acct-dlg-kv-remove'
                  onClick={() => removeRow(index)}
                >
                  ×
                </Button>
              </div>
            ))}
          </div>
        )}
        {'error' in headerValidation ? (
          <p className='acct-dlg-field-error' role='alert'>{headerValidation.error}</p>
        ) : null}
        <FieldDescription>
          {t('转发及拉取模型时附加到出站请求头，同名头会覆盖默认头（不支持 Host / Content-Length 等传输头）。')}
        </FieldDescription>
      </Field>

      <Field className='acct-dlg-field acct-dlg-payload-field'>
        <div className='acct-dlg-field-head acct-dlg-body-head'>
          <FieldLabel htmlFor={`${idPrefix}-extra-body`}>{t('自定义请求体（JSON）')}</FieldLabel>
          <div className='acct-dlg-body-tools'>
            {canFormatBody ? (
              <Button
                type='button'
                variant='ghost'
                size='xs'
                disabled={disabled}
                className='acct-dlg-clear'
                onClick={formatBody}
              >
                {t('格式化')}
              </Button>
            ) : null}
            <SegmentedControl<ExtraBodyMode>
              aria-label={t('请求体注入模式')}
              className={DIALOG_SEG_CLASS}
              disabled={disabled}
              value={extraBodyMode}
              onValueChange={onExtraBodyModeChange}
              options={[
                {
                  value: 'default',
                  label: t('缺省补充'),
                  title: t('仅当客户端请求未提供该字段（或为 null）时注入'),
                },
                {
                  value: 'override',
                  label: t('强制覆盖'),
                  title: t('无论客户端是否提供，始终覆盖请求体顶层同名字段'),
                },
              ]}
            />
          </div>
        </div>
        <Textarea
          id={`${idPrefix}-extra-body`}
          className='mono acct-dlg-json-input'
          spellCheck={false}
          rows={4}
          disabled={disabled}
          placeholder={EXTRA_BODY_PLACEHOLDER}
          value={extraBodyText}
          onChange={event => onExtraBodyTextChange(event.currentTarget.value)}
        />
        {'error' in bodyValidation ? (
          <p className='acct-dlg-field-error' role='alert'>{bodyValidation.error}</p>
        ) : null}
        <FieldDescription>
          {extraBodyMode === 'override'
            ? t('合并到发往上游的请求体顶层并强制覆盖同名字段；不支持修改 model、stream 或内部字段。')
            : t('仅在客户端未传入对应顶层字段（或为 null）时注入，保留客户端显式参数；不支持修改 model、stream 或内部字段。')}
        </FieldDescription>
      </Field>

      <Field className='acct-dlg-field acct-dlg-payload-field'>
        <FieldLabel htmlFor={`${idPrefix}-images-edit-style`}>{t('图片编辑格式（/images/edits）')}</FieldLabel>
        <Select
          value={imagesEditStyle}
          disabled={disabled}
          onValueChange={next => onImagesEditStyleChange(String(next) === 'json' ? 'json' : 'multipart')}
        >
          <SelectTrigger id={`${idPrefix}-images-edit-style`}>
            <SelectValue>
              {imagesEditStyle === 'json'
                ? t('纯 JSON（images[].image_url）')
                : t('表单上传（multipart/form-data）')}
            </SelectValue>
          </SelectTrigger>
          <SelectContent>
            <SelectItem value='multipart'>{t('表单上传（multipart/form-data）')}</SelectItem>
            <SelectItem value='json'>{t('纯 JSON（images[].image_url）')}</SelectItem>
          </SelectContent>
        </Select>
        <FieldDescription>
          {t('作用于 Images 协议模型的参考图编辑；商汤日日新、xAI 等纯 JSON 接口请选择纯 JSON，单个模型也可在模型管理中单独覆盖。')}
        </FieldDescription>
      </Field>
    </>
  )
}
