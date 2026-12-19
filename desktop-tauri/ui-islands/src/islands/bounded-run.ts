/**
 * 分批并发：同一时刻最多 `limit` 个在途，一个结束后再起下一个，全部结束后返回。
 *
 * 与 `Promise.all` 有两点差别，都是为了让「一批里有一条出错」时收得住：
 * 不再继续起后面的；已经在途的那几条跑完之后才把第一个错误抛出来
 * （`Promise.all` 是立刻抛，其余的还在后台跑，调用方的收尾会早于它们）。
 */
export async function runBounded<T>(items: readonly T[], limit: number, task: (item: T) => Promise<void>): Promise<void> {
  let next = 0
  let failed = false
  let firstError: unknown
  const workers = Math.max(1, Math.min(Math.trunc(limit) || 1, items.length))
  const worker = async (): Promise<void> => {
    while (!failed && next < items.length) {
      const item = items[next]
      next += 1
      try {
        await task(item)
      } catch (error) {
        if (!failed) {
          failed = true
          firstError = error
        }
      }
    }
  }
  await Promise.all(Array.from({ length: workers }, worker))
  if (failed) throw firstError
}
