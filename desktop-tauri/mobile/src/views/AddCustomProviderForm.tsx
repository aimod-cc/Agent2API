import { useEffect, useState } from 'react'
import {
  addCustomProviderAccount,
  createCustomProvider,
  fetchCustomProviders,
  type CustomProviderRecord,
} from '../core/api'
import { t } from '../core/i18n'
import {
  CUSTOM_PROTOCOL_OPTIONS,
  PRESET_PROVIDER_TEMPLATES,
  type PresetProviderTemplate,
} from '../core/preset-providers'
import { store } from '../core/store'
import { CommonCard, CommonSwitch } from '../ui/components'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'

type CustomFormMode = 'preset' | 'custom'

export function AddCustomProviderForm({
  mode,
  onSuccess,
}: {
  mode: CustomFormMode
  onSuccess: () => void
}) {
  const [selectedPresetKey, setSelectedPresetKey] = useState<string>(PRESET_PROVIDER_TEMPLATES[0]?.key || 'openai')
  const [existingProviders, setExistingProviders] = useState<CustomProviderRecord[]>([])
  const [targetExistingId, setTargetExistingId] = useState<string>('')
  const [name, setName] = useState('')
  const [protocol, setProtocol] = useState('chat_completions')
  const [baseUrl, setBaseUrl] = useState('')
  const [apiKey, setApiKey] = useState('')
  const [noAuth, setNoAuth] = useState(false)
  const [accountRemark, setAccountRemark] = useState('')
  const [busy, setBusy] = useState(false)
  const [presetPickerOpen, setPresetPickerOpen] = useState(false)
  const [protocolPickerOpen, setProtocolPickerOpen] = useState(false)
  const [existingPickerOpen, setExistingPickerOpen] = useState(false)

  const currentPreset: PresetProviderTemplate | undefined =
    mode === 'preset' ? PRESET_PROVIDER_TEMPLATES.find(p => p.key === selectedPresetKey) : undefined

  useEffect(() => {
    if (mode === 'custom') {
      fetchCustomProviders()
        .then(res => setExistingProviders(Array.isArray(res?.providers) ? res.providers : []))
        .catch(() => setExistingProviders([]))
    }
  }, [mode])

  useEffect(() => {
    if (mode === 'preset' && currentPreset) {
      setTargetExistingId('')
      setName(currentPreset.baseUrl ? currentPreset.name : '')
      setProtocol(currentPreset.protocol || 'chat_completions')
      setBaseUrl(currentPreset.baseUrl || '')
      setNoAuth(Boolean(currentPreset.account?.noAuth))
      setApiKey('')
      setAccountRemark('')
    } else if (mode === 'custom') {
      setTargetExistingId('')
      setName('')
      setProtocol('chat_completions')
      setBaseUrl('')
      setNoAuth(false)
      setApiKey('')
      setAccountRemark('')
    }
  }, [mode, selectedPresetKey, currentPreset])

  const presetOptions: PickerOption[] = PRESET_PROVIDER_TEMPLATES.map(p => ({
    value: p.key,
    label: p.name,
    subtitle: [p.baseUrl || t('自建站点'), ...(p.aliases || [])].filter(Boolean).join(' · '),
  }))

  const protocolOptions: PickerOption[] = CUSTOM_PROTOCOL_OPTIONS.map(p => ({
    value: p.value,
    label: p.label,
  }))

  const existingOptions: PickerOption[] = [
    { value: '', label: t('新建自建 API 提供商'), subtitle: t('创建新的自定义 API 端点与首个账号') },
    ...existingProviders
      .filter((cp): cp is CustomProviderRecord & { id: string } => Boolean(cp.id))
      .map(cp => ({
        value: cp.id,
        label: cp.name || cp.id,
        subtitle: cp.baseUrl || cp.id,
      })),
  ]

  const isAddingToExisting = mode === 'custom' && Boolean(targetExistingId)
  const selectedExisting = existingProviders.find(cp => cp.id === targetExistingId)
  const protocolLabel =
    CUSTOM_PROTOCOL_OPTIONS.find(p => p.value === protocol)?.label || protocol

  const handleSubmit = async () => {
    if (busy) return
    const trimmedKey = apiKey.trim()
    if (!noAuth && !trimmedKey) {
      store.toast(t('请填写 API Key，或开启「该上游无需鉴权」'), 'danger')
      return
    }
    setBusy(true)
    try {
      if (isAddingToExisting) {
        await addCustomProviderAccount({
          provider: targetExistingId,
          name: accountRemark.trim() || undefined,
          apiKey: noAuth ? '' : trimmedKey,
          noAuth,
        })
        store.toast(t('已添加到「{name}」', { name: selectedExisting?.name || targetExistingId }), 'success')
      } else {
        const trimmedName = name.trim()
        const trimmedBase = baseUrl.trim()
        if (!trimmedName) {
          store.toast(t('请填写提供商名称'), 'danger')
          return
        }
        if (!trimmedBase) {
          store.toast(t('请填写 Base URL'), 'danger')
          return
        }
        await createCustomProvider({
          name: trimmedName,
          protocol,
          baseUrl: trimmedBase,
          apiKey: noAuth ? '' : trimmedKey,
          noAuth,
          ...(currentPreset?.key ? { presetKey: currentPreset.key } : {}),
          ...(currentPreset?.quirks?.urlSuffix ? { urlSuffix: currentPreset.quirks.urlSuffix } : {}),
          ...(currentPreset?.quirks?.headers ? { headers: currentPreset.quirks.headers } : {}),
          ...(currentPreset?.quirks?.anthropicToolType
            ? { anthropicToolType: currentPreset.quirks.anthropicToolType }
            : {}),
          ...(currentPreset?.clientEmulation ? { clientEmulation: currentPreset.clientEmulation } : {}),
          ...(currentPreset?.zenFree ? { zenFree: currentPreset.zenFree } : {}),
          ...(currentPreset?.balance?.scheme ? { balanceScheme: currentPreset.balance.scheme } : {}),
        })
        store.toast(t('已创建「{name}」并添加账号', { name: trimmedName }), 'success')
      }
      void store.refresh(true)
      onSuccess()
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('保存失败'), 'danger')
    } finally {
      setBusy(false)
    }
  }

  return (
    <>
      {mode === 'preset' ? (
        <CommonCard>
          <div style={{ fontSize: 13, fontWeight: 700, color: 'var(--fc-text-secondary)' }}>
            {t('选择 API 模板')}
          </div>
          <PickerTrigger
            valueLabel={currentPreset?.name || t('选择模板')}
            disabled={busy}
            onClick={() => setPresetPickerOpen(true)}
            ariaLabel={t('选择 API 模板')}
          />
          {currentPreset?.hint ? (
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)', lineHeight: 1.5 }}>
              {currentPreset.hint}
            </div>
          ) : null}
        </CommonCard>
      ) : existingProviders.length > 0 ? (
        <CommonCard>
          <div style={{ fontSize: 13, fontWeight: 700, color: 'var(--fc-text-secondary)' }}>
            {t('添加方式')}
          </div>
          <PickerTrigger
            valueLabel={
              isAddingToExisting
                ? `${t('添加到已建 API')}：${selectedExisting?.name || targetExistingId}`
                : t('新建自建 API 提供商')
            }
            disabled={busy}
            onClick={() => setExistingPickerOpen(true)}
            ariaLabel={t('选择添加方式')}
          />
        </CommonCard>
      ) : null}

      <CommonCard>
        {isAddingToExisting ? (
          <>
            <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)', lineHeight: 1.5 }}>
              {selectedExisting?.baseUrl ? `${t('接口地址')}：${selectedExisting.baseUrl}` : null}
            </div>
            <input
              type='text'
              className='fc-input'
              value={accountRemark}
              onChange={e => setAccountRemark(e.target.value)}
              placeholder={t('账号备注名称（选填）')}
            />
          </>
        ) : (
          <>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <label style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
                {t('提供商名称')}
              </label>
              <input
                type='text'
                className='fc-input'
                value={name}
                onChange={e => setName(e.target.value)}
                placeholder={currentPreset ? currentPreset.name : t('例如：我的中转站')}
              />
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <label style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
                {t('接口协议')}
              </label>
              <PickerTrigger
                valueLabel={protocolLabel}
                disabled={busy}
                onClick={() => setProtocolPickerOpen(true)}
                ariaLabel={t('选择接口协议')}
              />
            </div>

            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <label style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
                Base URL
              </label>
              <input
                type='url'
                className='fc-input fc-mono'
                value={baseUrl}
                onChange={e => setBaseUrl(e.target.value)}
                placeholder={
                  currentPreset?.placeholder
                  || (protocol === 'anthropic'
                    ? 'https://api.anthropic.com'
                    : protocol === 'gemini'
                      ? 'https://generativelanguage.googleapis.com'
                      : 'https://api.example.com/v1')
                }
              />
            </div>
          </>
        )}

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <label style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
            API Key
          </label>
          <input
            type='password'
            className='fc-input fc-mono'
            value={apiKey}
            onChange={e => {
              const next = e.target.value
              setApiKey(next)
              if (next.trim() && noAuth) setNoAuth(false)
            }}
            placeholder={noAuth ? t('已开启无需鉴权，可留空') : t('粘贴你的 API Key')}
          />
        </div>

        <div
          style={{
            display: 'flex',
            alignItems: 'center',
            justifyContent: 'space-between',
            gap: 12,
            paddingTop: 2,
          }}
        >
          <div style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>
            {t('该上游无需鉴权')}
          </div>
          <CommonSwitch
            checked={noAuth}
            onChange={next => {
              setNoAuth(next)
              if (next) setApiKey('')
            }}
          />
        </div>

        <button
          type='button'
          className='fc-btn is-primary is-full'
          disabled={busy}
          onClick={() => void handleSubmit()}
        >
          {busy
            ? t('保存中…')
            : isAddingToExisting
              ? t('添加账号')
              : t('创建提供商并添加账号')}
        </button>
      </CommonCard>

      <PickerSheet
        open={presetPickerOpen}
        title={t('选择 API 模板')}
        searchable
        searchPlaceholder={t('搜索模板名称或地址')}
        options={presetOptions}
        value={selectedPresetKey}
        onSelect={key => {
          setSelectedPresetKey(key)
          setPresetPickerOpen(false)
        }}
        onClose={() => setPresetPickerOpen(false)}
      />

      <PickerSheet
        open={protocolPickerOpen}
        title={t('选择接口协议')}
        options={protocolOptions}
        value={protocol}
        onSelect={v => {
          setProtocol(v)
          setProtocolPickerOpen(false)
        }}
        onClose={() => setProtocolPickerOpen(false)}
      />

      <PickerSheet
        open={existingPickerOpen}
        title={t('选择添加方式')}
        searchable={existingOptions.length > 8}
        options={existingOptions}
        value={targetExistingId}
        onSelect={v => {
          setTargetExistingId(v)
          setExistingPickerOpen(false)
        }}
        onClose={() => setExistingPickerOpen(false)}
      />
    </>
  )
}
