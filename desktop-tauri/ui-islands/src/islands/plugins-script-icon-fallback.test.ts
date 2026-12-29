import { describe, expect, it } from 'vitest'
import { resolveScriptPluginIconSrc } from '../../../ui-shared/provider-icons'

const identityResolve = (path: string) => path

describe('script plugin icon fallback', () => {
  it('keeps the official cached icon when the gateway downloaded one', () => {
    const icon = resolveScriptPluginIconSrc('/plugins/script-icons/' + 'a'.repeat(64) + '.svg', ['zcode'], path => `/ui${path}`)
    expect(icon).toBe('/ui/plugins/script-icons/' + 'a'.repeat(64) + '.svg')
  })

  it('falls back to the builtin provider icon when the official icon is missing', () => {
    expect(resolveScriptPluginIconSrc(undefined, ['zcode'], identityResolve)).toBe('assets/providers/zcode.png')
    expect(resolveScriptPluginIconSrc('', ['trae-cn'], identityResolve)).toBe('assets/providers/trae.png')
    expect(resolveScriptPluginIconSrc(null, ['minimax-code'], identityResolve)).toBe('assets/providers/minimax-code.svg')
  })

  it('strips conflict suffixes and accepts object-shaped providers', () => {
    expect(resolveScriptPluginIconSrc(undefined, ['codearts-plugin'], identityResolve)).toBe('assets/providers/codearts.png')
    expect(resolveScriptPluginIconSrc(undefined, [{ id: 'qoder' }], identityResolve)).toBe('assets/providers/qoder.png')
  })

  it('returns undefined when no provider has a builtin icon', () => {
    expect(resolveScriptPluginIconSrc(undefined, [], identityResolve)).toBeUndefined()
    expect(resolveScriptPluginIconSrc(undefined, ['unknown-provider'], identityResolve)).toBeUndefined()
    expect(resolveScriptPluginIconSrc(undefined, null, identityResolve)).toBeUndefined()
  })
})
