import * as React from 'react'
import type { AccountListPage, AccountListQuery } from '../../../ui-shared/accounts-list'
import { accountDetailsCurrent, cachedAccount, queryAccountPage } from './accounts-list-api'
import { adoptAccountSorting } from './accounts-sort'
import { shared, type AccountRecord } from './accounts-shared'
import { getStore, patch } from './accounts-store'
import { mergeAccountPages, previewAccountPage, reflowAccountPage, type AccountListView } from './accounts-list-view'

type ListState = {
  key: string
  contentKey: string
  revision: unknown
  data: AccountListPage<AccountRecord> | null
  loading: boolean
  background: boolean
  error: string
}

export function useAccountsList(query: AccountListQuery, continuous: boolean, revision: unknown,
  view: AccountListView, balanceRevision = 0, recoveryRevision = 0) {
  const key = JSON.stringify({ ...query, continuous })
  const contentKey = JSON.stringify({ ...query, collapsed: undefined, offset: undefined, continuous })
  const [state, setState] = React.useState<ListState>({ key: '', contentKey: '', revision: null, data: null, loading: false, background: false, error: '' })
  const [listRetryTick, setListRetryTick] = React.useState(0)
  const [listResumeTick, setListResumeTick] = React.useState(0)
  const [detailResumeTick, setDetailResumeTick] = React.useState(0)
  const mounted = React.useRef(true)
  React.useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  const generation = React.useRef(0)
  const settledKeyRef = React.useRef('')
  const interruptedRef = React.useRef(false)
  const loadingMore = React.useRef(false)
  const pages = React.useRef(new Map<string, { revision: unknown; data: AccountListPage<AccountRecord> }>())
  const requestedSearch = React.useRef(query.q?.trim() || '')
  const current = React.useRef({ key, contentKey, query, state, view, revision })
  current.current = { key, contentKey, query, state, view, revision }

  const remember = React.useCallback((contentKey: string, page: AccountListPage<AccountRecord>) => {
    pages.current.delete(contentKey)
    pages.current.set(contentKey, { revision: current.current.revision, data: page })
    if (pages.current.size > 12) pages.current.delete(pages.current.keys().next().value!)
  }, [])

  const data = React.useMemo(() => {
    if (state.contentKey === contentKey && state.data && state.revision === revision
      && (!state.loading || state.key === key)) {
      return reflowAccountPage({ ...state.data, sorting: view.sorting || state.data.sorting }, query, continuous, view.snapshot)
    }
    const saved = pages.current.get(contentKey)
    return previewAccountPage(query, continuous, view, saved?.data || state.data,
      saved ? saved.revision === revision : state.revision === revision)
  }, [state.data, state.key, state.contentKey, state.revision, state.loading, key, contentKey, continuous, revision, view.snapshot, view.groups, view.counts, view.sorting])
  const visible = React.useRef(data)
  visible.current = data

  const detailEpoch = React.useRef(0)
  const inflightDetailIds = React.useRef(new Set<string>())
  const staleReadScope = React.useRef('')
  const staleReadIds = React.useRef(new Set<string>())
  const [detailErrorIds, setDetailErrorIds] = React.useState<ReadonlySet<string>>(() => new Set())
  const detailErrorIdsRef = React.useRef(detailErrorIds)
  detailErrorIdsRef.current = detailErrorIds
  const lastHandledRecovery = React.useRef(recoveryRevision)
  const pendingRecoveryClear = React.useRef(false)

  const clearDetailErrors = React.useCallback((ids: Iterable<string>) => {
    setDetailErrorIds(previous => {
      if (!previous.size) return previous
      const next = new Set(previous)
      let changed = false
      for (const id of ids) if (next.delete(id)) changed = true
      return changed ? next : previous
    })
  }, [])

  const markMissingAsErrors = React.useCallback((targetIds: readonly string[]) => {
    if (!targetIds.length) return
    const indexes = new Map((current.current.view.snapshot?.accounts || []).map(account => [account.id, account]))
    const stillMissing = new Set((visible.current?.accounts || [])
      .filter(account => !accountDetailsCurrent(indexes.get(account.id) || account))
      .map(account => account.id))
    setDetailErrorIds(previous => {
      let changed = false
      const next = new Set(previous)
      for (const id of targetIds) {
        if (stillMissing.has(id) && !next.has(id)) {
          next.add(id)
          changed = true
        }
      }
      return changed ? next : previous
    })
  }, [])

  React.useEffect(() => {
    const resumeIfVisible = () => {
      if (document.hidden || shared().wbApp?.currentPage !== 'accounts') return
      if (interruptedRef.current || current.current.state.key !== current.current.key) {
        interruptedRef.current = false
        setListResumeTick(tick => tick + 1)
        return
      }
      if (current.current.state.loading) return
      const indexes = new Map((current.current.view.snapshot?.accounts || []).map(account => [account.id, account]))
      const hasPending = (visible.current?.accounts || []).some(account =>
        !accountDetailsCurrent(indexes.get(account.id) || account)
        && !detailErrorIdsRef.current.has(account.id)
        && !inflightDetailIds.current.has(account.id)
        && !staleReadIds.current.has(account.id))
      if (hasPending) setDetailResumeTick(tick => tick + 1)
    }
    document.addEventListener('visibilitychange', resumeIfVisible)
    window.addEventListener('wb:page', resumeIfVisible)
    return () => {
      document.removeEventListener('visibilitychange', resumeIfVisible)
      window.removeEventListener('wb:page', resumeIfVisible)
    }
  }, [])

  React.useEffect(() => {
    if (shared().wbApp?.currentPage !== 'accounts' || document.hidden) {
      if (current.current.state.key !== key || current.current.state.loading) {
        interruptedRef.current = true
      }
      if (current.current.state.loading) {
        setState(previous => previous.loading ? { ...previous, loading: false, background: false } : previous)
      }
      return
    }
    interruptedRef.current = false
    const run = ++generation.current
    const search = query.q?.trim() || ''
    // 只有当前 key 已经完整拉取并落过服务端页时，才允许后续增量同步走 metadataOnly，避免首屏预览的未就绪行被当成已加载。
    const background = settledKeyRef.current === key && current.current.state.key === key && Boolean(current.current.state.data)
    // 切回页面时列表索引与余额快照常先后触发两次 revision 变更，短窗合并为一次查询。
    const delay = search && requestedSearch.current !== search ? 200 : background ? 120 : 0
    requestedSearch.current = search
    let runSettled = false
    setState({ key, contentKey, revision, data: visible.current, loading: true, background, error: '' })
    const timer = window.setTimeout(() => { void queryAccountPage({ ...query, metadataOnly: background }).then(first => {
      if (run !== generation.current) return
      runSettled = true
      settledKeyRef.current = key
      adoptAccountSorting(first.sorting)
      const snapshot = current.current.view.snapshot
      if (snapshot) shared().wbApp?.applyAccounts?.({ ...snapshot, summary: first.summary })
      if (getStore().listError) patch({ listError: '' })
      if (first.accounts.length) clearDetailErrors(first.accounts.map(account => account.id))
      setState(previous => {
        const data = background && visible.current
          ? reflowAccountPage({ ...first, accounts: visible.current.accounts }, query, continuous, current.current.view.snapshot)
          : mergeAccountPages(first, previous.key === key ? previous.data : null, continuous, current.current.view.snapshot)
        const previousAccounts = new Map((visible.current?.accounts || []).map(account => [account.id, account]))
        const stableAccounts = data.accounts.map(account => {
          const old = previousAccounts.get(account.id)
          return old && JSON.stringify(old) === JSON.stringify(account) ? old : account
        })
        remember(contentKey, { ...data, accounts: stableAccounts })
        return { key, contentKey, revision, data: { ...data, accounts: stableAccounts }, loading: false, background: false, error: '' }
      })
    }).catch(error => {
      if (run === generation.current) {
        runSettled = true
        setState(previous => ({ ...previous, key, loading: false, background: false, error: error instanceof Error ? error.message : String(error) }))
      }
    }) }, delay)
    return () => {
      generation.current++
      window.clearTimeout(timer)
      if (!runSettled) interruptedRef.current = true
    }
  }, [key, revision, balanceRevision, listRetryTick, listResumeTick, clearDetailErrors, remember])

  const fetchMissingDetails = React.useCallback((targetIds: string[]) => {
    const batch = targetIds.filter(id => !inflightDetailIds.current.has(id)).slice(0, 200)
    if (!batch.length) return
    const epoch = detailEpoch.current
    for (const id of batch) {
      inflightDetailIds.current.add(id)
      staleReadIds.current.add(id)
    }
    clearDetailErrors(batch)
    void queryAccountPage({ ids: batch, pageSize: 200 }).then(page => {
      if (!mounted.current || epoch !== detailEpoch.current) return
      const byId = new Map(page.accounts.map(account => [account.id, account]))
      if (byId.size) {
        clearDetailErrors(byId.keys())
        const indexes = new Map((current.current.view.snapshot?.accounts || []).map(account => [account.id, account]))
        patch({})
        setState(previous => {
          const nextContentKey = previous.data ? previous.contentKey : current.current.contentKey
          const base = previous.data || visible.current
          if (!base) return previous
          const source = nextContentKey === current.current.contentKey && visible.current
            ? visible.current.accounts
            : base.accounts
          let changed = false
          const accounts = source.map(account => {
            if (!byId.has(account.id)) return account
            changed = true
            const index = indexes.get(account.id)
            return index ? cachedAccount(index) : byId.get(account.id)!
          })
          if (!changed) return previous
          const data = { ...base, accounts }
          remember(nextContentKey, data)
          return {
            ...previous,
            key: previous.data ? previous.key : current.current.key,
            contentKey: nextContentKey,
            revision: previous.data ? previous.revision : current.current.revision,
            data,
          }
        })
      }
      // 未被本次返回覆盖或仍处于未就绪状态的账号，显式落入失败/超时态，避免停留在 staleReadIds 黑洞中永远挂起。
      const unresolved = batch.filter(id => {
        const got = byId.get(id)
        return !got || !accountDetailsCurrent(got)
      })
      if (unresolved.length) markMissingAsErrors(unresolved)
    }).catch(() => {
      if (!mounted.current || epoch !== detailEpoch.current) return
      markMissingAsErrors(batch)
    }).finally(() => {
      if (epoch !== detailEpoch.current) return
      for (const id of batch) inflightDetailIds.current.delete(id)
    })
  }, [clearDetailErrors, markMissingAsErrors, remember])

  // 手动「刷新」或实时连接断线重连后，清除此前的失败态并作废旧在途错误，统一重拉缺失详情。
  React.useEffect(() => {
    if (lastHandledRecovery.current === recoveryRevision) return
    lastHandledRecovery.current = recoveryRevision
    detailEpoch.current++
    inflightDetailIds.current.clear()
    staleReadIds.current.clear()
    if (current.current.state.error) {
      settledKeyRef.current = ''
      setListRetryTick(tick => tick + 1)
    }
    if (detailErrorIdsRef.current.size > 0) {
      pendingRecoveryClear.current = true
      setDetailErrorIds(new Set())
    }
  }, [recoveryRevision])

  React.useEffect(() => {
    if (pendingRecoveryClear.current) {
      if (detailErrorIds.size > 0) return
      pendingRecoveryClear.current = false
    }
    if (state.loading || state.key !== key || shared().wbApp?.currentPage !== 'accounts' || document.hidden) return
    const scope = `${generation.current}:${recoveryRevision}`
    if (staleReadScope.current !== scope) {
      staleReadScope.current = scope
      staleReadIds.current.clear()
    }
    const indexes = new Map((current.current.view.snapshot?.accounts || []).map(account => [account.id, account]))
    const ids = visible.current?.accounts
      .filter(account => !accountDetailsCurrent(indexes.get(account.id) || account)
        && !detailErrorIds.has(account.id)
        && !inflightDetailIds.current.has(account.id)
        && !staleReadIds.current.has(account.id))
      .map(account => account.id) || []
    if (!ids.length) return
    if (state.error) {
      markMissingAsErrors(ids)
      return
    }
    fetchMissingDetails(ids)
  }, [data?.accounts, state.loading, state.error, revision, detailErrorIds, recoveryRevision, detailResumeTick, fetchMissingDetails, markMissingAsErrors])

  const retryDetails = React.useCallback((ids?: readonly string[]) => {
    const target = ids?.length ? [...ids] : [...detailErrorIdsRef.current]
    if (!target.length) return
    for (const id of target) staleReadIds.current.delete(id)
    fetchMissingDetails(target)
  }, [fetchMissingDetails])

  const loadMore = React.useCallback(async () => {
    const { key, contentKey, query, state } = current.current
    const page = state.data
    if (!continuous || loadingMore.current || shared().wbApp?.currentPage !== 'accounts' || document.hidden || state.loading || state.key !== key || !page || page.accounts.length >= page.displayTotal || page.offset >= page.displayTotal) return
    loadingMore.current = true
    const run = generation.current
    try {
      const next = await queryAccountPage({ ...query, offset: page.offset })
      if (run !== generation.current || current.current.key !== key) return
      if (getStore().listError) patch({ listError: '' })
      if (next.accounts.length) clearDetailErrors(next.accounts.map(account => account.id))
      setState(previous => {
        if (!previous.data || previous.key !== key) return previous
        const data = mergeAccountPages(next, previous.data, true, current.current.view.snapshot)
        remember(contentKey, data)
        return { ...previous, error: '', data }
      })
    } catch (error) {
      if (run === generation.current) setState(previous => ({ ...previous, error: error instanceof Error ? error.message : String(error) }))
    } finally { loadingMore.current = false }
  }, [continuous, clearDetailErrors, remember])

  return {
    ...state,
    data,
    loadMore,
    detailErrorIds,
    retryDetails,
    loading: state.loading || state.key !== key,
    foregroundLoading: (state.loading && !state.background) || state.key !== key,
    blocking: state.key !== key || !data && state.loading,
  }
}
