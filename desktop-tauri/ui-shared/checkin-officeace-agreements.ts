import type { OfficeaceAgreement } from './checkin-officeace-types'

type Translate = (key: string, params?: Record<string, string | number>) => string

/** 服务声明清单由云端动态给出；旧版插件不返回清单时沿用固定的两条，已知链接保留各语言的名称 */
export function officeaceAgreementLinks(agreements: OfficeaceAgreement[] | undefined, t: Translate) {
  const known: Record<string, () => string> = {
    'https://www.huaweicloud.com/declaration/officeace.html': () => t('果办服务声明'),
    'https://www.huaweicloud.com/declaration/agentarts.html': () => t('AgentArts 服务声明'),
  }
  const listed = agreements?.length ? agreements : Object.keys(known).map(url => ({ title: known[url](), url }))
  return listed.map(item => ({ title: known[item.url]?.() ?? item.title, url: item.url }))
}

/** 开通时回传用户看过的声明，插件只签署这份清单里的条目 */
export function officeaceConsented(agreements: OfficeaceAgreement[] | undefined) {
  return agreements?.flatMap(item =>
    item.statement && item.version ? [{ statement: item.statement, version: item.version }] : []) ?? []
}
