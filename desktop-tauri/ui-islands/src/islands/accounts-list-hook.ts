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
  error: string
}

export function useAccountsList(query: AccountListQuery, continuous: boolean, revision: unknown,
  view: AccountListView, balanceRevision = 0, recoveryRevision = 0) {
  const key = JSON.stringify({ ...query, continuous })
  const contentKey = JSON.stringify({ ...query, collapsed: undefined, offset: undefined, continuous })
  const [state, setState] = React.useState<ListState>({ key: '', contentKey: '', revision: null, data: null, loading: false, error: '' })
  const [listRetryTick, setListRetryTick] = React.useState(0)
  const mounted = React.useRef(true)
  React.useEffect(() => {
    mounted.current = true
    return () => { mounted.current = false }
  }, [])
  const generation = React.useRef(0)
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

  React.useEffect(() => {
    if (shared().wbApp?.currentPage !== 'accounts' || document.hidden) return
    const run = ++generation.current
    const search = query.q?.trim() || ''
    const background = current.current.state.key === key && Boolean(current.current.state.data)
    // 切回页面时列表索引与余额快照常先后触发两次 revision 变更，短窗合并为一次查询。
    const delay = search && requestedSearch.current !== search ? 200 : background ? 120 : 0
    requestedSearch.current = search
    setState({ key, contentKey, revision, data: visible.current, loading: true, error: '' })
    const timer = window.setTimeout(() => { void queryAccountPage({ ...query, metadataOnly: background }).then(first => {
      if (run !== generation.current) return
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
        return { key, contentKey, revision, data: { ...data, accounts: stableAccounts }, loading: false, error: '' }
      })
    }).catch(error => {
      if (run === generation.current) setState(previous => ({ ...previous, key, loading: false, error: error instanceof Error ? error.message : String(error) }))
    }) }, delay)
    return () => { generation.current++; window.clearTimeout(timer) }
  }, [key, revision, balanceRevision, listRetryTick, clearDetailErrors, remember])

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
      if (!mounted.current) return
      const byId = new Map(page.accounts.map(account => [account.id, account]))
      if (!byId.size) return
      clearDetailErrors(byId.keys())
      const indexes = new Map((current.current.view.snapshot?.accounts || []).map(account => [account.id, account]))
      patch({})
      setState(previous => {
        if (!previous.data) return previous
        const source = previous.contentKey === current.current.contentKey && visible.current
          ? visible.current.accounts
          : previous.data.accounts
        let changed = false
        const accounts = source.map(account => {
          if (!byId.has(account.id)) return account
          changed = true
          const index = indexes.get(account.id)
          return index ? cachedAccount(index) : byId.get(account.id)!
        })
        if (!changed) return previous
        const data = { ...previous.data, accounts }
        remember(previous.contentKey, data)
        return { ...previous, data }
      })
    }).catch(() => {
      if (!mounted.current || epoch !== detailEpoch.current) return
      const indexes = new Map((current.current.view.snapshot?.accounts || []).map(account => [account.id, account]))
      const stillMissing = new Set((visible.current?.accounts || [])
        .filter(account => !accountDetailsCurrent(indexes.get(account.id) || account))
        .map(account => account.id))
      setDetailErrorIds(previous => {
        let changed = false
        const next = new Set(previous)
        for (const id of batch) {
          if (stillMissing.has(id) && !next.has(id)) {
            next.add(id)
            changed = true
          }
        }
        return changed ? next : previous
      })
    }).finally(() => {
      if (epoch !== detailEpoch.current) return
      for (const id of batch) inflightDetailIds.current.delete(id)
    })
  }, [clearDetailErrors, remember])

  // 手动「刷新」或实时连接断线重连后，清除此前的失败态并作废旧在途错误，统一重拉缺失详情。
  React.useEffect(() => {
    if (lastHandledRecovery.current === recoveryRevision) return
    lastHandledRecovery.current = recoveryRevision
    detailEpoch.current++
    inflightDetailIds.current.clear()
    staleReadIds.current.clear()
    if (current.current.state.error) setListRetryTick(tick => tick + 1)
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
    fetchMissingDetails(ids)
  }, [data?.accounts, state.loading, revision, detailErrorIds, recoveryRevision, fetchMissingDetails])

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

  return { ...state, data, loadMore, detailErrorIds, retryDetails, loading: state.loading || state.key !== key,
    blocking: state.key !== key || !data && state.loading }
}
