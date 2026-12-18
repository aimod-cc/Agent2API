import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import * as React from 'react'
import { renderToStaticMarkup } from 'react-dom/server'
import {
  __resetFingerprintStoreForTest,
  clearLastFingerprint,
  isFingerprintStale,
  loadPersistedFingerprints,
  setFingerprintBankBuiltAt,
  setLastFingerprint,
  useLastFingerprint,
  type LastFingerprintBadge,
  type SavedFingerprintRecord,
} from './model-fingerprint-store'

function readBadge(provider: string, modelId: string): LastFingerprintBadge | undefined {
  let captured: LastFingerprintBadge | undefined
  function Probe() {
    captured = useLastFingerprint(provider, modelId)
    return null
  }
  renderToStaticMarkup(React.createElement(Probe))
  return captured
}

describe('model-fingerprint-store persistence', () => {
  const getFingerprintRecords = vi.fn<() => Promise<{ records: SavedFingerprintRecord[] }>>()
  const saveFingerprintRecord = vi.fn<(payload: SavedFingerprintRecord) => Promise<{ ok: boolean }>>()
  const deleteFingerprintRecord = vi.fn<(payload: { provider: string; model: string }) => Promise<{ ok: boolean; deleted: boolean }>>()

  beforeEach(() => {
    __resetFingerprintStoreForTest()
    getFingerprintRecords.mockReset()
    saveFingerprintRecord.mockReset().mockResolvedValue({ ok: true })
    deleteFingerprintRecord.mockReset().mockResolvedValue({ ok: true, deleted: true })
    ;(globalThis as unknown as { window?: unknown }).window = {
      workbuddyDesktop: {
        getFingerprintRecords,
        saveFingerprintRecord,
        deleteFingerprintRecord,
      },
    }
  })

  afterEach(() => {
    delete (globalThis as unknown as { window?: unknown }).window
  })

  it('loads persisted fingerprint records and skips error verdicts', async () => {
    getFingerprintRecords.mockResolvedValue({
      records: [
        {
          provider: 'workbuddy',
          model: 'claude-opus-4-6',
          verdict: 'match',
          top_model: 'Claude Opus 4.6',
          probability: 0.96,
          summary: '与标称一致',
          bank_built_at: '2026-12-10T00:00:00Z',
          updated_at_ms: 1765324800000,
        },
        {
          provider: 'workbuddy',
          model: 'bad-model',
          verdict: 'error',
          summary: 'timeout',
        },
      ],
    })

    await loadPersistedFingerprints()

    const saved = readBadge('workbuddy', 'claude-opus-4-6')
    expect(saved?.verdict).toBe('match')
    expect(saved?.topModel).toBe('Claude Opus 4.6')
    expect(saved?.probability).toBe(0.96)
    expect(saved?.bankBuiltAt).toBe('2026-12-10T00:00:00Z')
    expect(readBadge('workbuddy', 'bad-model')).toBeUndefined()
  })

  it('persists new probe results, overwrites on re-probe, and never overwrites on error', () => {
    setLastFingerprint('workbuddy', 'claude-sonnet-4-6', {
      verdict: 'match',
      topModel: 'Claude Sonnet 4.6',
      probability: 0.91,
      summary: '首测一致',
      bankBuiltAt: '2026-12-10T00:00:00Z',
    })
    expect(saveFingerprintRecord).toHaveBeenCalledTimes(1)

    // 探测失败/超时不会覆盖已有标记，也不会发写入请求
    setLastFingerprint('workbuddy', 'claude-sonnet-4-6', {
      verdict: 'error',
      topModel: '',
      probability: null,
      summary: '请求超时',
    })
    expect(saveFingerprintRecord).toHaveBeenCalledTimes(1)
    expect(readBadge('workbuddy', 'claude-sonnet-4-6')?.verdict).toBe('match')

    // 再次成功探测会覆盖旧标记
    setLastFingerprint('workbuddy', 'claude-sonnet-4-6', {
      verdict: 'mismatch',
      topModel: 'GLM-4.7',
      probability: 0.88,
      summary: '疑似替换',
      bankBuiltAt: '2026-12-15T00:00:00Z',
    })
    expect(saveFingerprintRecord).toHaveBeenCalledTimes(2)
    expect(readBadge('workbuddy', 'claude-sonnet-4-6')?.verdict).toBe('mismatch')
    expect(readBadge('workbuddy', 'claude-sonnet-4-6')?.topModel).toBe('GLM-4.7')
  })

  it('clears persisted fingerprint when explicitly requested', async () => {
    setLastFingerprint('workbuddy', 'gpt-5', {
      verdict: 'blind',
      topModel: 'GPT-5',
      probability: 0.93,
      summary: '盲测完成',
    })
    expect(readBadge('workbuddy', 'gpt-5')).toBeDefined()

    const deleted = await clearLastFingerprint('workbuddy', 'gpt-5')
    expect(deleted).toBe(true)
    expect(deleteFingerprintRecord).toHaveBeenCalledWith({ provider: 'workbuddy', model: 'gpt-5' })
    expect(readBadge('workbuddy', 'gpt-5')).toBeUndefined()
  })

  it('flags stale badges when reference bank updates without discarding them', () => {
    setLastFingerprint('workbuddy', 'claude-opus-4-6', {
      verdict: 'match',
      topModel: 'Claude Opus 4.6',
      probability: 0.95,
      summary: '指纹一致',
      bankBuiltAt: '2026-12-10T00:00:00Z',
    })
    setFingerprintBankBuiltAt('2026-12-10T00:00:00Z')
    expect(isFingerprintStale(readBadge('workbuddy', 'claude-opus-4-6'))).toBe(false)

    setFingerprintBankBuiltAt('2026-12-17T00:00:00Z')
    const badge = readBadge('workbuddy', 'claude-opus-4-6')
    expect(badge?.verdict).toBe('match')
    expect(isFingerprintStale(badge)).toBe(true)
  })
})
