import { t } from '../i18n'

type Align = 'left' | 'center' | 'right'

export type RecordColumn = {
  key: 'time' | 'account' | 'provider' | 'source' | 'outcome' | 'detail'
  label: string
  align?: Align
  legacyAlign?: Align
}

export const RECORDS_TABLE_ID = 'checkin-records'

const RECORD_COLUMNS: RecordColumn[] = [
  { key: 'time', label: t('时间'), align: 'center', legacyAlign: 'left' },
  { key: 'account', label: t('账号'), align: 'center', legacyAlign: 'left' },
  { key: 'provider', label: t('提供商'), align: 'center', legacyAlign: 'left' },
  { key: 'source', label: t('来源'), align: 'center', legacyAlign: 'left' },
  { key: 'outcome', label: t('结果'), align: 'center', legacyAlign: 'left' },
  { key: 'detail', label: t('说明'), align: 'left' },
]

type ColSettingsHandle = {
  apply<C extends { key: string }>(columns: C[]): (C & { align: Align })[]
  headerAlign?(): Align
}

type ColumnsWindow = {
  wbTableColumns?: { repaint?: (id: string) => void }
}

let handle: ColSettingsHandle | null = null
let buttonHost: Element | null = null
let onColumnsChanged: (() => void) | null = null

export function visibleRecordColumns(): (RecordColumn & { align: Align })[] {
  if (handle) return handle.apply(RECORD_COLUMNS)
  return RECORD_COLUMNS.map(column => ({ ...column, align: column.align ?? 'left' }))
}

export function recordHeaderAlign(): Align {
  return handle?.headerAlign?.() ?? 'center'
}

export function setupRecordColumns(mount: HTMLElement | null, onChange: () => void): boolean {
  onColumnsChanged = onChange
  if (!mount) return false
  if (handle) {
    // 标签切换会卸载记录页；移动原按钮宿主才能保留其 React 事件委托。
    if (buttonHost && buttonHost.parentElement !== mount) mount.appendChild(buttonHost)
    return true
  }
  const api = window.wbColSettings
  if (!api) return false
  handle = api.register({
    id: RECORDS_TABLE_ID,
    label: t('签到记录表'),
    columns: RECORD_COLUMNS,
    mount: () => mount,
    onChange: () => onColumnsChanged?.(),
  })
  buttonHost = mount.firstElementChild
  return true
}

export function repaintRecordColumns(): void {
  const shared = window as unknown as ColumnsWindow
  shared.wbTableColumns?.repaint?.(RECORDS_TABLE_ID)
}

export function closeRecordColumns(): void {
  window.wbColSettings?.close()
  onColumnsChanged = null
}

declare global {
  interface Window {
    wbCheckinRecords?: { visibleColumns(): (RecordColumn & { align: Align })[] }
  }
}

window.wbCheckinRecords = { visibleColumns: visibleRecordColumns }
