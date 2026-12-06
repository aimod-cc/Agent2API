import { t } from '../i18n'
import type { ParallelPolicyApi, ParallelPolicyView } from '../../../ui-shared/routing-parallel-types'

type Bridge = {
  getRoutingParallel(): Promise<ParallelPolicyView>
  saveRoutingParallel: ParallelPolicyApi['save']
}

function bridge(): Bridge {
  const api = (window as unknown as { workbuddyDesktop?: Bridge }).workbuddyDesktop
  if (!api?.getRoutingParallel || !api.saveRoutingParallel) {
    throw new Error(t('并发请求入口尚未就绪，请刷新页面后重试'))
  }
  return api
}

let inflightLoad: Promise<ParallelPolicyView> | null = null

export const routingParallelApi: ParallelPolicyApi = {
  load: () => {
    if (!inflightLoad) {
      inflightLoad = bridge().getRoutingParallel().finally(() => {
        inflightLoad = null
      })
    }
    return inflightLoad
  },
  save: payload => bridge().saveRoutingParallel(payload),
}
