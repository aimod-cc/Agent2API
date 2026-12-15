/**
 * 模型管理页的**批量操作弹窗**（表头勾选列 + 「批量操作」按钮的落地动作）。
 *
 * 入口：勾选若干行后，「获取模型」左边的「批量操作」按钮（models-page.tsx）。
 * 可对选中的行做：启用 / 禁用 / 设置思考等级 / 删除。前三个对**每一行的全部映射**
 * （默认绑定 + 别名 chips）生效 —— 行级「已启用」的判定就是「还有任一条映射开着」
 * （`rowEnabled`），所以批量开关映射才能让整行真的启用 / 禁用；思考等级同样按
 * 映射记（`ManageMapping.reasoning`），设置 / 清除必然落到每条映射上。
 *
 * ── 删除的边界（与操作列那颗「移除」同一条）────────────────────
 * 只有**手动登记**的模型（内置家的 `source === 'manual'`、自定义家的一切）才存在
 * 「删除登记」这回事；上游目录带回来的远程 / 内置行由清单决定存在性，开关映射才是
 * 它的手段。批量删除会跳过不可删除的行并计数，弹窗里先给一行说明。
 *
 * ── 执行是逐条串行 ─────────────────────────────────────────
 * 内置家的每个写操作都返回**最新整份视图**（`accept` 就地替换）；自定义家每次写
 * 都是整表提交。串行执行让中间结果逐条落定，任一失败停下时界面上就是「成功的那
 * 一部分已生效」的真实状态，不会整批回滚成更早期的样子。
 *
 * ── 失败的处理 ─────────────────────────────────────────────
 * 全部成功 → 关弹窗、清空勾选；有失败 → 弹窗留着、勾选保留（可改完条件重试），
 * 结果行列出失败数与首次失败原因。
 */

import * as React from 'react'
import {
  Button,
  Dialog,
  DialogBody,
  DialogContent,
  DialogFooter,
  DialogHeader,
  DialogSection,
  DialogTitle,
  Input,
  Label,
  RadioGroup,
  RadioGroupItem,
  Select,
  SelectContent,
  SelectItem,
  SelectTrigger,
  SelectValue,
  Field, FieldLabel,
} from '@ui'
import {
  CUSTOM_IMAGES_EDIT_STYLE_OPTIONS, CUSTOM_PROTOCOL_OPTIONS, customImagesEditStyleLabel,
  customProtocolLabel, isCustom, type ManageModel,
} from './models-custom-source'
import { CUSTOM_LEVEL, POSITIVE_REASONING_LEVELS, commonLevels, modelReasoning } from './models-reasoning'
import {
  accept, bindingsOf, errorMessage, getSnapshot, shared, toast, writeBinding,
  writeModelImagesEditStyle, writeModelProtocol, writeRemoveModel, same,
} from './models-panel-state'
import { t } from '../i18n'

/** 批量动作（RadioGroup 的取值；文案与执行动词共用这里） */
const ACTIONS = [
  { value: 'enable', label: t('启用') },
  { value: 'disable', label: t('禁用') },
  { value: 'reasoning', label: t('设置思考等级') },
  { value: 'protocol', label: t('设置请求协议') },
  { value: 'edit_style', label: t('设置图片编辑格式') },
  { value: 'delete', label: t('删除') },
] as const

type BatchAction = (typeof ACTIONS)[number]['value']

/** 「删除登记」的边界：手动登记（内置家 manual）或自定义家的一切（见文件头） */
function isRemovable(model: ManageModel): boolean {
  return model.source === 'manual' || isCustom(model.provider)
}

/** 模型名（与账号页同一口径：有名字用名字，没有回退 id） */
function modelName(model: ManageModel): string {
  return (model.name && model.name !== model.id ? t('{name}（{id}）', { name: model.name, id: model.id }) : model.id) || model.id
}

export function ModelBatchDialog({ models, onClose, onDone }: {
  models: ManageModel[]
  onClose: () => void
  onDone: () => void
}) {
  const [action, setAction] = React.useState<BatchAction>('enable')
  /**
   * 思考等级草稿（照 MappingDialog 的形态）：'' = 清除 / 不覆盖、候选等级、CUSTOM_LEVEL。
   *
   * 候选取各目标可用档位的交集。未声明的目标使用通用候选，明确不可绑定的目标
   * 不回落；没有交集时只允许清除，避免把通用档位误当成共同支持的档位。
   */
  const candidates = commonLevels(getSnapshot().data, models)
  const managedReasoning = models.some(model => typeof model.reasoningBindingSupported === 'boolean')
  const allowsCustomLevel = !managedReasoning
  const [reasoning, setReasoning] = React.useState(() => ({
    select: candidates.find(level => !['off', 'none'].includes(level.toLowerCase())) || '',
    custom: '',
  }))
  const [protocol, setProtocol] = React.useState('__default__')
  const [editStyle, setEditStyle] = React.useState('__default__')
  const [busy, setBusy] = React.useState(false)
  const [result, setResult] = React.useState<React.ReactNode>('')
  const level = reasoning.select === CUSTOM_LEVEL ? reasoning.custom.trim() : reasoning.select
  const removableCount = models.filter(isRemovable).length
  const customCount = models.filter(model => isCustom(model.provider)).length
  const customImageCount = models.filter(model => isCustom(model.provider) && model.effectiveProtocol === 'images').length
  const availableActions = ACTIONS.filter(item => {
    if (item.value === 'protocol') return customCount > 0
    if (item.value === 'edit_style') return customImageCount > 0
    return true
  })
  const label = ACTIONS.find(item => item.value === action)?.label || t('操作')

  /** 批量删除不可逆，按数量做二次确认（与账号页批量删除同一口子，原生 confirm 在
   *  Tauri WebView 里直接放行，所以一律走 wbConfirm 的应用内确认框） */
  async function confirmRemove(count: number): Promise<boolean> {
    return Promise.resolve(shared().wbConfirm?.ask?.({
      title: t('删除选中的模型'),
      html: t('确定删除选中的 <strong>{count}</strong> 个模型登记？删除后 <code>/v1/models</code> 不再广告它们、请求也会被拒。', { count })
        + (models.length > count ? '<br/>' + t('另有 {n} 个非手动登记的模型将被跳过。', { n: models.length - count }) : ''),
      okText: t('删除'),
      okClass: 'danger',
    }) ?? false)
  }

  async function run(): Promise<void> {
    if (busy) return
    if (!models.length) { toast(t('没有选中的模型'), 'err'); return }
    if (action === 'enable') {
      const selected = new Map<string, string>()
      for (const model of models) {
        for (const binding of bindingsOf(model)) {
          const key = JSON.stringify([(model.provider || '').toLowerCase(), binding.alias.toLowerCase()])
          const previous = selected.get(key)
          if (previous && !same(previous, model.id)) {
            setResult(<span className='text-destructive'>{t('所选模型含同一提供商的同名绑定「{id}」，请分别启用，避免相互关闭', { id: binding.alias })}</span>)
            return
          }
          selected.set(key, model.id)
        }
      }
    }
    if (action === 'reasoning' && reasoning.select === CUSTOM_LEVEL && !level) {
      setResult(<span className='text-destructive'>{t('请填写自定义思考等级，或改选候选档 / 「清除」')}</span>)
      return
    }
    if (action === 'reasoning' && level && managedReasoning) {
      const rank = POSITIVE_REASONING_LEVELS.findIndex(value => value === level.toLowerCase())
      const incompatible = models.some(model => {
        const info = modelReasoning(model)
        return info.bindingSupported === false || (info.fixedLevel && info.fixedLevel.toLowerCase() !== level.toLowerCase())
          || (rank < 0 && !info.levels.some(value => value.toLowerCase() === level.toLowerCase()))
      })
      if (incompatible) {
        setResult(<span className='text-destructive'>{t('所选模型没有共同可用档位，请分别设置或清除绑定。')}</span>)
        return
      }
    }
    if (action === 'protocol' && customCount === 0) {
      setResult(<span className='text-destructive'>{t('选中的模型都不是自定义提供商模型，无法按模型设置请求协议')}</span>)
      return
    }
    if (action === 'edit_style' && customImageCount === 0) {
      setResult(<span className='text-destructive'>{t('选中的模型中没有自定义提供商的 Images 协议模型')}</span>)
      return
    }
    if (action === 'delete') {
      if (removableCount === 0) {
        setResult(<span className='text-destructive'>{t('选中的模型都不是手动登记，无法删除（开关映射才是它们的手段）')}</span>)
        return
      }
      if (!(await confirmRemove(removableCount))) return
    }

    setBusy(true)
    setResult('')
    let ok = 0
    let skipped = 0
    let failed = 0
    let firstError = ''
    for (const model of models) {
      const provider = model.provider || ''
      try {
        if (action === 'delete') {
          if (!isRemovable(model)) { skipped += 1; continue }
          accept(await writeRemoveModel(provider, model.id))
        } else if (action === 'protocol') {
          if (!isCustom(provider)) { skipped += 1; continue }
          accept(await writeModelProtocol(provider, model.id, protocol === '__default__' ? null : protocol))
        } else if (action === 'edit_style') {
          if (!isCustom(provider) || model.effectiveProtocol !== 'images') { skipped += 1; continue }
          accept(await writeModelImagesEditStyle(provider, model.id, editStyle === '__default__' ? null : editStyle))
        } else if (action === 'enable' || action === 'disable') {
          const next = action === 'enable'
          for (const binding of bindingsOf(model)) {
            accept(await writeBinding(provider, binding.alias, model.id, { enabled: next }))
          }
        } else {
          for (const binding of bindingsOf(model)) {
            accept(await writeBinding(provider, binding.alias, model.id, { reasoning: level }))
          }
        }
        ok += 1
      } catch (error) {
        failed += 1
        if (!firstError) firstError = errorMessage(error)
        setResult(<span className='text-destructive'>
          {t('失败 {n} 个 · 首个失败：{error}', { n: failed, error: firstError })}
        </span>)
      }
    }
    if (failed === 0) {
      toast(skipped
        ? t('✅ 批量{action}完成：共 {n} 个模型（跳过不可删除的 {skipped} 个）',
          { action: label, n: ok, skipped })
        : t('✅ 批量{action}完成：共 {n} 个模型', { action: label, n: ok }))
      onDone()
    } else {
      toast(t('批量{action}完成：成功 {ok} 个，失败 {failed} 个', { action: label, ok, failed }), 'err')
      setResult(<span className='text-destructive'>
        {t('成功 {ok} 个，失败 {failed} 个', { ok, failed })}
        {skipped ? t('，跳过 {n} 个', { n: skipped }) : ''}
        {firstError ? t('；首个失败：{error}', { error: firstError }) : ''}
      </span>)
    }
    setBusy(false)
  }

  return (
    <Dialog open onOpenChange={(next, details) => { if (next) return; if (busy) { details.cancel(); return }; onClose() }}>
      <DialogContent>
        <DialogHeader><DialogTitle>{t('批量操作 · 已选 {n} 个模型', { n: models.length })}</DialogTitle></DialogHeader>
        <DialogBody>
          <DialogSection>
            <h3>{t('将作用于以下模型')}</h3>
            <p style={{ maxHeight: 84, overflowY: 'auto' }}>{models.map(modelName).join(t('、'))}</p>
          </DialogSection>
          <DialogSection>
            <h3>{t('操作')}</h3>
            <RadioGroup value={action} onValueChange={next => setAction(next as BatchAction)}
              className='flex-row flex-wrap items-center gap-5' aria-label={t('批量动作')}>
              {availableActions.map(item => (
                <Label key={item.value} className='inline-flex cursor-pointer items-center gap-2 font-normal'>
                  <RadioGroupItem value={item.value} />{item.label}
                </Label>
              ))}
            </RadioGroup>
            {action === 'protocol' ? (
              <div className='mt-2.5'>
                <Field orientation='horizontal' className='field-row'>
                  <FieldLabel htmlFor='batch-model-protocol'>{t('请求协议')}</FieldLabel>
                  <Select value={protocol} onValueChange={next => setProtocol(String(next))}>
                    <SelectTrigger id='batch-model-protocol' className='min-w-[240px]'>
                      <SelectValue>
                        {protocol === '__default__'
                          ? t('跟随提供商默认 / 自动匹配')
                          : customProtocolLabel(protocol)}
                      </SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value='__default__'>{t('跟随提供商默认 / 自动匹配')}</SelectItem>
                      {CUSTOM_PROTOCOL_OPTIONS.map(option => (
                        <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
                <p className='detail mt-1.5'>
                  {models.length > customCount
                    ? t('将修改 {n} 个自定义提供商模型的请求协议，其余 {rest} 个内置模型将被跳过。', {
                      n: customCount,
                      rest: models.length - customCount,
                    })
                    : t('单独指定协议后，转发该模型时会优先使用此协议拼接请求地址并转换报文。')}
                </p>
              </div>
            ) : null}
            {action === 'edit_style' ? (
              <div className='mt-2.5'>
                <Field orientation='horizontal' className='field-row'>
                  <FieldLabel htmlFor='batch-model-edit-style'>{t('图片编辑格式')}</FieldLabel>
                  <Select value={editStyle} onValueChange={next => setEditStyle(String(next))}>
                    <SelectTrigger id='batch-model-edit-style' className='min-w-[240px]'>
                      <SelectValue>
                        {editStyle === '__default__'
                          ? t('跟随提供商默认')
                          : customImagesEditStyleLabel(editStyle)}
                      </SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value='__default__'>{t('跟随提供商默认')}</SelectItem>
                      {CUSTOM_IMAGES_EDIT_STYLE_OPTIONS.map(option => (
                        <SelectItem key={option.value} value={option.value}>{option.label}</SelectItem>
                      ))}
                    </SelectContent>
                  </Select>
                </Field>
                <p className='detail mt-1.5'>
                  {models.length > customImageCount
                    ? t('将修改 {n} 个自定义 Images 模型的图片编辑格式，其余 {rest} 个模型将被跳过。', {
                      n: customImageCount,
                      rest: models.length - customImageCount,
                    })
                    : t('设置发送 /v1/images/edits 到上游时的请求格式（传统表单上传或纯 JSON）。')}
                </p>
              </div>
            ) : null}
            {action === 'reasoning' ? (
              <div className='mt-2.5'>
                <Field orientation='horizontal' className='field-row'>
                  <FieldLabel htmlFor='batch-model-reasoning'>{t('思考等级')}</FieldLabel>
                  <Select value={reasoning.select} onValueChange={next => setReasoning(prev => ({ ...prev, select: String(next) }))}>
                    <SelectTrigger id='batch-model-reasoning' className='min-w-[220px]'>
                      <SelectValue>
                        {reasoning.select === CUSTOM_LEVEL ? t('自定义等级…')
                          : (reasoning.select || t('清除（不覆盖）'))}
                      </SelectValue>
                    </SelectTrigger>
                    <SelectContent>
                      <SelectItem value=''>{t('清除（不覆盖）')}</SelectItem>
                      {candidates.map(levelName => (
                        <SelectItem key={levelName} value={levelName}>{levelName}</SelectItem>
                      ))}
                      {allowsCustomLevel
                        ? <SelectItem value={CUSTOM_LEVEL}>{t('自定义等级…')}</SelectItem> : null}
                    </SelectContent>
                  </Select>
                </Field>
                {reasoning.select === CUSTOM_LEVEL ? (
                  <Field orientation='horizontal' className='field-row mt-2'>
                    <FieldLabel htmlFor='batch-model-reasoning-custom'>{t('自定义等级')}</FieldLabel>
                    <Input id='batch-model-reasoning-custom' maxLength={32} value={reasoning.custom}
                      onChange={event => {
                        const custom = event.currentTarget.value
                        setReasoning(prev => ({ ...prev, custom }))
                      }} />
                  </Field>
                ) : null}
                {!candidates.length && managedReasoning
                  ? <p className='detail mt-1.5'>{t('所选模型没有共同可用档位，请分别设置或清除绑定。')}</p> : null}
                <p className='detail mt-1.5'>
                  {t('设置 / 清除会应用到选中模型的')}<b>{t('全部映射')}</b>{t('（默认绑定与别名 chips）；「清除」= 不给这些映射指定等级（选「不覆盖」的口径与映射弹窗一致）')}
                </p>
              </div>
            ) : null}
            {action === 'delete' ? (
              <p className='detail mt-2'>
                {removableCount === 0
                  ? t('选中的都不是手动登记的模型，删除不可用（上游目录带回来的行由清单决定存在性）')
                  : t('可删除 {n} 个（手动登记 / 自定义家）；', { n: removableCount })
                    + (models.length > removableCount
                      ? t('其余 {n} 个会被跳过。', { n: models.length - removableCount })
                      : '')}
              </p>
            ) : null}
          </DialogSection>
          <div className='detail' style={{ minHeight: 18 }}>{result}</div>
        </DialogBody>
        <DialogFooter>
          <div className='mr-auto' />
          <Button variant='outline' disabled={busy} onClick={onClose}>{t('关闭')}</Button>
          <Button variant={action === 'delete' ? 'destructive' : 'default'} disabled={busy} onClick={() => void run()}>
            {busy ? t('执行中…') : t('执行{action}', { action: label })}
          </Button>
        </DialogFooter>
      </DialogContent>
    </Dialog>
  )
}
