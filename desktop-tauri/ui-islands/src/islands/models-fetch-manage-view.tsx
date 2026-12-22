import { Badge, Button, Checkbox, SearchInput, SegmentedControl, Switch } from '@ui'
import { t } from '../i18n'
import type { ManageModel } from './models-custom-source'

export type ManageFilterMode = 'all' | 'disabled' | 'enabled'

type Props = {
  providerLabel: string
  models: ManageModel[]
  filteredModels: ManageModel[]
  enabledCount: number
  disabledCount: number
  draft: Record<string, boolean>
  filter: ManageFilterMode
  keyword: string
  autoEnableNewModels: boolean
  savingAutoEnable: boolean
  busy: boolean
  fetchingRow: boolean
  effectiveEnabled: (item: ManageModel) => boolean
  onBack: () => void
  onToggleAutoEnable: (next: boolean) => void
  onRefetch: () => void
  onFilterChange: (next: ManageFilterMode) => void
  onKeywordChange: (next: string) => void
  onBatchToggle: (next: boolean) => void
  onToggleModel: (item: ManageModel, next: boolean) => void
}

export function ModelsFetchManageView({
  providerLabel,
  models,
  filteredModels,
  enabledCount,
  disabledCount,
  draft,
  filter,
  keyword,
  autoEnableNewModels,
  savingAutoEnable,
  busy,
  fetchingRow,
  effectiveEnabled,
  onBack,
  onToggleAutoEnable,
  onRefetch,
  onFilterChange,
  onKeywordChange,
  onBatchToggle,
  onToggleModel,
}: Props) {
  return (
    <div className='flex min-h-0 flex-1 flex-col gap-3'>
      <div className='flex shrink-0 flex-wrap items-center gap-2'>
        <Button variant='outline' size='sm' disabled={busy} onClick={onBack}>
          {t('返回提供商列表')}
        </Button>
        <span className='font-mono text-[13px] font-semibold'>{t(providerLabel)}</span>
        <Badge variant='outline'>
          {t('已启用 {enabled} / 共 {total}', { enabled: enabledCount, total: models.length })}
        </Badge>
        <div className='mr-auto' />
        <label
          className='flex cursor-pointer items-center gap-1.5 text-[11.5px] text-muted-foreground'
          title={t('开启后，刷新目录新发现的模型会自动启用；关闭时新模型默认停用，需手动勾选启用。')}
        >
          <span>{t('新模型自动启用')}</span>
          <Switch
            checked={autoEnableNewModels}
            disabled={savingAutoEnable || busy}
            onCheckedChange={next => { onToggleAutoEnable(Boolean(next)) }}
            aria-label={t('新模型自动启用')}
          />
        </label>
        <Button variant='outline' size='sm' disabled={busy} onClick={onRefetch}>
          {fetchingRow ? t('获取中…') : t('重新获取')}
        </Button>
      </div>
      <div className='flex shrink-0 flex-wrap items-center gap-2'>
        <SegmentedControl
          options={[
            { value: 'all', label: `${t('全部')} (${models.length})` },
            { value: 'disabled', label: `${t('未启用')} (${disabledCount})` },
            { value: 'enabled', label: `${t('已启用')} (${enabledCount})` },
          ]}
          value={filter}
          onValueChange={next => onFilterChange(next as ManageFilterMode)}
          aria-label={t('按启用状态筛选模型')}
        />
        <SearchInput
          className='w-[220px] flex-none'
          placeholder={t('搜索模型 ID…')}
          value={keyword}
          onValueChange={onKeywordChange}
        />
        <div className='mr-auto' />
        <Button
          variant='ghost'
          size='sm'
          disabled={busy || !filteredModels.length}
          onClick={() => onBatchToggle(true)}
        >
          {t('全选当前')}
        </Button>
        <Button
          variant='ghost'
          size='sm'
          disabled={busy || !filteredModels.length}
          onClick={() => onBatchToggle(false)}
        >
          {t('取消当前')}
        </Button>
      </div>
      <div className='min-h-0 flex-1 overflow-y-auto rounded-md border border-hairline bg-surface'>
        {filteredModels.length === 0 ? (
          <div className='flex h-full items-center justify-center px-4 py-8 text-[12.5px] text-muted-foreground'>
            {models.length === 0 ? t('该提供商暂无模型，请先点击「重新获取」') : t('没有匹配的模型')}
          </div>
        ) : (
          <div className='divide-y divide-hairline'>
            {filteredModels.map(item => {
              const checked = effectiveEnabled(item)
              const changed = Object.hasOwn(draft, item.id) && draft[item.id] !== item.enabled
              return (
                <div
                  key={item.id}
                  className='flex cursor-pointer items-center gap-3 px-3 py-2 text-[12.5px] hover:bg-muted/40'
                  onClick={() => onToggleModel(item, !checked)}
                >
                  <Checkbox
                    checked={checked}
                    disabled={busy}
                    onCheckedChange={next => onToggleModel(item, Boolean(next))}
                    onClick={event => event.stopPropagation()}
                    aria-label={item.id}
                  />
                  <span className='min-w-0 flex-1 truncate font-mono text-[12px]'>{item.id}</span>
                  {changed ? (
                    <Badge variant={checked ? 'brand' : 'warning'}>
                      {checked ? t('待启用') : t('待停用')}
                    </Badge>
                  ) : (
                    <Badge variant={checked ? 'outline' : 'secondary'}>
                      {checked ? t('已启用') : t('未启用')}
                    </Badge>
                  )}
                </div>
              )
            })}
          </div>
        )}
      </div>
    </div>
  )
}
