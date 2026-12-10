import * as React from 'react'
import { Button, Card, CardFooter, Table, TableBody, TableCell, TableHead, TableHeader, TableRow } from '@ui'
import { newId } from './ids'
import { ErrorIcon } from './routing-errors-controls'
import { ErrorRuleEditor } from './routing-errors-dialog'
import { ErrorProviderExceptions } from './routing-errors-exceptions'
import {
  actionLabels,
  cooldownSummary,
  ruleLabel,
  rulePresets,
  upsertErrorOverride,
  type ErrorKind,
  type ErrorRule,
  type ErrorSettings,
  type ErrorTranslate,
  type PluginErrorRule,
} from './routing-errors-types'

export { ErrorRuleEditor }

export function ErrorRules({
  settings,
  providers,
  providerRules = [],
  scope = 'global',
  t,
  onChange,
  onPreview,
  onPreviewProvider,
}: {
  settings: ErrorSettings
  providers: { id: string; label: string }[]
  providerRules?: PluginErrorRule[]
  scope?: 'global' | 'provider'
  t: ErrorTranslate
  onChange(settings: ErrorSettings): void
  onPreview(kind: ErrorKind): void
  onPreviewProvider?(provider: string): void
}) {
  const [editor, setEditor] = React.useState<{
    rule: ErrorRule
    exception: boolean
    isNew?: boolean
    pluginDefault?: PluginErrorRule
  } | null>(null)
  const [revealGroup, setRevealGroup] = React.useState<{ id: string; seq: number } | null>(null)

  const apply = (rule: ErrorRule, exception: boolean, pluginDefault?: PluginErrorRule) => {
    if (!exception) {
      const list = settings.rules
      onChange({ ...settings, rules: list.some(item => item.id === rule.id) ? list.map(item => (item.id === rule.id ? rule : item)) : [...list, rule] })
      return
    }
    const isNewCustom = !pluginDefault && !settings.overrides.some(item => item.id === rule.id)
    onChange({ ...settings, overrides: upsertErrorOverride(settings.overrides, rule, pluginDefault) })
    if (isNewCustom) {
      setRevealGroup(prev => ({ id: rule.provider || '*', seq: (prev?.seq ?? 0) + 1 }))
    }
    if (rule.provider && rule.provider !== '*') {
      onPreviewProvider?.(rule.provider)
    }
  }

  const add = (defaultProvider: string) => {
    const providerLabel = defaultProvider === '*'
      ? t('全部提供商')
      : providers.find(item => item.id === defaultProvider)?.label || defaultProvider
    const preset = rulePresets(t)[0]
    const rule = preset.build(defaultProvider, providerLabel, `rule-${newId()}`)
    setEditor({ exception: true, isNew: true, rule })
  }

  return (
    <>
      {scope === 'global' ? (
        <Card className='re-rules-card'>
          <Table>
            <TableHeader>
              <TableRow>
                <TableHead>{t('错误类型')}</TableHead>
                <TableHead>{t('处理方式')}</TableHead>
                <TableHead>{t('冷却')}</TableHead>
                <TableHead><span className='sr-only'>{t('编辑')}</span></TableHead>
              </TableRow>
            </TableHeader>
            <TableBody>
              {settings.rules.map(rule => (
                <TableRow key={rule.id}>
                  <TableCell>
                    <div className='re-rule-name'>
                      <strong>{ruleLabel(rule, t)}</strong>
                      <span>{rule.kind === 'unknown' ? t('未命中以上分类') : rule.statuses.join(', ') || t('提供商已识别')}</span>
                    </div>
                  </TableCell>
                  <TableCell>
                    <Button variant='ghost' size='sm' className='re-rule-action' onClick={() => onPreview(rule.kind)}>
                      {actionLabels(t)[rule.action]}
                    </Button>
                  </TableCell>
                  <TableCell>
                    <span className='re-cooldown-summary'>{cooldownSummary(rule, settings, t)}</span>
                  </TableCell>
                  <TableCell>
                    <Button
                      variant='ghost'
                      size='icon-sm'
                      aria-label={t('编辑{name}', { name: ruleLabel(rule, t) })}
                      onClick={() => setEditor({ rule, exception: false })}
                    >
                      <ErrorIcon name='settings' size={14} />
                    </Button>
                  </TableCell>
                </TableRow>
              ))}
            </TableBody>
          </Table>
          <CardFooter>{t('501 来自网关缺少能力时直接返回；账号模型权限不足只跳过对应账号与模型。')}</CardFooter>
        </Card>
      ) : (
        <ErrorProviderExceptions
          settings={settings}
          providers={providers}
          providerRules={providerRules}
          revealGroup={revealGroup}
          t={t}
          onChange={onChange}
          onAdd={add}
          onEdit={(rule, pluginDefault) => setEditor({ rule, exception: true, isNew: false, pluginDefault })}
        />
      )}
      {editor ? (
        <ErrorRuleEditor
          key={editor.rule.id}
          rule={editor.rule}
          settings={settings}
          providers={providers}
          t={t}
          exception={editor.exception}
          isNew={Boolean(editor.isNew)}
          pluginDefault={editor.pluginDefault}
          onClose={() => setEditor(null)}
          onSave={rule => apply(rule, editor.exception, editor.pluginDefault)}
        />
      ) : null}
    </>
  )
}
