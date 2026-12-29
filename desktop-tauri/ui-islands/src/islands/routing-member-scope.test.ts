import { describe, expect, it } from 'vitest'
import type { AccountRecord } from './accounts-shared'
import {
  createRouteMembers,
  effectiveMemberAccountIds,
  isMemberAccountJoined,
  memberAccountScope,
  routeModelKey,
} from './routing-group-form'
import type { RouteMember, RouteModelChoice } from './routing-types'

const makeAccount = (id: string, provider = 'codex', enabled = true): AccountRecord => ({
  id,
  provider,
  enabled,
})

describe('routing member accountScope helpers', () => {
  it('defaults newly created route members to accountScope=all with empty explicit/excluded lists', () => {
    const choices: RouteModelChoice[] = [
      {
        provider: 'codex',
        providerLabel: 'Codex',
        model: 'gpt-5',
        name: 'GPT-5',
        accountCount: 2,
        capabilities: {},
      },
    ]
    const members = createRouteMembers(choices, [makeAccount('a1'), makeAccount('a2')])
    expect(members).toHaveLength(1)
    expect(members[0].accountScope).toBe('all')
    expect(members[0].accounts).toEqual([])
    expect(members[0].excludedAccounts).toEqual([])
    expect(members[0].accountOrderMode).toBe('followGroup')
  })

  it('treats legacy members without accountScope as selected for backward compatibility', () => {
    const legacy: RouteMember = {
      id: 'm1',
      provider: 'codex',
      model: 'gpt-5',
      included: true,
      accounts: ['a1'],
    }
    expect(memberAccountScope(legacy)).toBe('selected')
    expect(isMemberAccountJoined(legacy, 'a1')).toBe(true)
    expect(isMemberAccountJoined(legacy, 'a2')).toBe(false)
    expect(effectiveMemberAccountIds(legacy, [makeAccount('a1'), makeAccount('a2')])).toEqual(['a1'])
  })

  it('auto-includes newly added provider accounts in all mode while respecting exclusions and ordering', () => {
    const member: RouteMember = {
      id: 'm2',
      provider: 'codex',
      model: 'gpt-5',
      included: true,
      accountScope: 'all',
      accounts: ['a2'],
      excludedAccounts: ['a3'],
      accountOrderMode: 'followGroup',
    }
    const accounts = [
      makeAccount('a1', 'codex'),
      makeAccount('a2', 'codex'),
      makeAccount('a3', 'codex'),
      makeAccount('a4', 'codex'),
      makeAccount('other-1', 'claude'),
    ]

    expect(isMemberAccountJoined(member, 'a4')).toBe(true)
    expect(isMemberAccountJoined(member, 'a3')).toBe(false)

    // followGroup mode follows liveOrder and appends any remaining non-excluded accounts
    expect(effectiveMemberAccountIds(member, accounts, ['a4', 'a1', 'a2', 'a3'])).toEqual(['a4', 'a1', 'a2'])

    // manual mode puts explicit accounts first, then appends newly added accounts in group order
    const manualMember: RouteMember = { ...member, accountOrderMode: 'manual' }
    expect(effectiveMemberAccountIds(manualMember, accounts, ['a4', 'a1', 'a2', 'a3'])).toEqual(['a2', 'a4', 'a1'])
  })

  it('creates and keys routing members from mapping alias choices', () => {
    const aliasChoice: RouteModelChoice = {
      provider: 'freecode',
      providerLabel: 'FreeCode',
      model: 'deepseek-flash',
      name: 'deepseek-flash',
      accountCount: 1,
      enabled: true,
      isAlias: true,
      targetModel: 'free',
      reasoning: 'high',
      capabilities: {},
    }
    expect(routeModelKey(aliasChoice)).toBe('freecode\0deepseek-flash')
    const members = createRouteMembers([aliasChoice], [makeAccount('f1', 'freecode')])
    expect(members).toHaveLength(1)
    expect(members[0].provider).toBe('freecode')
    expect(members[0].model).toBe('deepseek-flash')
    expect(members[0].accountScope).toBe('all')
  })
})
