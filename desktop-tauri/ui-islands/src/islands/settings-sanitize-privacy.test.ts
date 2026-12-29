import * as React from 'react'
import { act } from 'react'
import { createRoot, type Root } from 'react-dom/client'
import { afterEach, beforeEach, describe, expect, it, vi } from 'vitest'
import {
  INITIAL_SANITIZE,
  SANITIZE_ROLES,
  sameRules,
  sanitizeStateFrom,
  validateSanitizeRule,
  visibleRuleText,
  type SanitizeRule,
} from './settings-sanitize-model'
import { SanitizePanel } from './settings-sanitize'
import { getSnapshot } from './settings-state'
import {
  INITIAL_PRIVACY,
  privacyStateFrom,
  samePrivacyDraft,
  sanitizeKindInput,
  splitTerms,
  validatePrivacyRule,
  type PrivacyCustomRule,
} from './settings-privacy-model'
import {
  RETENTION_FIELDS,
  retentionSavedMessage,
  retentionShrinkHead,
} from './settings-retention-model'

function installI18nStub() {
  window.wbI18n = {
    t(key: string, params?: Record<string, string | number>) {
      if (!params) return key
      return key.replace(/\{(\w+)\}/g, (_, k: string) =>
        Object.prototype.hasOwnProperty.call(params, k) ? String(params[k]) : `{${k}}`,
      )
    },
    locale: () => 'zh-CN',
    rawLocale: () => 'zh-CN',
    setLocale: () => {},
    sweep: () => {},
    LOCALES: [],
  }
}

function makeSanitizeRule(overrides: Partial<SanitizeRule> = {}): SanitizeRule {
  return {
    id: 'r1',
    name: '过滤水印',
    enabled: true,
    matchType: 'literal',
    pattern: 'secret-tag',
    replacement: '',
    repeat: false,
    roles: ['user', 'system'],
    ...overrides,
  }
}

describe('核心设置：指纹清洗与关键词替换模型 (settings-sanitize-model)', () => {
  beforeEach(() => {
    installI18nStub()
  })

  afterEach(() => {
    delete window.wbI18n
  })

  it('sanitizeStateFrom 完整解析配置、插件规则、缺失提供商选项与角色可编辑态', () => {
    const unavailable = sanitizeStateFrom({ invalid: true }, INITIAL_SANITIZE)
    expect(unavailable.status).toBe('unavailable')

    const state = sanitizeStateFrom(
      {
        sanitizeBlacklistFingerprints: true,
        sanitizeFingerprintRules: [
          {
            id: 'r1',
            name: '隐藏指纹',
            enabled: true,
            matchType: 'literal',
            pattern: 'foo\u200bbar',
            replacement: 'baz',
            repeat: true,
            roles: ['user', 'system'],
          },
        ],
        defaultRules: [],
        sanitizeFingerprintProviders: ['workbuddy', 'custom-x'],
        defaultProviders: ['workbuddy'],
        providerOptions: [{ id: 'workbuddy', label: 'WorkBuddy' }],
        roleOptions: [...SANITIZE_ROLES],
        pluginRules: [
          {
            providerId: 'codex',
            providerLabel: 'Codex',
            declaredCount: 1,
            deletedCount: 0,
            customized: true,
            rules: [
              {
                id: 'p1',
                name: '插件规则',
                enabled: true,
                matchType: 'regex',
                pattern: 'abc\\d+',
                replacement: 'x',
                repeat: false,
                modified: true,
              },
            ],
          },
        ],
        limits: { maxRules: 50, maxNameChars: 32 },
        customRules: true,
        saved: true,
      },
      INITIAL_SANITIZE,
    )

    expect(state.status).toBe('ready')
    expect(state.on).toBe(true)
    expect(state.editable).toBe(true)
    expect(state.roleScopeEditable).toBe(true)
    expect(state.rules[0].roles).toEqual(['system', 'user']) // 按 SANITIZE_ROLES 顺序归一化
    expect(state.options).toEqual([
      { id: 'workbuddy', label: 'WorkBuddy' },
      { id: 'custom-x', label: 'custom-x' },
    ])
    expect(state.pluginRules).toHaveLength(1)
    expect(state.pluginRules[0].rules[0].modified).toBe(true)
    expect(state.limits.maxRules).toBe(50)
    expect(state.limits.maxNameChars).toBe(32)
    expect(state.limits.maxPatternChars).toBe(INITIAL_SANITIZE.limits.maxPatternChars)
    expect(state.toolDescriptions).toBe(false)
    expect(state.toolDescriptionsEditable).toBe(false)

    const withTools = sanitizeStateFrom(
      {
        sanitizeBlacklistFingerprints: true,
        sanitizeToolDescriptions: true,
        sanitizeFingerprintRules: [],
        defaultRules: [],
        sanitizeFingerprintProviders: ['workbuddy'],
      },
      INITIAL_SANITIZE,
    )
    expect(withTools.toolDescriptions).toBe(true)
    expect(withTools.toolDescriptionsEditable).toBe(true)
  })

  it('SanitizePanel 渲染「清洗工具描述」开关并在保存时提交 sanitizeToolDescriptions', async () => {
    ;(globalThis as { IS_REACT_ACT_ENVIRONMENT?: boolean }).IS_REACT_ACT_ENVIRONMENT = true
    const saveSanitize = vi.fn(async (patch: Record<string, unknown>) => ({
      sanitizeBlacklistFingerprints: true,
      sanitizeToolDescriptions: Boolean(patch.sanitizeToolDescriptions),
      sanitizeFingerprintRules: [],
      defaultRules: [],
      sanitizeFingerprintProviders: ['workbuddy'],
      defaultProviders: ['workbuddy'],
      providerOptions: [{ id: 'workbuddy', label: 'WorkBuddy' }],
      roleOptions: [...SANITIZE_ROLES],
      pluginRules: [],
      customRules: false,
      saved: true,
    }))
    Object.defineProperty(window, 'workbuddyDesktop', {
      configurable: true,
      writable: true,
      value: { saveSanitize },
    })

    const container = document.createElement('div')
    document.body.appendChild(container)
    const root: Root = createRoot(container)
    const baseSnap = getSnapshot()
    const snap = {
      ...baseSnap,
      busy: null,
      sanitize: {
        ...INITIAL_SANITIZE,
        status: 'ready' as const,
        on: true,
        toolDescriptions: false,
        toolDescriptionsEditable: true,
        editable: true,
        roleScopeEditable: true,
        providers: ['workbuddy'],
        defaultProviders: ['workbuddy'],
        options: [{ id: 'workbuddy', label: 'WorkBuddy' }],
      },
    }
    try {
      await act(async () => {
        root.render(React.createElement(SanitizePanel, { snap }))
      })
      const input = container.querySelector<HTMLInputElement>('#settings-sanitize-tools')
      expect(input).not.toBeNull()
      expect(input?.checked).toBe(false)
      await act(async () => {
        input?.click()
      })
      expect(input?.checked).toBe(true)

      const saveBtn = container.querySelector<HTMLButtonElement>('#btn-sanitize-save')
      expect(saveBtn?.disabled).toBe(false)
      await act(async () => {
        saveBtn?.click()
        await new Promise(resolve => setTimeout(resolve, 20))
      })
      expect(saveSanitize).toHaveBeenCalledWith({ sanitizeToolDescriptions: true })
    } finally {
      await act(async () => {
        root.unmount()
      })
      container.remove()
      delete (window as unknown as { workbuddyDesktop?: unknown }).workbuddyDesktop
    }
  })

  it('sameRules 忽略 roles 排列顺序并对任意实质修改返回 false', () => {
    const a = [makeSanitizeRule({ roles: ['system', 'user'] })]
    const b = [makeSanitizeRule({ roles: ['user', 'system'] })]
    const c = [makeSanitizeRule({ replacement: 'masked' })]

    expect(sameRules(a, b)).toBe(true)
    expect(sameRules(a, c)).toBe(false)
    expect(sameRules(a, [])).toBe(false)
  })

  it('validateSanitizeRule 按字符长度校验名称、匹配内容与替换内容，visibleRuleText 转义零宽字符', () => {
    const limits = { ...INITIAL_SANITIZE.limits, maxNameChars: 5, maxPatternChars: 6, maxReplacementChars: 4 }
    expect(validateSanitizeRule(makeSanitizeRule({ name: '  ' }), limits)).toContain('规则名称不能为空')
    expect(validateSanitizeRule(makeSanitizeRule({ name: '123456' }), limits)).toContain('最多 5 个字符')
    expect(validateSanitizeRule(makeSanitizeRule({ name: '合法', pattern: '' }), limits)).toContain('匹配内容不能为空')
    expect(validateSanitizeRule(makeSanitizeRule({ name: '合法', pattern: '1234567' }), limits)).toContain('最多 6 个字符')
    expect(validateSanitizeRule(makeSanitizeRule({ name: '合法', pattern: 'ok', replacement: '12345' }), limits)).toContain('最多 4 个字符')
    expect(validateSanitizeRule(makeSanitizeRule({ name: '合法', pattern: '😀😀😀', replacement: '' }), limits)).toBe('')

    expect(visibleRuleText('a\u200bb\u200b')).toBe('a\\u{200b}b\\u{200b}')
  })
})

describe('核心设置：隐私脱敏规则模型 (settings-privacy-model)', () => {
  beforeEach(() => {
    installI18nStub()
  })

  afterEach(() => {
    delete window.wbI18n
  })

  it('privacyStateFrom 解析后端隐私配置并处理降级与默认值', () => {
    expect(privacyStateFrom(null, INITIAL_PRIVACY).status).toBe('unavailable')

    const parsed = privacyStateFrom(
      {
        enabled: true,
        reversible: true,
        ephemeralPlaceholders: true,
        action: 'block',
        secrets: true,
        personal: true,
        categories: { api_key: true, email: false },
        kindActions: { api_key: 'block', invalid_act: 'unknown' },
        words: ['内部代号'],
        wordsIgnoreCase: true,
        wordsWholeWord: false,
        customRules: [
          { id: 'c1', name: '内部令牌', kind: 'CORP_TOKEN', matchType: 'prefix', pattern: 'corp_', enabled: true },
        ],
        allowlist: ['example.com'],
        providerMode: 'include',
        providers: ['workbuddy'],
        providerOptions: [{ id: 'workbuddy', label: 'WorkBuddy' }],
        vaultEntries: 12,
        revision: 'p-rev-1',
      },
      INITIAL_PRIVACY,
    )

    expect(parsed.status).toBe('ready')
    expect(parsed.enabled).toBe(true)
    expect(parsed.action).toBe('block')
    expect(parsed.kindActions).toEqual({ api_key: 'block' })
    expect(parsed.providerMode).toBe('include')
    expect(parsed.customRules).toHaveLength(1)
    expect(parsed.vaultEntries).toBe(12)

    // samePrivacyDraft 忽略 vaultEntries / revision 等运行态只读字段，捕获策略字段改动
    expect(samePrivacyDraft(parsed, { ...parsed, vaultEntries: 99, revision: 'p-rev-2' })).toBe(true)
    expect(samePrivacyDraft(parsed, { ...parsed, action: 'warn' })).toBe(false)
  })

  it('sanitizeKindInput / validatePrivacyRule / splitTerms 严格执行规则规范化与去重校验', () => {
    expect(sanitizeKindInput('my-secret key!', 20)).toBe('MY_SECRET_KEY')
    expect(sanitizeKindInput('123token', 20)).toBe('CUSTOM_123TOKEN')
    expect(sanitizeKindInput('   ', 20)).toBe('CUSTOM')
    expect(sanitizeKindInput('VERY_LONG_TOKEN_NAME', 10)).toBe('VERY_LONG')

    const limits = INITIAL_PRIVACY.limits
    const prefixRule: PrivacyCustomRule = {
      id: '1',
      name: '工单密钥',
      kind: 'TICKET_KEY',
      matchType: 'prefix',
      pattern: 'ab',
      enabled: true,
    }
    expect(validatePrivacyRule(prefixRule, limits)).toContain(`前缀至少需要 ${limits.minPrefixChars} 个字符`)
    expect(validatePrivacyRule({ ...prefixRule, pattern: 'tk_live_' }, limits)).toBe('')

    const regexRule: PrivacyCustomRule = {
      id: '2',
      name: '手机号',
      kind: 'PHONE',
      matchType: 'regex',
      pattern: '',
      enabled: true,
    }
    expect(validatePrivacyRule(regexRule, limits)).toContain('请输入正则表达式')
    expect(validatePrivacyRule({ ...regexRule, pattern: '1[3-9]\\d{9}' }, limits)).toBe('')

    expect(splitTerms('  Alpha \n\n beta\r\nALPHA \n Gamma  ')).toEqual(['Alpha', 'beta', 'Gamma'])
  })
})

describe('核心设置：日志保留策略文案 (settings-retention-model)', () => {
  beforeEach(() => {
    installI18nStub()
  })

  afterEach(() => {
    delete window.wbI18n
  })

  it('retentionShrinkHead 区分无旧值与有旧值风险文案，retentionSavedMessage 区分是否清理', () => {
    const daysField = RETENTION_FIELDS.find(f => f.kind === 'days')!
    const countField = RETENTION_FIELDS.find(f => f.kind === 'count')!

    expect(retentionShrinkHead(daysField, null, 7)).toContain('没能读到')
    expect(retentionShrinkHead(daysField, null, 7)).toContain('7 天')
    expect(retentionShrinkHead(daysField, 30, 7)).toContain('从 30 天改为 7 天')
    expect(retentionShrinkHead(countField, null, 2000)).toContain('2000 条')
    expect(retentionShrinkHead(countField, 10000, 2000)).toContain('从 10000 条改为 2000 条')

    expect(retentionSavedMessage(daysField, 7, true)).toContain('已保留 7 天，超出部分已清理')
    expect(retentionSavedMessage(daysField, 14, false)).toBe('✅ 已保留 14 天')
    expect(retentionSavedMessage(countField, 5000, true)).toContain('数量上限已设为 5000 条，超出部分已清理')
    expect(retentionSavedMessage(countField, 5000, false)).toBe('✅ 数量上限已设为 5000 条')
  })
})
