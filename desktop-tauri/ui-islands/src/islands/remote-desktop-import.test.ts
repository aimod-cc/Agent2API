import { describe, expect, it } from 'vitest'
import type { Method } from './add-account-dynamic-fields'
import {
  buildRemoteLocalDesktopPayload,
  canImportRemoteLocalDesktop,
  filterDynamicLoginMethods,
} from './remote-desktop-import'

function desktopMethod(methodIndex = 2): Method {
  return {
    id: `m-${methodIndex}`,
    methodIndex,
    type: 'desktop',
    label: '导入本机登录态',
    instructions: '读取网关所在电脑上已登录的 WorkBuddy 客户端账号',
    prompts: [],
    dynamicPrompts: false,
    localOnly: true,
    manualCallback: false,
    callbackInput: 'url',
    embeddedOnly: false,
    desktopOnly: false,
    browserMode: 'none',
    reason: '',
  }
}

function oauthMethod(methodIndex = 0): Method {
  return {
    id: `m-${methodIndex}`,
    methodIndex,
    type: 'oauth',
    label: '网页登录',
    instructions: '',
    prompts: [],
    dynamicPrompts: false,
    localOnly: false,
    manualCallback: false,
    callbackInput: 'url',
    embeddedOnly: false,
    desktopOnly: false,
    browserMode: 'choice',
    reason: '',
  }
}

describe('远端模式本机客户端登录态快照导入', () => {
  it('在桌面端连接远端网关时为 WorkBuddy 等快照型提供商保留 desktop 入口', () => {
    for (const provider of ['workbuddy', 'workbuddy-intl', 'commandcode', 'dumate', 'quwork']) {
      expect(canImportRemoteLocalDesktop(provider, 'windows', true)).toBe(true)
      expect(canImportRemoteLocalDesktop(provider, 'macos', true)).toBe(true)
      expect(canImportRemoteLocalDesktop(provider, 'linux', true)).toBe(true)
    }
    expect(canImportRemoteLocalDesktop('doubaowork', 'windows', true)).toBe(true)
    expect(canImportRemoteLocalDesktop('doubaowork', 'macos', true)).toBe(false)
    expect(canImportRemoteLocalDesktop('doubaowork', 'linux', true)).toBe(false)
  })

  it('在网页端、缺少读取桥或实时绑定本机文件的提供商下保持隐藏', () => {
    expect(canImportRemoteLocalDesktop('workbuddy', 'web', true)).toBe(false)
    expect(canImportRemoteLocalDesktop('workbuddy', 'windows', false)).toBe(false)
    for (const provider of ['catpaw', 'autoclaw', 'autoclaw-intl', 'raccoon', 'kiro', 'astudio']) {
      expect(canImportRemoteLocalDesktop(provider, 'windows', true)).toBe(false)
    }
  })

  it('filterDynamicLoginMethods 仅在远端快照型提供商放行 desktop 方式', () => {
    const methods = [oauthMethod(0), desktopMethod(2)]
    const workbuddyRemote = filterDynamicLoginMethods(methods, {
      isRemoteServer: true,
      isDesktop: true,
      provider: 'workbuddy',
      platform: 'windows',
      hasRemoteLocalDesktopReader: true,
    })
    expect(workbuddyRemote.map(item => item.type)).toEqual(['oauth', 'desktop'])

    const catpawRemote = filterDynamicLoginMethods(methods, {
      isRemoteServer: true,
      isDesktop: true,
      provider: 'catpaw',
      platform: 'windows',
      hasRemoteLocalDesktopReader: true,
    })
    expect(catpawRemote.map(item => item.type)).toEqual(['oauth'])

    const webRemote = filterDynamicLoginMethods(methods, {
      isRemoteServer: true,
      isDesktop: false,
      provider: 'workbuddy',
      platform: 'web',
      hasRemoteLocalDesktopReader: false,
    })
    expect(webRemote.map(item => item.type)).toEqual(['oauth'])
  })

  it('buildRemoteLocalDesktopPayload 构造 authFileContent 载荷而非 importDesktop', () => {
    const payload = buildRemoteLocalDesktopPayload({
      provider: 'workbuddy',
      snapshot: { content: '{"account":{"uid":"1"}}', fileName: 'workbuddy-desktop.info' },
      proxyPayload: { source: 'direct' },
      remark: '我的账号',
      settingsPayload: { autoRefresh: true },
      emptyErrorMessage: 'empty',
    })
    expect(payload).toEqual({
      provider: 'workbuddy',
      proxy: { source: 'direct' },
      name: '我的账号',
      autoRefresh: true,
      authFileContent: '{"account":{"uid":"1"}}',
      authFileName: 'workbuddy-desktop.info',
    })
    expect(payload).not.toHaveProperty('importDesktop')

    expect(() => buildRemoteLocalDesktopPayload({
      provider: 'workbuddy',
      snapshot: { content: '   ' },
      proxyPayload: undefined,
      settingsPayload: {},
      emptyErrorMessage: '未读取到有效的本机客户端登录态',
    })).toThrow('未读取到有效的本机客户端登录态')
  })
})
