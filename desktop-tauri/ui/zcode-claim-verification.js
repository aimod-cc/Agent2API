/* 只协作后端正在等待的领取任务；按账号轮询，不预生成票据或直接领取。 */
(() => {
  const POLL_MS = 5000;
  const WATCH_POLL_MS = 400;
  const WAKE_WINDOW_MS = 45000;
  const clientId = window.crypto?.randomUUID?.() || `claim-${Date.now()}-${Math.random().toString(36).slice(2)}`;
  let timer = 0;
  let polling = false;
  let stopped = false;
  let generation = 0;
  let nextPollAt = 0;
  let lastAccount = '';
  let active = null;
  let value = null;
  let pausedUntil = 0;
  let wakeUntil = 0;
  let wakeQueue = [];
  let unsubscribe = null;
  let watchSeq = 0;
  const watchers = new Map();
  const watcherWaiters = new Set();
  const handled = new Map();
  const t = (key, params) => window.wbI18n?.t?.(key, params) || key;
  const isZcode = provider => provider === 'zcode' || provider === 'zcode-intl';
  const hasExactWatcher = accountId => {
    if (!accountId) return false;
    for (const watched of watchers.values()) if (watched.accountId === accountId) return true;
    return false;
  };
  const notifyWatchers = () => {
    for (const wake of [...watcherWaiters]) {
      try { wake(); } catch {}
    }
  };
  const text = item => typeof item === 'string' && item.trim().length > 0 && item.length <= 512 && !/[\u0000-\u001f\u007f]/.test(item);
  function allowedProviders() {
    const declared = window.wbApp?.getState?.()?.claimVerificationProviders;
    if (Array.isArray(declared)) return new Set(declared.filter(text));
    return new Set(['zcode', 'zcode-intl']);
  }
  const providerValid = provider => allowedProviders().has(provider);
  const cancelled = () => new DOMException('请求已取消', 'AbortError');
  const accountKey = account => JSON.stringify([account.provider, account.id]);

  function rememberTask(task) {
    const now = performance.now();
    for (const [key, until] of handled) if (until <= now) handled.delete(key);
    const key = JSON.stringify([task.provider, task.accountId, task.requestId]);
    if (handled.has(key)) return false;
    // 租约最多 50 秒；只记请求标识，不存票据，避免完成回执丢失后再次处理同一任务。
    handled.set(key, now + 60000);
    return true;
  }

  function publish(next) {
    value = next;
    window.dispatchEvent(new CustomEvent('zcode-claim-verification', { detail: next }));
  }

  function hasWake() {
    if (Date.now() >= wakeUntil) {
      wakeQueue = [];
      wakeUntil = 0;
      return false;
    }
    return wakeQueue.length > 0;
  }

  function webHidden() {
    return window.workbuddyDesktop?.platform === 'web' && document.visibilityState !== 'visible';
  }

  function shouldPoll() {
    if (stopped) return false;
    if (active) return true;
    if (webHidden()) return false;
    return watchers.size > 0 || hasWake();
  }

  function scheduleNext(delay) {
    window.clearTimeout(timer);
    timer = 0;
    if (shouldPoll()) timer = window.setTimeout(() => void poll(), Math.max(delay, nextPollAt - Date.now(), 0));
  }

  function accounts() {
    const rows = window.wbApp?.getState?.()?.accounts?.accounts;
    if (!Array.isArray(rows)) return [];
    const seen = new Set();
    return rows.filter(account => {
      if (!account || !text(account.id) || !providerValid(account.provider) || account.available === false) return false;
      const key = accountKey(account);
      if (seen.has(key)) return false;
      seen.add(key);
      return true;
    });
  }

  function sourceCurrent(flow) {
    return flow.bridge === window.workbuddyDesktop && flow.origin === window.location.origin;
  }

  function accountCurrent(flow) {
    return accounts().some(account => account.id === flow.task.accountId && account.provider === flow.task.provider);
  }

  function current(flow) {
    return active === flow && !stopped && flow.generation === generation && sourceCurrent(flow) && accountCurrent(flow);
  }

  function requireCurrent(flow) {
    if (performance.now() >= flow.deadline) abort(flow, 'timeout');
    if (!current(flow) || flow.controller.signal.aborted) throw cancelled();
  }

  function canVerify() {
    if (Date.now() < pausedUntil) return false;
    const hasAliyun = typeof window.wbAliyunCaptcha?.requestToken === 'function';
    const hasClaim = typeof window.wbClaimCaptcha?.solve === 'function';
    if (!hasAliyun && !hasClaim) return false;
    if (window.wbAliyunCaptcha?.isBusy?.() === true || window.wbClaimCaptcha?.isBusy?.() === true) return false;
    if (window.workbuddyDesktop?.platform === 'web' && document.visibilityState !== 'visible') return false;
    return !document.querySelector('[data-slot="dialog-content"][data-open], [data-slot="alert-dialog-content"][data-open], [data-slot="sheet-content"][data-open]');
  }

  const ID_64_RE = /^[A-Za-z0-9_-]{1,64}$/;
  const ID_128_RE = /^[A-Za-z0-9_-]{1,128}$/;
  const ID_255_RE = /^[A-Za-z0-9_-]{1,255}$/;
  const ID_256_RE = /^[A-Za-z0-9_-]{1,256}$/;
  const compactText = (item, maxLen) => typeof item === 'string' && item.length > 0 && item.length <= maxLen && !/[\u0000-\u0020\u007f]/.test(item);
  const COMMON_CLAIM_KEYS = new Set(['enabled', 'engine', 'provider', 'accountId', 'configId', 'skipModelRequest']);
  const CLAIM_ENGINE_KEYS = {
    aliyun: new Set(['prefix', 'sceneId', 'region', 'protocol']),
    tcaptcha: new Set(['appId', 'aidEncrypted', 'region']),
    geetest4: new Set(['captchaId', 'riskType']),
    alicom4: new Set(['captchaId']),
    geetest: new Set(['gt', 'challenge', 'success', 'new_captcha']),
    yidun: new Set(['captchaId', 'mode']),
    dingxiang: new Set(['appId', 'style']),
    turnstile: new Set(['siteKey', 'action', 'cData']),
    recaptcha: new Set(['siteKey', 'mirror', 'size']),
    hcaptcha: new Set(['siteKey', 'size']),
  };

  function validateEngineConfig(engine, config) {
    const allowed = CLAIM_ENGINE_KEYS[engine];
    if (!allowed) return false;
    for (const key of Object.keys(config)) {
      if (!COMMON_CLAIM_KEYS.has(key) && !allowed.has(key)) return false;
    }
    if (Object.prototype.hasOwnProperty.call(config, 'skipModelRequest') && typeof config.skipModelRequest !== 'boolean') {
      return false;
    }
    switch (engine) {
      case 'aliyun':
        return compactText(config.prefix, 256) && compactText(config.sceneId, 256) && compactText(config.region, 32)
          && (!Object.prototype.hasOwnProperty.call(config, 'protocol') || config.protocol === 'v2' || config.protocol === 'v3');
      case 'tcaptcha':
        return typeof config.appId === 'string' && ID_64_RE.test(config.appId)
          && (!Object.prototype.hasOwnProperty.call(config, 'aidEncrypted') || compactText(config.aidEncrypted, 2048))
          && (!Object.prototype.hasOwnProperty.call(config, 'region') || config.region === 'cn' || config.region === 'global');
      case 'geetest4':
        return typeof config.captchaId === 'string' && ID_128_RE.test(config.captchaId)
          && (!Object.prototype.hasOwnProperty.call(config, 'riskType')
            || ['slide', 'word', 'icon', 'space', 'ai', 'match'].includes(config.riskType));
      case 'alicom4':
        return typeof config.captchaId === 'string' && ID_128_RE.test(config.captchaId);
      case 'geetest':
        return text(config.gt) && config.gt.length <= 128 && text(config.challenge) && config.challenge.length <= 256
          && typeof config.success === 'boolean' && typeof config.new_captcha === 'boolean';
      case 'yidun':
        return typeof config.captchaId === 'string' && ID_128_RE.test(config.captchaId)
          && (!Object.prototype.hasOwnProperty.call(config, 'mode')
            || ['popup', 'embed', 'float', 'bind'].includes(config.mode));
      case 'dingxiang':
        return typeof config.appId === 'string' && ID_128_RE.test(config.appId)
          && (!Object.prototype.hasOwnProperty.call(config, 'style')
            || ['popup', 'embed', 'inline', 'oneclick'].includes(config.style));
      case 'turnstile':
        return typeof config.siteKey === 'string' && ID_256_RE.test(config.siteKey)
          && (!Object.prototype.hasOwnProperty.call(config, 'action') || (typeof config.action === 'string' && ID_64_RE.test(config.action)))
          && (!Object.prototype.hasOwnProperty.call(config, 'cData') || (typeof config.cData === 'string' && ID_255_RE.test(config.cData)));
      case 'recaptcha':
        return typeof config.siteKey === 'string' && ID_256_RE.test(config.siteKey)
          && (!Object.prototype.hasOwnProperty.call(config, 'mirror') || config.mirror === 'recaptcha.net' || config.mirror === 'google')
          && (!Object.prototype.hasOwnProperty.call(config, 'size') || config.size === 'normal' || config.size === 'compact');
      case 'hcaptcha':
        return typeof config.siteKey === 'string' && ID_256_RE.test(config.siteKey)
          && (!Object.prototype.hasOwnProperty.call(config, 'size') || config.size === 'normal' || config.size === 'compact');
      default:
        return false;
    }
  }

  function sameClaimConfig(a, b) {
    if (!a || !b || a.engine !== b.engine) return false;
    const keysA = Object.keys(a).sort();
    const keysB = Object.keys(b).sort();
    if (keysA.length !== keysB.length) return false;
    return keysA.every((key, idx) => key === keysB[idx] && a[key] === b[key]);
  }

  function bindingOf(config, accountId, provider) {
    if (!config || typeof config !== 'object' || Array.isArray(config) || config.enabled !== true) {
      throw new Error('invalid_claim_config');
    }
    if (!['engine', 'provider', 'accountId', 'configId'].some(key => Object.prototype.hasOwnProperty.call(config, key))) {
      if (![config.prefix, config.sceneId, config.region].every(text)) throw new Error('invalid_claim_config');
      if (Object.prototype.hasOwnProperty.call(config, 'protocol') && config.protocol !== 'v2' && config.protocol !== 'v3') {
        throw new Error('invalid_claim_config');
      }
      return null;
    }
    if (!text(config.engine) || config.provider !== provider || config.accountId !== accountId || !text(config.configId)) {
      throw new Error('invalid_claim_binding');
    }
    if (!validateEngineConfig(config.engine, config)) throw new Error('invalid_claim_config');
    return Object.freeze({ provider, accountId, configId: config.configId });
  }

  function taskOf(raw, account) {
    if (!raw || typeof raw !== 'object' || !text(raw.requestId) || !text(raw.accountId) || !text(raw.planId)
      || raw.provider !== account.provider || raw.accountId !== account.id
      || Object.prototype.hasOwnProperty.call(raw, 'clientId') && raw.clientId !== clientId
      || !Number.isFinite(raw.remainingMs) || raw.remainingMs <= 0 || !Number.isFinite(raw.expiresAt) || raw.expiresAt <= 0) {
      throw new Error('invalid_claim_task');
    }
    const config = Object.freeze({ ...raw.config });
    const binding = bindingOf(config, account.id, account.provider);
    if (Object.prototype.hasOwnProperty.call(raw, 'configId') && raw.configId !== binding?.configId) throw new Error('invalid_claim_binding');
    return {
      task: Object.freeze({ requestId: raw.requestId, provider: raw.provider, accountId: raw.accountId, planId: raw.planId,
        planName: text(raw.planName) ? raw.planName : raw.planId, remainingMs: raw.remainingMs, expiresAt: raw.expiresAt, config }),
      binding,
    };
  }

  function abortable(promise, signal) {
    return new Promise((resolve, reject) => {
      const abort = () => reject(cancelled());
      signal.addEventListener('abort', abort, { once: true });
      if (signal.aborted) abort();
      Promise.resolve(promise).then(resolve, reject).finally(() => signal.removeEventListener('abort', abort));
    });
  }

  function complete(flow, status, param) {
    if (flow.completion) return flow.completion;
    if (!flow.validated || !sourceCurrent(flow)) return Promise.resolve(null);
    flow.submitted = true;
    flow.completionStatus = status;
    // 绑定字段仅取自本次任务；失败/取消/超时回执绝不带票据或上游错误正文。
    const payload = { action: 'complete', provider: flow.task.provider, accountId: flow.task.accountId,
      clientId, requestId: flow.task.requestId, planId: flow.task.planId,
      ...(flow.binding ? { configId: flow.binding.configId } : {}), status,
      ...(status === 'verified' ? { param } : {}) };
    flow.completion = new Promise((resolve, reject) => {
      const timeout = window.setTimeout(() => reject(new Error('claim_submit_timeout')), 10000);
      Promise.resolve().then(() => {
        if (!sourceCurrent(flow)) throw cancelled();
        if (status === 'verified') requireCurrent(flow);
        return flow.bridge.zcodeClaimVerification(payload);
      }).then(resolve, reject).finally(() => window.clearTimeout(timeout));
    });
    return flow.completion;
  }

  function abort(flow, status = 'cancelled') {
    if (!flow || active !== flow) return;
    flow.cancelStatus = status;
    flow.controller.abort();
    if (!flow.submitted) void complete(flow, status).catch(() => {});
  }

  function guard() {
    if (active && !current(active)) abort(active);
  }

  function subscribe() {
    if (!unsubscribe && window.wbApp?.subscribeRefresh) unsubscribe = window.wbApp.subscribeRefresh(guard);
  }

  async function poll() {
    if (stopped) return;
    const watching = watchers.size > 0;
    const waking = !active && !watching && hasWake();
    if (!active && !watching && !waking) {
      window.clearTimeout(timer);
      timer = 0;
      return;
    }
    if (!active && webHidden()) {
      window.clearTimeout(timer);
      timer = 0;
      return;
    }
    if (polling) { scheduleNext(watching || waking ? WATCH_POLL_MS : POLL_MS); return; }
    subscribe();
    guard();
    const bridge = window.workbuddyDesktop;
    if (!bridge?.zcodeClaimVerification || active?.controller.signal.aborted) {
      wakeQueue = [];
      wakeUntil = 0;
      window.clearTimeout(timer);
      timer = 0;
      return;
    }
    if (active?.awaitingFollowup) { scheduleNext(WATCH_POLL_MS); return; }
    const list = accounts();
    const owned = active;
    polling = true;
    const epoch = generation;
    const origin = window.location.origin;
    const interval = !owned && (watching || hasWake()) ? WATCH_POLL_MS : POLL_MS;
    let delay = interval;
    try {
      let selected = null;
      if (owned) {
        selected = list.find(account => account.id === owned.task.accountId && account.provider === owned.task.provider);
      } else if (watching) {
        const watchedIds = new Set([...watchers.values()].map(item => item.accountId).filter(Boolean));
        const watchedProviders = new Set([...watchers.values()].map(item => item.provider).filter(Boolean));
        if (watchedIds.size === 0 && canVerify()) {
          try {
            const pending = await bridge.zcodeClaimVerification({ action: 'pending' });
            if (stopped || epoch !== generation || bridge !== window.workbuddyDesktop || origin !== window.location.origin) return;
            if (Array.isArray(pending?.targets)) {
              const matched = pending.targets
                .map(target => target && text(target.accountId) && providerValid(target.provider)
                  ? list.find(account => account.id === target.accountId && account.provider === target.provider)
                  : null)
                .filter(Boolean);
              selected = matched.find(account => watchedProviders.size === 0 || watchedProviders.has(account.provider)) || matched[0] || null;
            }
          } catch {}
        }
        if (!selected) {
          const preferred = watchedIds.size > 0
            ? list.filter(account => watchedIds.has(account.id))
            : watchedProviders.size > 0
              ? list.filter(account => watchedProviders.has(account.provider))
              : list;
          const candidates = preferred.length > 0 ? preferred : list;
          selected = candidates[(candidates.findIndex(account => accountKey(account) === lastAccount) + 1) % Math.max(1, candidates.length)];
          if (selected) lastAccount = accountKey(selected);
        }
      } else if (waking) {
        if (canVerify()) {
          try {
            const pending = await bridge.zcodeClaimVerification({ action: 'pending' });
            if (stopped || epoch !== generation || bridge !== window.workbuddyDesktop || origin !== window.location.origin) return;
            if (Array.isArray(pending?.targets)) {
              for (const target of pending.targets) {
                if (!target || !text(target.accountId) || !providerValid(target.provider)) continue;
                const match = list.find(account => account.id === target.accountId && account.provider === target.provider);
                if (match) {
                  selected = match;
                  break;
                }
              }
            }
          } catch {}
        }
        if (!selected) {
          while (wakeQueue.length > 0) {
            const target = wakeQueue.shift();
            const match = list.find(account => account.id === target.id && account.provider === target.provider);
            if (match) {
              selected = match;
              break;
            }
          }
          if (!hasWake() && !selected) wakeUntil = 0;
        }
      }
      if (!selected) {
        delay = watching || hasWake() ? WATCH_POLL_MS : POLL_MS;
        return;
      }
      const selectedReady = !owned && canVerify();
      const startedAt = performance.now();
      nextPollAt = Date.now() + interval;
      const result = await bridge.zcodeClaimVerification({ action: 'poll', provider: selected.provider,
        accountId: selected.id, clientId, ready: selectedReady });
      if (stopped || epoch !== generation || bridge !== window.workbuddyDesktop || origin !== window.location.origin) return;
      if (!result || typeof result !== 'object'
        || Object.prototype.hasOwnProperty.call(result, 'accountId') && result.accountId !== selected.id
        || Object.prototype.hasOwnProperty.call(result, 'provider') && result.provider !== selected.provider
        || Object.prototype.hasOwnProperty.call(result, 'clientId') && result.clientId !== clientId) return;
      if (owned) {
        if (active !== owned || owned.submitted || !current(owned)) return;
        // 只相信本账号的空任务；其它账号的回应不能取消正在处理的任务。
        if (result?.task && (result.task.accountId !== owned.task.accountId || result.task.provider !== owned.task.provider)) return;
        if (result?.supported === false || result?.task === null) abort(owned, 'timeout');
        else if (result?.task) {
          try {
            const next = taskOf(result.task, selected);
            if (next.task.requestId !== owned.task.requestId || next.task.planId !== owned.task.planId
              || next.binding?.configId !== owned.binding?.configId
              || !sameClaimConfig(next.task.config, owned.task.config)) abort(owned, 'timeout');
            else {
              owned.deadline = Math.min(owned.deadline, startedAt + next.task.remainingMs - 750);
              if (performance.now() >= owned.deadline) abort(owned, 'timeout');
            }
          } catch { abort(owned, 'failed'); }
        }
        return;
      }
      if (result?.supported === false) { delay = watching || hasWake() ? WATCH_POLL_MS : POLL_MS; return; }
      if (!active && result?.task && selectedReady && canVerify()) void verify(taskOf(result.task, selected), bridge, epoch, startedAt);
    } catch {
      // 不重试领取或回传票据；下一拍只发新的只读账号轮询。
      delay = active || watching || hasWake() ? interval : POLL_MS;
    } finally {
      polling = false;
      if (epoch === generation) scheduleNext(delay);
    }
  }

  function waitFollowup(ms, signal, accountId, watchedExact) {
    return new Promise((resolve, reject) => {
      if (signal.aborted) { reject(cancelled()); return; }
      if (watchedExact && !hasExactWatcher(accountId)) { resolve(); return; }
      let done = false;
      const cleanup = () => {
        window.clearTimeout(waitTimer);
        signal.removeEventListener('abort', onAbort);
        watcherWaiters.delete(onWatchChange);
      };
      const finish = error => {
        if (done) return;
        done = true;
        cleanup();
        if (error) reject(error);
        else resolve();
      };
      const onAbort = () => finish(cancelled());
      const onWatchChange = () => {
        if (watchedExact && !hasExactWatcher(accountId)) finish();
      };
      const waitTimer = window.setTimeout(() => finish(), ms);
      signal.addEventListener('abort', onAbort, { once: true });
      if (watchedExact) watcherWaiters.add(onWatchChange);
    });
  }

  async function verify(candidate, bridge, epoch, startedAt) {
    if (active || stopped || epoch !== generation) return;
    const { task, binding } = candidate;
    const remaining = Math.min(50000, task.remainingMs) - (performance.now() - startedAt);
    if (remaining <= 1000 || !rememberTask(task)) return;
    const controller = new AbortController();
    const flow = { task, binding, bridge, origin: window.location.origin, generation: epoch, controller,
      deadline: performance.now() + remaining - 750, validated: Boolean(binding), submitted: false,
      awaitingFollowup: false, completion: null, completionStatus: '', cancelStatus: 'cancelled' };
    active = flow;
    const account = accounts().find(account => account.id === task.accountId && account.provider === task.provider);
    const providerLabel = window.wbProviders?.labelOf?.(task.provider) || task.provider;
    const info = { requestId: task.requestId, provider: task.provider, providerLabel, accountId: task.accountId,
      accountName: account?.displayName || account?.name || task.accountId, planName: task.planName };
    const phase = next => {
      if (current(flow) && !controller.signal.aborted && performance.now() < flow.deadline) publish({ ...info, phase: next });
    };
    phase('preparing');
    let timeout = 0;
    const armLeaseTimeout = ms => {
      window.clearTimeout(timeout);
      timeout = window.setTimeout(() => abort(flow, 'timeout'), Math.max(100, ms));
    };
    armLeaseTimeout(remaining - 750);
    const submitVerifiedParam = async param => {
      requireCurrent(flow);
      if (typeof param !== 'string' || !param.trim() || param.length > 16384 || /[\r\n\0]/.test(param)) {
        throw new Error('invalid_claim_token');
      }
      phase('submitting');
      const result = await complete(flow, 'verified', param);
      if (current(flow) && result?.accepted !== true) {
        window.wbApp?.toast(isZcode(flow.task.provider)
          ? t('领取验证任务已结束，请到套餐明细查看结果')
          : t('领取验证任务已结束，请查看签到记录'), 'warn');
        return false;
      }
      return true;
    };
    try {
      requireCurrent(flow);
      if (!binding) {
        // 账号元数据没有执行体标志：只有账号配置也明确为旧形状，才兼容旧原生任务。
        if (!bridge.zcodeClaimCaptchaConfig) throw new Error('legacy_claim_unverified');
        const official = await abortable(bridge.zcodeClaimCaptchaConfig(task.accountId), controller.signal);
        requireCurrent(flow);
        if (bindingOf(official, task.accountId, task.provider)
          || ['prefix', 'sceneId', 'region'].some(key => official[key] !== task.config[key])) throw new Error('legacy_claim_changed');
        flow.validated = true;
      }
      if (flow.task.config.engine && flow.task.config.engine !== 'aliyun') {
        if (typeof window.wbClaimCaptcha?.solve !== 'function') throw new Error('captcha_unavailable');
        const token = await abortable(window.wbClaimCaptcha.solve({
          requestId: flow.task.requestId,
          provider: flow.task.provider,
          providerLabel,
          accountName: info.accountName,
          planName: flow.task.planName,
          config: flow.task.config,
        }, controller.signal, { onPhase: phase }), controller.signal);
        const accepted = await submitVerifiedParam(token?.param);
        if (accepted && current(flow)) {
          // 非阿里云提交后延展短唤醒窗口，确保上游拒绝并重发新租约挑战时能及时衔接。
          wakeUntil = Math.max(wakeUntil, Date.now() + 15000);
          const targetKey = accountKey({ provider: flow.task.provider, id: flow.task.accountId });
          if (!wakeQueue.some(item => accountKey(item) === targetKey)) {
            wakeQueue.push({ provider: flow.task.provider, id: flow.task.accountId });
          }
        }
      } else if (flow.task.config.protocol === 'v2' && typeof window.wbAliyunCaptcha?.solve === 'function') {
        await abortable(window.wbAliyunCaptcha.solve(flow.task.config, async param => {
          const accepted = await submitVerifiedParam(param);
          if (!accepted) return { captchaResult: true, bizResult: true };
          const prevRequestId = flow.task.requestId;
          const watchedExact = hasExactWatcher(flow.task.accountId);
          const followupEnd = performance.now() + (watchedExact ? 15000 : 3500);
          flow.awaitingFollowup = true;
          try {
            while (current(flow) && !controller.signal.aborted && performance.now() < followupEnd) {
              await waitFollowup(250, controller.signal, flow.task.accountId, watchedExact);
              if (watchedExact && !hasExactWatcher(flow.task.accountId)) break;
              if (!current(flow) || controller.signal.aborted) break;
              const pollStarted = performance.now();
              let nextPoll = null;
              try {
                nextPoll = await abortable(bridge.zcodeClaimVerification({
                  action: 'poll',
                  provider: flow.task.provider,
                  accountId: flow.task.accountId,
                  clientId,
                  ready: true,
                }), controller.signal);
              } catch (pollErr) {
                if (controller.signal.aborted || pollErr?.name === 'AbortError') throw pollErr;
                continue;
              }
              if (!nextPoll?.task || nextPoll.task.requestId === prevRequestId) continue;
              const currentAcc = accounts().find(a => a.id === flow.task.accountId && a.provider === flow.task.provider);
              if (!currentAcc) break;
              let nextCandidate = null;
              try { nextCandidate = taskOf(nextPoll.task, currentAcc); } catch { continue; }
              if (nextCandidate.task.planId !== flow.task.planId
                || !sameClaimConfig(nextCandidate.task.config, flow.task.config)) {
                continue;
              }
              const nextRem = Math.min(50000, nextCandidate.task.remainingMs) - (performance.now() - pollStarted);
              if (nextRem <= 1000 || !rememberTask(nextCandidate.task)) continue;
              flow.task = nextCandidate.task;
              flow.binding = nextCandidate.binding;
              flow.validated = Boolean(nextCandidate.binding);
              flow.submitted = false;
              flow.completion = null;
              flow.completionStatus = '';
              flow.deadline = performance.now() + nextRem - 750;
              info.requestId = nextCandidate.task.requestId;
              info.planName = nextCandidate.task.planName;
              armLeaseTimeout(nextRem - 750);
              return { captchaResult: false, bizResult: false, continueVerification: true };
            }
          } finally {
            flow.awaitingFollowup = false;
          }
          return { captchaResult: true, bizResult: true };
        }, controller.signal, { protocol: 'v2', onPhase: phase }), controller.signal);
      } else {
        if (typeof window.wbAliyunCaptcha?.requestToken !== 'function') throw new Error('captcha_unavailable');
        const token = await abortable(window.wbAliyunCaptcha.requestToken(task.config, controller.signal, { onPhase: phase }), controller.signal);
        await submitVerifiedParam(token?.param);
      }
      // accepted 只代表后端接收了验证结果，不代表套餐领取成功。
    } catch (error) {
      if (epoch === generation && sourceCurrent(flow) && watchers.size === 0) pausedUntil = Date.now() + 5 * 60000;
      const wasCancelled = controller.signal.aborted || ['CaptchaCancelledError', 'AbortError'].includes(error?.name);
      if (!flow.submitted) {
        try { await complete(flow, wasCancelled ? flow.cancelStatus : 'failed'); } catch {}
      }
      if (!stopped && epoch === generation && sourceCurrent(flow)) {
        window.wbApp?.toast(flow.completionStatus === 'verified'
          ? t('验证提交结果未确认，请查看签到记录，勿重复领取')
          : isZcode(task.provider)
            ? t('本次自动领取未完成验证，请在套餐明细中手动领取')
            : t('本次领取未完成验证，请重新签到'), 'warn');
      }
    } finally {
      window.clearTimeout(timeout);
      if (active === flow) { active = null; publish(null); }
      if (epoch === generation) scheduleNext(watchers.size > 0 || hasWake() ? WATCH_POLL_MS : POLL_MS);
    }
  }

  function wake(targets) {
    if (stopped || !window.workbuddyDesktop?.zcodeClaimVerification) return;
    wakeUntil = Math.max(wakeUntil, Date.now() + WAKE_WINDOW_MS);
    const seen = new Set(wakeQueue.map(accountKey));
    const candidates = Array.isArray(targets) && targets.length > 0
      ? targets
          .filter(target => target && text(target.accountId) && providerValid(target.provider))
          .map(target => ({ id: target.accountId.trim(), provider: target.provider }))
      : accounts().map(account => ({ id: account.id, provider: account.provider }));
    for (const candidate of candidates) {
      const key = accountKey(candidate);
      if (!seen.has(key)) {
        seen.add(key);
        wakeQueue.push(candidate);
      }
    }
    if (!active && watchers.size === 0 && wakeQueue.length === 0) return;
    nextPollAt = 0;
    scheduleNext(0);
  }

  function watch(accountId = '', provider = '') {
    const token = ++watchSeq;
    watchers.set(token, {
      accountId: typeof accountId === 'string' ? accountId.trim() : '',
      provider: typeof provider === 'string' ? provider.trim() : '',
    });
    pausedUntil = 0;
    nextPollAt = 0;
    if (!stopped) scheduleNext(0);
    return () => {
      watchers.delete(token);
      notifyWatchers();
    };
  }

  function cancel() {
    if (active && !active.submitted) abort(active);
  }

  function start() {
    stopped = false;
    subscribe();
    scheduleNext(0);
  }

  function stop() {
    stopped = true;
    generation++;
    window.clearTimeout(timer);
    timer = 0;
    wakeQueue = [];
    wakeUntil = 0;
    watchers.clear();
    notifyWatchers();
    const flow = active;
    if (flow) { abort(flow); active = null; }
    publish(null);
    unsubscribe?.();
    unsubscribe = null;
  }

  window.wbZcodeClaimVerification = { cancel, status: () => value, watch, wake };
  window.addEventListener('wb:app-ready', () => { subscribe(); scheduleNext(0); });
  window.addEventListener('pagehide', stop);
  window.addEventListener('pageshow', start);
  window.addEventListener('visibilitychange', () => { if (!stopped) { guard(); scheduleNext(0); } });
  if (document.readyState === 'loading') document.addEventListener('DOMContentLoaded', start, { once: true });
  else start();
})();
