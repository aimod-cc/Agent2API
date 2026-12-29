import { useCallback, useEffect, useMemo, useRef, useState } from 'react'
import { fetchAccounts, testModelOnline, type Account, type ManageModel } from '../core/api'
import { t } from '../core/i18n'
import {
  analyzeFingerprint,
  clearLastFingerprint,
  DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS,
  fetchFingerprintStatus,
  fingerprintVerdictMeta,
  formatBuiltDate,
  generateFingerprintChallenges,
  isFingerprintStale,
  MAX_FINGERPRINT_ATTEMPTS,
  MAX_MOBILE_TIMEOUT_SECS,
  MIN_MOBILE_TIMEOUT_SECS,
  newTestId,
  REF_UNSET,
  refreshFingerprintBank,
  setFingerprintBankBuiltAt,
  setLastFingerprint,
  terminateModelTestRequest,
  useLastFingerprint,
  type FingerprintAnalysis,
  type FingerprintBankStatus,
  type FingerprintRoundRecord,
  type ModelApiKey,
} from '../core/model-fingerprint'
import { store, useStore } from '../core/store'
import {
  CommonCard,
  CommonSwitch,
  ConnectedButtonGroup,
  TonalChip,
} from '../ui/components'
import { GlyphIcon } from '../ui/icons'
import { PickerSheet, PickerTrigger, type PickerOption } from '../ui/pickers'
import {
  ModelFingerprintErrorCard,
  ModelFingerprintResultCard,
  ModelFingerprintRunningCard,
} from './ModelFingerprintResultCard'

type ChatProtocol = 'chat_completions' | 'responses' | 'anthropic' | 'gemini'

const CHAT_PROTOCOLS: ReadonlyArray<{ id: ChatProtocol; label: string }> = [
  { id: 'chat_completions', label: 'OpenAI Chat' },
  { id: 'responses', label: 'Responses' },
  { id: 'anthropic', label: 'Anthropic' },
  { id: 'gemini', label: 'Gemini' },
]

const getRoundOptions = (): ReadonlyArray<{ id: '1' | '2' | '3'; label: string }> => [
  { id: '1', label: t('1 轮快速') },
  { id: '2', label: t('2 轮标准') },
  { id: '3', label: t('3 轮精准') },
]

const AUTO_ACCOUNT = '__auto__'

function accountDisplayLabel(account: Account): string {
  return String(account.displayName || account.name || account.nickname || account.email || account.id)
}

export function ModelFingerprintPanel({
  model,
  selectedKey,
  keyAllowed,
  hasFallbackKey,
  apiKeyField,
}: {
  model: ManageModel
  selectedKey: ModelApiKey | null
  keyAllowed: boolean
  hasFallbackKey: boolean
  apiKeyField: React.ReactNode
}) {
  const { session } = useStore()
  const modelId = model.id || model.name || ''
  const provider = model.provider || ''
  const savedFingerprint = useLastFingerprint(provider, modelId)

  const [protocol, setProtocol] = useState<ChatProtocol>('chat_completions')
  const [probeRoundsKey, setProbeRoundsKey] = useState<'1' | '2' | '3'>('3')
  const [refModel, setRefModel] = useState<string>(REF_UNSET)
  const [refPickerOpen, setRefPickerOpen] = useState(false)
  const [accountId, setAccountId] = useState<string>(AUTO_ACCOUNT)
  const [accountPickerOpen, setAccountPickerOpen] = useState(false)
  const [accounts, setAccounts] = useState<Account[]>(() => session?.accounts?.accounts || [])
  const [timeoutInput, setTimeoutInput] = useState(String(DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS))
  const [stream, setStream] = useState(true)

  const [bankStatus, setBankStatus] = useState<FingerprintBankStatus | null>(null)
  const [sampleProbe, setSampleProbe] = useState('')
  const [probePreviewOpen, setProbePreviewOpen] = useState(false)
  const [bankBusy, setBankBusy] = useState(false)
  const bankAutoFetchedRef = useRef(false)

  const [running, setRunning] = useState(false)
  const [supplementing, setSupplementing] = useState(false)
  const [startedAt, setStartedAt] = useState(0)
  const [now, setNow] = useState(0)
  const [completedRounds, setCompletedRounds] = useState(0)
  const [totalRounds, setTotalRounds] = useState(3)
  const [phaseText, setPhaseText] = useState('')
  const [rounds, setRounds] = useState<FingerprintRoundRecord[]>([])
  const [analysis, setAnalysis] = useState<FingerprintAnalysis | null>(null)
  const [error, setError] = useState('')
  const [errorStatus, setErrorStatus] = useState<number | undefined>(undefined)
  const [detailExpanded, setDetailExpanded] = useState(false)

  const abortRef = useRef<AbortController | null>(null)
  const activeTestIdRef = useRef('')
  const runSeqRef = useRef(0)

  const stopActiveRun = useCallback((silent = false) => {
    runSeqRef.current += 1
    abortRef.current?.abort()
    abortRef.current = null
    const inflightId = activeTestIdRef.current
    activeTestIdRef.current = ''
    if (inflightId) void terminateModelTestRequest(inflightId)
    setRunning(false)
    setSupplementing(false)
    if (!silent) store.toast(t('已中止指纹检测'), 'info')
  }, [])

  useEffect(() => {
    return () => {
      stopActiveRun(true)
    }
  }, [stopActiveRun])

  useEffect(() => {
    stopActiveRun(true)
    setRefModel(REF_UNSET)
    setAccountId(AUTO_ACCOUNT)
    setRounds([])
    setAnalysis(null)
    setError('')
    setErrorStatus(undefined)
    setCompletedRounds(0)
    setDetailExpanded(false)
  }, [provider, modelId, stopActiveRun])

  useEffect(() => {
    if (!running && !supplementing) return
    setNow(Date.now())
    const timer = window.setInterval(() => setNow(Date.now()), 200)
    return () => window.clearInterval(timer)
  }, [running, supplementing])

  useEffect(() => {
    const ac = new AbortController()
    fetchAccounts(ac.signal)
      .then(res => {
        if (!ac.signal.aborted && Array.isArray(res?.accounts)) {
          setAccounts(res.accounts)
        }
      })
      .catch(() => {})
    return () => ac.abort()
  }, [provider])

  useEffect(() => {
    const ac = new AbortController()
    let alive = true
    void (async () => {
      try {
        const res = await fetchFingerprintStatus(ac.signal)
        if (!alive || !res) return
        if (res.status) {
          setBankStatus(res.status)
          setFingerprintBankBuiltAt(res.status.built_at)
        }
        if (res.sample_probe) setSampleProbe(res.sample_probe)
        if (res.status && !res.status.ready && !bankAutoFetchedRef.current) {
          bankAutoFetchedRef.current = true
          setBankBusy(true)
          try {
            const refreshed = await refreshFingerprintBank()
            if (!alive || !refreshed) return
            if (refreshed.status) {
              setBankStatus(refreshed.status)
              setFingerprintBankBuiltAt(refreshed.status.built_at)
            }
            if (refreshed.sample_probe) setSampleProbe(refreshed.sample_probe)
          } finally {
            if (alive) setBankBusy(false)
          }
        }
      } catch {
        // 状态读取失败时留给用户手动重试
      }
    })()
    return () => {
      alive = false
      ac.abort()
    }
  }, [])

  const handleRefreshBank = async () => {
    if (bankBusy) return
    setBankBusy(true)
    try {
      const res = await refreshFingerprintBank()
      if (res?.status) {
        setBankStatus(res.status)
        setFingerprintBankBuiltAt(res.status.built_at)
      }
      if (res?.sample_probe) setSampleProbe(res.sample_probe)
      if (res?.status?.ready) {
        store.toast(res.message || t('本地指纹库已就绪'), 'success')
      } else {
        store.toast(res?.message || t('拉取指纹参考库失败'), 'danger')
      }
    } catch (err) {
      store.toast(err instanceof Error ? err.message : t('拉取指纹参考库失败'), 'danger')
    } finally {
      setBankBusy(false)
    }
  }

  const usableAccounts = useMemo(
    () =>
      accounts.filter(
        acc =>
          (acc.provider || '') === provider
          && acc.enabled !== false
          && acc.available !== false,
      ),
    [accounts, provider],
  )

  const accountOptions: PickerOption[] = useMemo(
    () => [
      { value: AUTO_ACCOUNT, label: t('自动选择账号') },
      ...usableAccounts.map(acc => ({
        value: acc.id,
        label: accountDisplayLabel(acc),
        subtitle: acc.email && acc.email !== accountDisplayLabel(acc) ? acc.email : undefined,
      })),
    ],
    [usableAccounts],
  )

  const selectedAccountLabel = useMemo(() => {
    if (accountId === AUTO_ACCOUNT) return t('自动选择账号')
    const found = usableAccounts.find(acc => acc.id === accountId)
    return found ? accountDisplayLabel(found) : t('自动选择账号')
  }, [accountId, usableAccounts])

  const bankModels = bankStatus?.models ?? []
  const refOptions: PickerOption[] = useMemo(
    () => [
      { value: REF_UNSET, label: t('暂不指定（盲测）') },
      ...bankModels.map(item => ({
        value: item.id,
        label: item.display_name || item.id,
        subtitle: [item.family_name, item.id].filter(Boolean).join(' · '),
      })),
    ],
    [bankModels],
  )

  const selectedRefLabel = useMemo(() => {
    if (refModel === REF_UNSET) return t('暂不指定（盲测）')
    return bankModels.find(item => item.id === refModel)?.display_name || refModel
  }, [bankModels, refModel])

  const parseTimeoutSecs = (): number | null => {
    const trimmed = timeoutInput.trim()
    if (!trimmed) return DEFAULT_MOBILE_FINGERPRINT_TIMEOUT_SECS
    const value = Number(trimmed)
    if (!Number.isInteger(value) || value < MIN_MOBILE_TIMEOUT_SECS || value > MAX_MOBILE_TIMEOUT_SECS) {
      return null
    }
    return value
  }

  const sendProbe = async (
    round: number,
    challenge: FingerprintRoundRecord['challenge'],
    timeoutSecs: number,
    signal: AbortSignal,
  ): Promise<{ ok: boolean; record: FingerprintRoundRecord; status?: number; error?: string }> => {
    const started = Date.now()
    const testId = newTestId()
    activeTestIdRef.current = testId
    try {
      const res = await testModelOnline(
        {
          provider,
          model: modelId,
          ...(accountId !== AUTO_ACCOUNT ? { account_id: accountId } : {}),
          prompt: challenge.prompt,
          system_prompt: '',
          reasoning: '',
          stream,
          protocol,
          timeout_secs: timeoutSecs,
          test_id: testId,
        },
        {
          signal,
          ...(selectedKey?.key ? { apiKey: selectedKey.key } : {}),
        },
      )
      const status = Number(res?.status) || 0
      const ok = !res?.error && status >= 200 && status < 300
      const tokens =
        Number(res?.total_tokens)
        || (Number(res?.prompt_tokens) || 0) + (Number(res?.completion_tokens) || 0)
        || Number(res?.usage?.totalTokens)
        || 0
      return {
        ok,
        status,
        error: ok ? undefined : (res?.error || t('上游返回 HTTP {status}', { status })),
        record: {
          round,
          challenge,
          text: String(res?.reply ?? res?.content ?? ''),
          durationMs: Number(res?.duration_ms ?? res?.durationMs) || (Date.now() - started),
          ttfbMs: res?.ttfb_ms ?? res?.firstByteMs ?? null,
          tokens,
          status,
          error: ok ? undefined : (res?.error || `HTTP ${status}`),
        },
      }
    } catch (err) {
      if (signal.aborted || (err instanceof DOMException && err.name === 'AbortError')) {
        throw err
      }
      const msg = err instanceof Error ? err.message : String(err)
      return {
        ok: false,
        error: msg,
        record: {
          round,
          challenge,
          text: '',
          durationMs: Date.now() - started,
          tokens: 0,
          error: msg,
        },
      }
    } finally {
      if (activeTestIdRef.current === testId) activeTestIdRef.current = ''
    }
  }

  const persistAnalysis = (result: FingerprintAnalysis, builtAt?: string | null) => {
    setLastFingerprint(provider, modelId, {
      verdict: result.verdict,
      topModel: result.prediction_name || result.prediction,
      probability: result.probability,
      summary: result.summary,
      referenceModel: result.reference_model ?? (refModel === REF_UNSET ? null : refModel),
      bankBuiltAt: result.bank_built_at || builtAt || bankStatus?.built_at || '',
    })
  }

  const handleStart = async () => {
    if (!modelId || !provider || running || supplementing) return
    if (!selectedKey && !hasFallbackKey) {
      store.toast(t('请先选择一把 API Key'), 'danger')
      return
    }
    if (selectedKey && !keyAllowed) {
      store.toast(t('所选 API Key 无权调用此模型或提供商'), 'danger')
      return
    }
    const timeoutSecs = parseTimeoutSecs()
    if (timeoutSecs === null) {
      store.toast(
        t('超时时间需填写 {min}～{max} 之间的整数（秒）', {
          min: MIN_MOBILE_TIMEOUT_SECS,
          max: MAX_MOBILE_TIMEOUT_SECS,
        }),
        'danger',
      )
      return
    }

    const roundCount = Number(probeRoundsKey)
    const seq = ++runSeqRef.current
    const ac = new AbortController()
    abortRef.current = ac

    setRunning(true)
    setStartedAt(Date.now())
    setNow(Date.now())
    setTotalRounds(roundCount)
    setCompletedRounds(0)
    setPhaseText(t('正在准备指纹探针…'))
    setRounds([])
    setAnalysis(null)
    setError('')
    setErrorStatus(undefined)
    setDetailExpanded(false)

    try {
      const gen = await generateFingerprintChallenges({ count: roundCount })
      if (seq !== runSeqRef.current || ac.signal.aborted) return
      const challenges = gen?.challenges || []
      if (!challenges.length) throw new Error(t('未能生成指纹探针'))

      const records: FingerprintRoundRecord[] = []
      let firstErr = ''
      let firstErrStatus: number | undefined

      for (let i = 0; i < challenges.length; i += 1) {
        if (seq !== runSeqRef.current || ac.signal.aborted) return
        const challenge = challenges[i]
        setPhaseText(
          t('正在发送探针 {cur}/{total}（{lang} · {n} 整数）…', {
            cur: i + 1,
            total: challenges.length,
            lang: challenge.lang,
            n: challenge.expected_count,
          }),
        )
        const probeRes = await sendProbe(i + 1, challenge, timeoutSecs, ac.signal)
        if (seq !== runSeqRef.current || ac.signal.aborted) return
        records.push(probeRes.record)
        if (!probeRes.ok && !firstErr) {
          firstErr = probeRes.error || ''
          firstErrStatus = probeRes.status
        }
        setCompletedRounds(i + 1)
        setRounds([...records])
        if (
          !probeRes.ok
          && i === 0
          && (probeRes.status === 429 || probeRes.status === 401 || probeRes.status === 403 || probeRes.status === 404)
        ) {
          setError(probeRes.error || t('上游没有返回有效回复'))
          setErrorStatus(probeRes.status)
          return
        }
      }

      const succeeded = records.filter(r => !r.error && r.text.trim().length > 0)
      if (!succeeded.length) {
        setError(firstErr || t('所有探针轮次均未返回有效正文'))
        setErrorStatus(firstErrStatus)
        return
      }

      setPhaseText(t('探针全部返回，正在本地比对指纹库…'))
      const analyzed = await analyzeFingerprint({
        outputs: records.map(r => ({ text: r.text, expected_count: r.challenge.expected_count })),
        reference_model: refModel === REF_UNSET ? null : refModel,
      })
      if (seq !== runSeqRef.current || ac.signal.aborted) return
      if (analyzed?.status) {
        setBankStatus(analyzed.status)
        setFingerprintBankBuiltAt(analyzed.status.built_at)
      }
      if (!analyzed?.analysis) throw new Error(t('指纹评分返回为空'))
      setAnalysis(analyzed.analysis)
      persistAnalysis(analyzed.analysis, analyzed.status?.built_at)
    } catch (err) {
      if (seq !== runSeqRef.current || ac.signal.aborted || (err instanceof DOMException && err.name === 'AbortError')) {
        return
      }
      setError(err instanceof Error ? err.message : String(err))
    } finally {
      if (seq === runSeqRef.current) {
        setRunning(false)
        abortRef.current = null
      }
    }
  }

  const handleSupplement = async () => {
    if (!analysis?.can_supplement || running || supplementing || rounds.length >= MAX_FINGERPRINT_ATTEMPTS) return
    const timeoutSecs = parseTimeoutSecs()
    if (timeoutSecs === null) {
      store.toast(
        t('超时时间需填写 {min}～{max} 之间的整数（秒）', {
          min: MIN_MOBILE_TIMEOUT_SECS,
          max: MAX_MOBILE_TIMEOUT_SECS,
        }),
        'danger',
      )
      return
    }
    const seq = ++runSeqRef.current
    const ac = new AbortController()
    abortRef.current = ac
    setSupplementing(true)
    setStartedAt(Date.now())
    setNow(Date.now())
    const nextRoundNo = rounds.length + 1
    setPhaseText(t('补测第 {n} 轮…', { n: nextRoundNo }))

    try {
      const usedLengths = rounds.map(r => r.challenge.expected_count)
      const gen = await generateFingerprintChallenges({ count: 1, used_lengths: usedLengths })
      if (seq !== runSeqRef.current || ac.signal.aborted) return
      const challenge = gen?.challenges?.[0]
      if (!challenge) throw new Error(t('未能生成补充探针'))

      const probeRes = await sendProbe(nextRoundNo, challenge, timeoutSecs, ac.signal)
      if (seq !== runSeqRef.current || ac.signal.aborted) return
      const mergedRounds = [...rounds, probeRes.record]

      const analyzed = await analyzeFingerprint({
        outputs: mergedRounds.map(r => ({ text: r.text, expected_count: r.challenge.expected_count })),
        reference_model: refModel === REF_UNSET ? null : refModel,
      })
      if (seq !== runSeqRef.current || ac.signal.aborted) return
      if (analyzed?.status) {
        setBankStatus(analyzed.status)
        setFingerprintBankBuiltAt(analyzed.status.built_at)
      }
      if (!analyzed?.analysis) throw new Error(t('补测评分返回为空'))

      setRounds(mergedRounds)
      setTotalRounds(mergedRounds.length)
      setCompletedRounds(mergedRounds.length)
      setAnalysis(analyzed.analysis)
      persistAnalysis(analyzed.analysis, analyzed.status?.built_at)

      const newDiag = analyzed.analysis.diagnostics[mergedRounds.length - 1]
      if (probeRes.record.error) {
        store.toast(t('第 {n} 轮补测失败：{error}', { n: nextRoundNo, error: probeRes.record.error }), 'danger')
      } else if (!newDiag?.accepted) {
        store.toast(
          t('第 {n} 轮补测有效数字不足，未计入（当前有效 {used}/3 轮）', {
            n: nextRoundNo,
            used: analyzed.analysis.used_outputs,
          }),
          'danger',
        )
      } else {
        store.toast(t('已完成第 {n} 轮补测，指纹结论已更新', { n: nextRoundNo }), 'success')
      }
    } catch (err) {
      if (seq !== runSeqRef.current || ac.signal.aborted || (err instanceof DOMException && err.name === 'AbortError')) {
        return
      }
      store.toast(err instanceof Error ? err.message : String(err), 'danger')
    } finally {
      if (seq === runSeqRef.current) {
        setSupplementing(false)
        abortRef.current = null
      }
    }
  }

  const totalDurationMs = rounds.reduce((sum, item) => sum + (item.durationMs || 0), 0)
  const savedMeta = savedFingerprint ? fingerprintVerdictMeta(savedFingerprint.verdict) : null
  const savedStale = savedFingerprint ? isFingerprintStale(savedFingerprint, bankStatus?.built_at) : false

  return (
    <>
      {savedFingerprint && savedMeta ? (
        <CommonCard>
          <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
            <div style={{ display: 'flex', alignItems: 'center', gap: 6, flexWrap: 'wrap' }}>
              <span style={{ fontSize: 12.5, fontWeight: 700 }}>{t('已固化指纹')}</span>
              <TonalChip tone={savedMeta.tone}>{savedMeta.label}</TonalChip>
              {typeof savedFingerprint.probability === 'number' ? (
                <span className='fc-mono' style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>
                  {Math.round(savedFingerprint.probability * 100)}%
                </span>
              ) : null}
            </div>
            <button
              type='button'
              className='fc-btn is-sm is-pill'
              onClick={() => {
                void clearLastFingerprint(provider, modelId).then(ok => {
                  store.toast(
                    ok ? t('已清除该模型的指纹标记') : t('清除指纹标记失败，请稍后重试'),
                    ok ? 'success' : 'danger',
                  )
                })
              }}
            >
              {t('清除标记')}
            </button>
          </div>
          {savedFingerprint.topModel ? (
            <div className='fc-mono' style={{ fontSize: 12.5, color: 'var(--fc-text)' }}>
              {savedFingerprint.topModel}
              <span style={{ color: 'var(--fc-text-tertiary)', marginLeft: 8 }}>{savedFingerprint.at}</span>
            </div>
          ) : null}
          {savedFingerprint.summary ? (
            <div style={{ fontSize: 12, color: 'var(--fc-text-secondary)' }}>{savedFingerprint.summary}</div>
          ) : null}
          {savedStale ? (
            <div style={{ fontSize: 12, color: 'var(--fc-warning)' }}>
              {t('指纹参考库已更新，当前仍保留旧标记，可按需重新探测以刷新。')}
            </div>
          ) : null}
        </CommonCard>
      ) : null}

      <CommonCard>
        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 8, flexWrap: 'wrap' }}>
          <div style={{ minWidth: 0, flex: 1, fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>
            {bankBusy ? (
              t('正在准备本地指纹库（lmfpd）…')
            ) : bankStatus?.ready ? (
              <>
                {t('本地指纹库：')}<strong style={{ color: 'var(--fc-text)' }}>lmfpd</strong>
                {t('（{n} 个基准模型{date}）', {
                  n: bankStatus.model_count,
                  date: formatBuiltDate(bankStatus.built_at) ? ` · ${formatBuiltDate(bankStatus.built_at)}` : '',
                })}
              </>
            ) : (
              t('本地指纹库尚未下载（首次检测时自动获取，也可立即下载）')
            )}
          </div>
          <div style={{ display: 'flex', alignItems: 'center', gap: 6 }}>
            {sampleProbe ? (
              <button
                type='button'
                className='fc-btn is-sm is-pill'
                onClick={() => setProbePreviewOpen(open => !open)}
              >
                {probePreviewOpen ? t('收起探针示例') : t('查看探针示例')}
              </button>
            ) : null}
            <button
              type='button'
              className='fc-btn is-tonal is-sm is-pill'
              disabled={bankBusy}
              onClick={() => void handleRefreshBank()}
            >
              {bankBusy ? t('同步中…') : bankStatus?.ready ? t('检查更新') : t('下载指纹库')}
            </button>
          </div>
        </div>
        {bankStatus?.error && !bankStatus.ready ? (
          <div style={{ fontSize: 12, color: 'var(--fc-danger)' }}>{bankStatus.error}</div>
        ) : null}
        {probePreviewOpen && sampleProbe ? (
          <div className='fc-inner-block' style={{ fontSize: 12 }}>
            <div style={{ fontWeight: 600, marginBottom: 4 }}>
              {t('随机整数探针示例（每轮从 5 种语言随机抽取）')}
            </div>
            <div className='fc-mono' style={{ fontSize: 11.5, wordBreak: 'break-word', whiteSpace: 'pre-wrap' }}>
              {sampleProbe}
            </div>
          </div>
        ) : null}
      </CommonCard>

      <CommonCard>
        {apiKeyField}

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
            {t('对话协议')}
          </span>
          <ConnectedButtonGroup
            inCard
            options={CHAT_PROTOCOLS}
            value={protocol}
            onChange={setProtocol}
          />
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
            {t('探测轮数')}
          </span>
          <ConnectedButtonGroup
            inCard
            options={getRoundOptions()}
            value={probeRoundsKey}
            onChange={setProbeRoundsKey}
          />
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
            {t('对照模型')}
          </span>
          <PickerTrigger
            valueLabel={selectedRefLabel}
            onClick={() => setRefPickerOpen(true)}
            ariaLabel={t('对照模型')}
          />
        </div>

        <div style={{ display: 'flex', flexDirection: 'column', gap: 6 }}>
          <span style={{ fontSize: 12, fontWeight: 600, color: 'var(--fc-text-secondary)' }}>
            {t('测试账号')}
          </span>
          <PickerTrigger
            valueLabel={selectedAccountLabel}
            onClick={() => setAccountPickerOpen(true)}
            ariaLabel={t('测试账号')}
          />
        </div>

        <div style={{ display: 'flex', alignItems: 'center', justifyContent: 'space-between', gap: 12 }}>
          <div style={{ display: 'flex', alignItems: 'center', gap: 8, flex: 1 }}>
            <span style={{ fontSize: 12.5, fontWeight: 600, color: 'var(--fc-text-secondary)', whiteSpace: 'nowrap' }}>
              {t('单轮超时（秒）')}
            </span>
            <input
              type='number'
              className='fc-input'
              style={{ width: 92, padding: '8px 10px' }}
              min={MIN_MOBILE_TIMEOUT_SECS}
              max={MAX_MOBILE_TIMEOUT_SECS}
              step={1}
              value={timeoutInput}
              onChange={e => setTimeoutInput(e.target.value)}
            />
          </div>
          <div style={{ display: 'inline-flex', alignItems: 'center', gap: 8 }}>
            <span style={{ fontSize: 12.5, color: 'var(--fc-text-secondary)' }}>{t('流式')}</span>
            <CommonSwitch checked={stream} onChange={setStream} />
          </div>
        </div>

        <div style={{ fontSize: 11.5, color: 'var(--fc-text-tertiary)' }}>
          {t('真实链路 · 每账号发 {n} 轮独立探针，本地算分不外传 · 日志带「测试」标记，不计报表', { n: probeRoundsKey })}
        </div>

        <div style={{ display: 'flex', gap: 8 }}>
          {running || supplementing ? (
            <button
              type='button'
              className='fc-btn is-danger'
              style={{ flex: 1 }}
              onClick={() => stopActiveRun(false)}
            >
              <GlyphIcon name='stop' size={15} />
              <span>{t('中止检测')}</span>
            </button>
          ) : (
            <button
              type='button'
              className='fc-btn is-primary'
              style={{ flex: 1 }}
              disabled={(!selectedKey && !hasFallbackKey) || (Boolean(selectedKey) && !keyAllowed)}
              onClick={() => void handleStart()}
            >
              <GlyphIcon name='fingerprint' size={16} />
              <span>{t('开始指纹检测')}</span>
            </button>
          )}
        </div>
      </CommonCard>

      {running ? (
        <ModelFingerprintRunningCard
          startedAt={startedAt}
          now={now}
          completedRounds={completedRounds}
          totalRounds={totalRounds}
          phaseText={phaseText}
        />
      ) : null}

      {!running && error ? (
        <ModelFingerprintErrorCard
          error={error}
          errorStatus={errorStatus}
          totalDurationMs={totalDurationMs}
        />
      ) : null}

      {!running && analysis ? (
        <ModelFingerprintResultCard
          provider={provider}
          modelId={modelId}
          protocol={protocol}
          accountLabel={selectedAccountLabel}
          analysis={analysis}
          rounds={rounds}
          supplementing={supplementing}
          detailExpanded={detailExpanded}
          onToggleDetail={() => setDetailExpanded(v => !v)}
          onSupplement={() => void handleSupplement()}
        />
      ) : null}

      <PickerSheet
        open={refPickerOpen}
        title={t('对照模型')}
        searchable
        searchPlaceholder={t('搜索模型…')}
        options={refOptions}
        value={refModel}
        onSelect={setRefModel}
        onClose={() => setRefPickerOpen(false)}
      />
      <PickerSheet
        open={accountPickerOpen}
        title={t('测试账号')}
        options={accountOptions}
        value={accountId}
        onSelect={setAccountId}
        onClose={() => setAccountPickerOpen(false)}
      />
    </>
  )
}
