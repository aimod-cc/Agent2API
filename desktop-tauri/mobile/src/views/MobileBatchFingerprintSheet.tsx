import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { testModelOnline, type ManageModel } from '../core/api'
import { readApiKey } from '../core/client'
import { providerDisplayName } from '../core/format'
import { t } from '../core/i18n'
import {
  analyzeFingerprint,
  DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS,
  fetchFingerprintStatus,
  fetchModelAccessKeys,
  fingerprintVerdictMeta,
  generateFingerprintChallenges,
  isNonChatModel,
  MAX_MOBILE_TIMEOUT_SECS,
  MIN_MOBILE_TIMEOUT_SECS,
  modelApiKeyAllowsTest,
  modelApiKeyLabel,
  newTestId,
  readRememberedModelTestKeyId,
  refreshFingerprintBank,
  saveRememberedModelTestKeyId,
  setFingerprintBankBuiltAt,
  setLastFingerprint,
  terminateModelTestRequest,
  type FingerprintBankStatus,
  type FingerprintVerdict,
  type ModelApiKey,
} from '../core/model-fingerprint'
import { store } from '../core/store'
import {
  BottomSheet,
  CommonCard,
  CommonSwitch,
  ConnectedButtonGroup,
  EmptyBlock,
  SearchField,
  TonalChip,
} from '../ui/components'
import { GlyphIcon, ProviderAvatar } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'

type BatchItemState = {
  status: 'queued' | 'running' | 'done' | 'fail' | 'skipped'
  round?: number
  totalRounds?: number
  verdict?: FingerprintVerdict
  topModel?: string
  probability?: number | null
  summary?: string
  candidates?: Array<{ model: string; share: number }>
}

const getRoundOptions = (): ReadonlyArray<{ id: '1' | '2' | '3'; label: string }> => [
  { id: '1', label: t('1 轮') },
  { id: '2', label: t('2 轮') },
  { id: '3', label: t('3 轮') },
]

const getConcOptions = (): ReadonlyArray<{ id: '1' | '2' | '3'; label: string }> => [
  { id: '1', label: t('1 并发') },
  { id: '2', label: t('2 并发') },
  { id: '3', label: t('3 并发') },
]

function rowKeyOf(model: ManageModel): string {
  return `${model.provider || ''}\u0001${model.id || model.name || ''}`
}

export function MobileBatchFingerprintSheet({
  models,
  onClose,
}: {
  models: ManageModel[]
  onClose: () => void
}) {
  const [keyword, setKeyword] = useState('')
  const [apiKeys, setApiKeys] = useState<ModelApiKey[]>([])
  const [apiKeyId, setApiKeyId] = useState(() => readRememberedModelTestKeyId())
  const [keyPickerOpen, setKeyPickerOpen] = useState(false)
  const [keysLoading, setKeysLoading] = useState(true)

  const [roundsKey, setRoundsKey] = useState<'1' | '2' | '3'>('3')
  const [concKey, setConcKey] = useState<'1' | '2' | '3'>('2')
  const [timeoutInput, setTimeoutInput] = useState(String(DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS))
  const [skipNonChat, setSkipNonChat] = useState(true)

  const [bankStatus, setBankStatus] = useState<FingerprintBankStatus | null>(null)
  const [bankBusy, setBankBusy] = useState(false)

  const [selectedKeys, setSelectedKeys] = useState<Set<string>>(() => {
    const chatModels = models.filter(m => !isNonChatModel(m))
    if (chatModels.length <= 20) return new Set(chatModels.map(rowKeyOf))
    return new Set()
  })
  const [running, setRunning] = useState(false)
  const [hasResults, setHasResults] = useState(false)
  const [results, setResults] = useState<Record<string, BatchItemState>>({})
  const [runTargets, setRunTargets] = useState<ManageModel[]>([])
  const [expandedKey, setExpandedKey] = useState('')

  const abortRef = useRef<AbortController | null>(null)
  const activeTestIdsRef = useRef<Set<string>>(new Set())
  const runSeqRef = useRef(0)

  const abortBatch = useCallback((silent = false) => {
    runSeqRef.current += 1
    abortRef.current?.abort()
    abortRef.current = null
    const ids = Array.from(activeTestIdsRef.current)
    activeTestIdsRef.current.clear()
    for (const id of ids) void terminateModelTestRequest(id)
    setRunning(false)
    if (!silent && ids.length > 0) {
      store.toast(t('已中止批量指纹检测'), 'info')
    }
  }, [])

  useEffect(() => {
    return () => {
      abortBatch(true)
    }
  }, [abortBatch])

  useEffect(() => {
    const ac = new AbortController()
    setKeysLoading(true)
    fetchModelAccessKeys(ac.signal)
      .then(list => {
        if (ac.signal.aborted) return
        setApiKeys(list)
        setApiKeyId(prev => {
          if (prev && list.some(k => k.id === prev)) return prev
          const first = list[0]?.id || ''
          if (first) saveRememberedModelTestKeyId(first)
          return first
        })
      })
      .catch(() => {})
      .finally(() => {
        if (!ac.signal.aborted) setKeysLoading(false)
      })
    return () => ac.abort()
  }, [])

  useEffect(() => {
    const ac = new AbortController()
    let alive = true
    void (async () => {
      try {
        const res = await fetchFingerprintStatus(ac.signal)
        if (!alive || !res?.status) return
        setBankStatus(res.status)
        setFingerprintBankBuiltAt(res.status.built_at)
        if (!res.status.ready) {
          setBankBusy(true)
          try {
            const refreshed = await refreshFingerprintBank()
            if (alive && refreshed?.status) {
              setBankStatus(refreshed.status)
              setFingerprintBankBuiltAt(refreshed.status.built_at)
            }
          } finally {
            if (alive) setBankBusy(false)
          }
        }
      } catch {
        /* ignore */
      }
    })()
    return () => {
      alive = false
      ac.abort()
    }
  }, [])

  const selectedKey = useMemo(
    () => apiKeys.find(item => item.id === apiKeyId) || null,
    [apiKeys, apiKeyId],
  )
  const fallbackKey = !apiKeys.length && Boolean(readApiKey())

  const keyOptions: PickerOption[] = useMemo(
    () => apiKeys.map(k => ({ value: k.id, label: modelApiKeyLabel(k) })),
    [apiKeys],
  )

  const filteredModels = useMemo(() => {
    const q = keyword.trim().toLowerCase()
    const base = skipNonChat ? models.filter(m => !isNonChatModel(m)) : models
    if (!q) return base
    return base.filter(m => {
      const id = (m.id || m.name || '').toLowerCase()
      const prov = providerDisplayName(m.provider, m.providerLabel).toLowerCase()
      return id.includes(q) || prov.includes(q)
    })
  }, [models, keyword, skipNonChat])

  const filteredResultsTargets = useMemo(() => {
    const q = keyword.trim().toLowerCase()
    if (!q) return runTargets
    return runTargets.filter(m => {
      const id = (m.id || m.name || '').toLowerCase()
      const prov = providerDisplayName(m.provider, m.providerLabel).toLowerCase()
      return id.includes(q) || prov.includes(q)
    })
  }, [runTargets, keyword])

  const stats = useMemo(() => {
    let ok = 0
    let fail = 0
    let skipped = 0
    let finished = 0
    for (const m of runTargets) {
      const st = results[rowKeyOf(m)]?.status
      if (st === 'done') {
        ok += 1
        finished += 1
      } else if (st === 'fail') {
        fail += 1
        finished += 1
      } else if (st === 'skipped') {
        skipped += 1
        finished += 1
      }
    }
    const total = runTargets.length
    const pct = total > 0 ? Math.round((finished / total) * 100) : 0
    return { ok, fail, skipped, finished, total, pct }
  }, [runTargets, results])

  const failedModels = useMemo(
    () => runTargets.filter(m => results[rowKeyOf(m)]?.status === 'fail'),
    [runTargets, results],
  )

  const toggleSelect = (key: string) => {
    setSelectedKeys(prev => {
      const next = new Set(prev)
      if (next.has(key)) next.delete(key)
      else next.add(key)
      return next
    })
  }

  const handleSelectAllVisible = () => {
    setSelectedKeys(prev => {
      const next = new Set(prev)
      for (const m of filteredModels) next.add(rowKeyOf(m))
      return next
    })
  }

  const handleClearSelection = () => {
    setSelectedKeys(new Set())
  }

  const executeTargets = async (targets: ManageModel[], reusePreviousResults: boolean) => {
    if (!targets.length || running) return
    if (!selectedKey && !fallbackKey) {
      store.toast(t('请先选择一把 API Key'), 'danger')
      return
    }
    const trimmedTimeout = timeoutInput.trim()
    const timeoutSecs = trimmedTimeout ? Number(trimmedTimeout) : DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS
    if (!Number.isInteger(timeoutSecs) || timeoutSecs < MIN_MOBILE_TIMEOUT_SECS || timeoutSecs > MAX_MOBILE_TIMEOUT_SECS) {
      store.toast(
        t('超时时间需填写 {min}～{max} 之间的整数（秒）', {
          min: MIN_MOBILE_TIMEOUT_SECS,
          max: MAX_MOBILE_TIMEOUT_SECS,
        }),
        'danger',
      )
      return
    }

    const rounds = Number(roundsKey)
    const conc = Number(concKey)
    const seq = ++runSeqRef.current
    const ac = new AbortController()
    abortRef.current = ac

    const initialMap: Record<string, BatchItemState> = reusePreviousResults ? { ...results } : {}
    const runnable: ManageModel[] = []
    for (const m of targets) {
      const key = rowKeyOf(m)
      const modelId = m.id || m.name || ''
      const provider = m.provider || ''
      if (skipNonChat && isNonChatModel(m)) {
        initialMap[key] = { status: 'skipped', summary: t('非对话模型不支持指纹检测，已自动跳过') }
      } else if (selectedKey && !modelApiKeyAllowsTest(selectedKey, modelId, provider)) {
        initialMap[key] = { status: 'fail', verdict: 'error', summary: t('当前所选 API Key 无权访问该模型') }
      } else {
        initialMap[key] = { status: 'queued', round: 0, totalRounds: rounds }
        runnable.push(m)
      }
    }

    setRunning(true)
    setHasResults(true)
    if (!reusePreviousResults) setRunTargets(targets)
    setResults(initialMap)

    if (!runnable.length) {
      setRunning(false)
      store.toast(t('所选模型均已跳过'), 'info')
      return
    }

    const queue = [...runnable]
    const worker = async () => {
      while (queue.length && seq === runSeqRef.current && !ac.signal.aborted) {
        const model = queue.shift()
        if (!model) break
        const key = rowKeyOf(model)
        const modelId = model.id || model.name || ''
        const provider = model.provider || ''
        try {
          const chRes = await generateFingerprintChallenges({ count: rounds })
          if (seq !== runSeqRef.current || ac.signal.aborted) break
          const challenges = chRes?.challenges || []
          if (!challenges.length) throw new Error(t('未能生成指纹探针'))

          const outputs: Array<{ text: string; expected_count: number }> = []
          let succeededCount = 0
          let firstErr = ''
          let shortCircuit = false

          for (let i = 0; i < challenges.length; i += 1) {
            if (seq !== runSeqRef.current || ac.signal.aborted) break
            const challenge = challenges[i]
            setResults(prev => ({
              ...prev,
              [key]: { status: 'running', round: i + 1, totalRounds: challenges.length },
            }))
            const testId = newTestId()
            activeTestIdsRef.current.add(testId)
            try {
              const res = await testModelOnline(
                {
                  provider,
                  model: modelId,
                  prompt: challenge.prompt,
                  system_prompt: '',
                  reasoning: '',
                  stream: true,
                  protocol: 'chat_completions',
                  timeout_secs: timeoutSecs,
                  test_id: testId,
                },
                {
                  signal: ac.signal,
                  ...(selectedKey?.key ? { apiKey: selectedKey.key } : {}),
                },
              )
              const status = Number(res?.status) || 0
              const ok = !res?.error && status >= 200 && status < 300
              const text = ok ? String(res?.reply ?? res?.content ?? '') : ''
              if (ok && text.trim().length > 0) succeededCount += 1
              else if (!firstErr) firstErr = String(res?.error || t('上游返回 HTTP {status}', { status: status || 0 }))
              outputs.push({ text, expected_count: challenge.expected_count })
              if (!ok && i === 0 && (status === 429 || status === 401 || status === 403 || status === 404)) {
                shortCircuit = true
                break
              }
            } catch (err) {
              if (ac.signal.aborted || (err instanceof DOMException && err.name === 'AbortError')) break
              if (!firstErr) firstErr = err instanceof Error ? err.message : String(err)
              outputs.push({ text: '', expected_count: challenge.expected_count })
            } finally {
              activeTestIdsRef.current.delete(testId)
            }
          }

          if (seq !== runSeqRef.current || ac.signal.aborted) break
          if (shortCircuit || succeededCount === 0) {
            throw new Error(firstErr || t('所有探针轮次均未返回有效正文'))
          }

          const analyzeRes = await analyzeFingerprint({ outputs, reference_model: null })
          if (seq !== runSeqRef.current || ac.signal.aborted) break
          if (analyzeRes?.status) {
            setBankStatus(analyzeRes.status)
            setFingerprintBankBuiltAt(analyzeRes.status.built_at)
          }
          const analysis = analyzeRes?.analysis
          if (!analysis) throw new Error(t('指纹评分返回为空'))

          const topModel = analysis.prediction_name || analysis.prediction || ''
          const candidates = (analysis.results || []).slice(0, 3).map(c => ({
            model: c.display_name || c.model,
            share: Math.round((c.relative_share || 0) * 100),
          }))
          setResults(prev => ({
            ...prev,
            [key]: {
              status: 'done',
              round: outputs.length,
              totalRounds: challenges.length,
              verdict: analysis.verdict,
              topModel,
              probability: analysis.probability,
              summary: analysis.summary,
              candidates,
            },
          }))
          setLastFingerprint(provider, modelId, {
            verdict: analysis.verdict,
            topModel,
            probability: analysis.probability,
            summary: analysis.summary,
            referenceModel: analysis.reference_model ?? null,
            bankBuiltAt: analysis.bank_built_at || analyzeRes?.status?.built_at || bankStatus?.built_at || '',
          })
        } catch (err) {
          if (seq !== runSeqRef.current || ac.signal.aborted) break
          setResults(prev => ({
            ...prev,
            [key]: {
              status: 'fail',
              verdict: 'error',
              summary: err instanceof Error ? err.message : String(err),
            },
          }))
        }
      }
    }

    await Promise.all(Array.from({ length: Math.min(conc, runnable.length) }, () => worker()))
    if (seq === runSeqRef.current) {
      setRunning(false)
      abortRef.current = null
      store.toast(t('批量指纹检测完成，结果已回写至模型列表'), 'success')
    }
  }

  const handleStart = () => {
    const picked = models.filter(m => selectedKeys.has(rowKeyOf(m)))
    if (!picked.length) {
      store.toast(t('请至少选择一个模型'), 'danger')
      return
    }
    void executeTargets(picked, false)
  }

  const handleRetryFailed = () => {
    if (!failedModels.length) return
    void executeTargets(failedModels, true)
  }

  const handleClose = () => {
    if (running) abortBatch(true)
    onClose()
  }

  const selectedCount = selectedKeys.size

  const fixedHeader = (
    <div style={{ display: 'flex', flexDirection: 'column', gap: 10 }}>
      <SearchField
        inSheet
        value={keyword}
        onChange={setKeyword}
        placeholder={t('搜索模型 ID、别名或提供商…')}
      />
      <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap', fontSize: 12 }}>
        <span style={{ color: 'var(--fc-text-secondary)' }}>
          {bankBusy
            ? t('正在拉取指纹库…')
            : bankStatus?.ready
              ? t('已加载 {n} 个参考模型指纹', { n: bankStatus.model_count })
              : t('指纹库未就绪')}
        </span>
        {!hasResults ? (
          <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
            <button type='button' className='fc-btn is-sm is-pill' onClick={handleSelectAllVisible}>
              {t('全选可见')}
            </button>
            <button type='button' className='fc-btn is-sm is-pill' onClick={handleClearSelection}>
              {t('清空')}
            </button>
          </div>
        ) : (
          <span className='fc-mono' style={{ color: 'var(--fc-text-secondary)' }}>
            {t('完成 {ok} · 失败 {fail}', { ok: stats.ok, fail: stats.fail })}
            {stats.skipped > 0 ? ` · ${t('已跳过 {n} 个', { n: stats.skipped })}` : ''}
          </span>
        )}
      </div>
      {hasResults ? (
        <div className='fc-fp-meter'>
          <div className='fc-fp-meter-fill tone-primary' style={{ width: `${stats.pct}%` }} />
        </div>
      ) : null}
    </div>
  )

  const footer = (
    <div style={{ display: 'flex', gap: 8, width: '100%' }}>
      {running ? (
        <button type='button' className='fc-btn is-danger' style={{ flex: 1 }} onClick={() => abortBatch(false)}>
          <GlyphIcon name='stop' size={15} />
          <span>{t('中止检测')}</span>
        </button>
      ) : hasResults ? (
        <>
          <button
            type='button'
            className='fc-btn'
            onClick={() => {
              setHasResults(false)
              setResults({})
              setExpandedKey('')
            }}
          >
            {t('重选')}
          </button>
          {failedModels.length > 0 ? (
            <button
              type='button'
              className='fc-btn is-tonal'
              style={{ flex: 1 }}
              onClick={handleRetryFailed}
            >
              {t('重试失败 ({n})', { n: failedModels.length })}
            </button>
          ) : null}
          <button type='button' className='fc-btn is-primary' style={{ flex: 1 }} onClick={handleClose}>
            {t('完成')}
          </button>
        </>
      ) : (
        <>
          <button type='button' className='fc-btn' onClick={handleClose}>
            {t('关闭')}
          </button>
          <button
            type='button'
            className='fc-btn is-primary'
            style={{ flex: 1 }}
            disabled={!selectedCount || (!selectedKey && !fallbackKey)}
            onClick={handleStart}
          >
            <GlyphIcon name='fingerprint' size={16} />
            <span>{t('开始批量检测 ({n})', { n: selectedCount })}</span>
          </button>
        </>
      )}
    </div>
  )

  return (
    <BottomSheet
      open
      title={t('批量模型指纹检测')}
      onClose={handleClose}
      fixedHeader={fixedHeader}
      footer={footer}
    >
      {!hasResults ? (
        <CommonCard>
          <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
            <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
              {t('API Key')}
            </span>
            <PickerTrigger
              valueLabel={
                selectedKey
                  ? modelApiKeyLabel(selectedKey)
                  : keysLoading
                    ? t('正在读取 API Key…')
                    : fallbackKey
                      ? t('当前登录 API Key')
                      : ''
              }
              placeholder={t('请选择 API Key')}
              disabled={keysLoading || !apiKeys.length}
              onClick={() => setKeyPickerOpen(true)}
            />
          </div>

          <div style={{ display: 'grid', gridTemplateColumns: '1fr 1fr', gap: 10 }}>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
                {t('探测轮数')}
              </span>
              <ConnectedButtonGroup
                inCard
                options={getRoundOptions()}
                value={roundsKey}
                onChange={setRoundsKey}
              />
            </div>
            <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
              <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
                {t('并发数')}
              </span>
              <ConnectedButtonGroup
                inCard
                options={getConcOptions()}
                value={concKey}
                onChange={setConcKey}
              />
            </div>
          </div>

          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 8 }}>
              <span style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>{t('单轮超时（秒）')}</span>
              <input
                type='number'
                className='fc-input'
                style={{ width: 88, padding: '7px 10px' }}
                min={MIN_MOBILE_TIMEOUT_SECS}
                max={MAX_MOBILE_TIMEOUT_SECS}
                step={1}
                value={timeoutInput}
                onChange={e => setTimeoutInput(e.target.value)}
              />
            </div>
            <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
              <span style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{t('跳过非对话模型')}</span>
              <CommonSwitch checked={skipNonChat} onChange={setSkipNonChat} />
            </div>
          </div>
        </CommonCard>
      ) : null}

      {!hasResults ? (
        filteredModels.length === 0 ? (
          <EmptyBlock icon='cube' title={t('没有找到匹配的模型')} />
        ) : (
          filteredModels.map(m => {
            const key = rowKeyOf(m)
            const id = m.id || m.name || ''
            const checked = selectedKeys.has(key)
            const nonChat = isNonChatModel(m)
            return (
              <div
                key={key}
                className={`fc-fp-batch-row ${checked ? 'is-selected' : ''}`}
                role='button'
                tabIndex={0}
                onClick={() => toggleSelect(key)}
              >
                <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                  <button
                    type='button'
                    className={`fc-fp-checkbox ${checked ? 'is-checked' : ''}`}
                    aria-checked={checked}
                    role='checkbox'
                    onClick={e => {
                      e.stopPropagation()
                      toggleSelect(key)
                    }}
                  >
                    {checked ? <GlyphIcon name='check' size={13} /> : null}
                  </button>
                  <ProviderAvatar provider={m.provider} label={m.providerLabel} size={30} />
                  <div style={{ minWidth: 0, flex: 1 }}>
                    <div
                      className='fc-mono'
                      style={{
                        fontSize: 13,
                        fontWeight: 700,
                        overflow: 'hidden',
                        textOverflow: 'ellipsis',
                        whiteSpace: 'nowrap',
                      }}
                    >
                      {id}
                    </div>
                    <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)' }}>
                      {providerDisplayName(m.provider, m.providerLabel)}
                    </div>
                  </div>
                  {nonChat ? <TonalChip>{t('非对话')}</TonalChip> : null}
                </div>
              </div>
            )
          })
        )
      ) : filteredResultsTargets.length === 0 ? (
        <EmptyBlock icon='search' title={t('没有匹配的选项')} />
      ) : (
        filteredResultsTargets.map(m => {
          const key = rowKeyOf(m)
          const id = m.id || m.name || ''
          const st = results[key]
          const isExpanded = expandedKey === key
          const verdictMeta = st?.verdict ? fingerprintVerdictMeta(st.verdict) : null
          return (
            <div
              key={key}
              className='fc-fp-batch-row'
              onClick={() => setExpandedKey(curr => (curr === key ? '' : key))}
              role='button'
              tabIndex={0}
            >
              <div style={{ display: 'flex', alignItems: 'center', gap: 10 }}>
                <ProviderAvatar provider={m.provider} label={m.providerLabel} size={30} />
                <div style={{ minWidth: 0, flex: 1 }}>
                  <div
                    className='fc-mono'
                    style={{
                      fontSize: 13,
                      fontWeight: 700,
                      overflow: 'hidden',
                      textOverflow: 'ellipsis',
                      whiteSpace: 'nowrap',
                    }}
                  >
                    {id}
                  </div>
                  <div style={{ fontSize: 11.5, color: 'var(--fc-text-secondary)' }}>
                    {providerDisplayName(m.provider, m.providerLabel)}
                    {st?.status === 'done' && st.topModel ? ` · ${st.topModel}` : ''}
                  </div>
                </div>
                {st?.status === 'running' ? (
                  <TonalChip tone='primary'>
                    {t('{done}/{total} 轮', { done: st.round || 0, total: st.totalRounds || Number(roundsKey) })}
                  </TonalChip>
                ) : st?.status === 'queued' ? (
                  <TonalChip>{t('排队中')}</TonalChip>
                ) : st?.status === 'skipped' ? (
                  <TonalChip>{t('已跳过')}</TonalChip>
                ) : verdictMeta ? (
                  <TonalChip tone={verdictMeta.tone}>
                    {verdictMeta.label}
                    {typeof st?.probability === 'number' ? ` ${Math.round(st.probability * 100)}%` : ''}
                  </TonalChip>
                ) : null}
              </div>

              {isExpanded && (st?.summary || st?.candidates?.length) ? (
                <div className='fc-inner-block' style={{ fontSize: 12 }}>
                  {st.summary ? (
                    <div style={{ color: st.status === 'fail' ? 'var(--fc-danger)' : 'var(--fc-text-secondary)' }}>
                      {st.summary}
                    </div>
                  ) : null}
                  {st.candidates?.length ? (
                    <div style={{ display: 'flex', flexDirection: 'column', gap: 4, marginTop: 6 }}>
                      {st.candidates.map((cand, idx) => (
                        <div key={cand.model} style={{ display: 'flex', justifyContent: 'space-between', gap: 8 }}>
                          <span className='fc-mono'>#{idx + 1} {cand.model}</span>
                          <span className='fc-mono'>{cand.share}%</span>
                        </div>
                      ))}
                    </div>
                  ) : null}
                </div>
              ) : null}
            </div>
          )
        })
      )}

      <PickerSheet
        open={keyPickerOpen}
        title={t('选择 API Key')}
        options={keyOptions}
        value={apiKeyId}
        onSelect={next => {
          setApiKeyId(next)
          saveRememberedModelTestKeyId(next)
        }}
        onClose={() => setKeyPickerOpen(false)}
      />
    </BottomSheet>
  )
}
