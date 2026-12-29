//! 前端桥接脚本。
//!
//! 界面代码（desktop-tauri/ui/）依赖 `window.workbuddyDesktop` 这个接口。
//! 这里在页面脚本执行前注入同名对象，把每个方法映射到 Tauri 的 invoke。
//!
//! 保持接口名与签名稳定是有意为之：界面代码里不提 Tauri，将来换壳也不用动界面。
//! 路径拼接与入参整形集中在本文件，便于与后端路由对照排查。
//!
//! 注：invoke 在调用时才去取（而不是定义时捕获），这样不依赖注入时序 ——
//! 初始化脚本与 Tauri 内核脚本的先后顺序变化都不会让桥接失效。
//!
//! ── 平台标识为什么由壳注入而不是前端自己嗅探 ──────────────────
//! 界面里有若干「这个功能在 macOS 上不可用」的裁剪（例如导入桌面端登录态：
//! 它读的是各家 Windows 客户端的登录态文件与 DPAPI 密文）。用 UA 嗅探在
//! WebView 里并不可靠（各平台 UA 形态会变，且 UA 表达的是「像什么浏览器」，
//! 不是「哪个编译目标」），而壳知道确切答案 —— `cfg!(target_os)` 是编译期的。
//! 因此这里注入 `platform`，界面按它裁剪，判断口径只有一处。

/// 本进程的编译目标平台（`"macos"` / `"windows"` / `"linux"`）。
///
/// 用 `cfg!` 而不是运行期探测：界面要裁剪的那些差异是**编译期**就定死的
/// （哪些平台有 DPAPI、哪些平台能读 `%APPDATA%`），不是运行环境决定的。
fn target_platform() -> &'static str {
    if cfg!(target_os = "macos") {
        "macos"
    } else if cfg!(target_os = "windows") {
        "windows"
    } else {
        "linux"
    }
}

/// 桥接脚本全文：模板里的 `__AGENT2API_PLATFORM__` / `__AGENT2API_TITLE__`
/// 换成 [`target_platform`] 与 [`crate::app_title`]。
///
/// 为什么用占位替换而不是 `format!`：脚本里有大量 `{}`（对象字面量、模板串），
/// 走 `format!` 得把它们全转义成 `{{}}`，改一次脚本就要小心翼翼地对一遍括号。
/// 一个不会被误伤的长占位名更稳。
pub fn bridge_js(client_version: &str) -> String {
    let mut script = BRIDGE_JS
        .replace("/*__REMOTE_STREAM__*/", include_str!("remote/stream.js"))
        .replace("/*__DESKTOP_CONNECTION__*/", include_str!("remote/context.js"))
        .replace("__AGENT2API_REMOTE__", if crate::remote::remote() { "true" } else { "false" })
        .replace("__AGENT2API_PLATFORM__", target_platform())
        .replace("__AGENT2API_VERSION__", client_version)
        .replace("__AGENT2API_TITLE__", crate::app_title());
    if crate::remote::remote() { script.push_str(agent2api_server::web_shim::shim_js()); }
    script
}

const BRIDGE_JS: &str = r#"
(() => {
  /*__DESKTOP_CONNECTION__*/
  const invokeRaw = (command, args) => {
    const internals = window.__TAURI_INTERNALS__;
    if (!internals || typeof internals.invoke !== 'function') {
      return Promise.reject(new Error('桌面运行时不可用（Tauri 未初始化）'));
    }
    return internals.invoke(command, target ? { ...args, connection: target.connection } : args);
  };

  /**
   * 把命令的失败值统一成 Error。
   *
   * Tauri 在命令返回 `Err` 时，rejection 携带的是**序列化后的错误值本身**，
   * 不是 Error 对象 —— 本项目的命令错误类型是 String，于是界面拿到的是一个
   * 裸字符串，`error.message` 为 undefined，所有 `操作失败：${error.message}`
   * 都显示成「操作失败：undefined」（真实发生过：小浣熊刷新 token 被上游 401
   * 拒绝时，界面只显示 undefined，用户看不到「authorization_verify_error」）。
   *
   * 界面有 50 多处 `error.message`，逐个改成兼容写法既啰嗦又容易漏；统一在
   * 桥接层包一次，界面代码与 Electron 时代完全一致（那时 preload 抛的也是 Error）。
   * 非字符串的失败值（将来若改成结构化错误对象）原样透出，交给界面自己取字段。
   */
  const asError = failure => {
    if (failure instanceof Error) return failure;
    if (typeof failure === 'string') return new Error(failure);
    // 结构化错误：尽量取一个可读消息，取不到就整体 JSON 化（总比 undefined 强）
    if (failure && typeof failure === 'object') {
      const message = failure.message ?? failure.error ?? failure.msg;
      if (typeof message === 'string' && message) return new Error(message);
      try {
        return new Error(JSON.stringify(failure));
      } catch {
        return new Error('操作失败（错误信息无法序列化）');
      }
    }
    return new Error(String(failure ?? '操作失败'));
  };

  const isConnectionFailure = (command, message) => {
    if (command === 'remote_stream_open') {
      return message.startsWith('无法连接') || message.startsWith('等待服务器') || message.startsWith('读取服务器响应失败');
    }
    if (command !== 'api_request' && command !== 'api_request_text') return false;
    return (
      message.startsWith('无法连接本地代理') ||
      message.startsWith('本地网关启动失败') ||
      message.startsWith('本地网关正在退出') ||
      message.startsWith('本地网关启动状态不可用') ||
      message.startsWith('无法连接服务器') ||
      message.startsWith('等待服务器') ||
      message.startsWith('读取服务器响应失败') ||
      message.startsWith('服务器未返回 Agent2API 数据（HTTP 502') ||
      message.startsWith('服务器未返回 Agent2API 数据（HTTP 503') ||
      message.startsWith('服务器未返回 Agent2API 数据（HTTP 504')
    );
  };
  const emitNetworkStatus = (ok, reason = '') => {
    try {
      window.dispatchEvent(new CustomEvent('wb:network-status', { detail: { ok, reason } }));
    } catch { /* 忽略 */ }
  };

  let redirectingRemoteLogin = false;
  const redirectRemoteLogin = (command, message) => {
    if (!target || redirectingRemoteLogin) return;
    if (
      command !== 'api_request' &&
      command !== 'api_request_text' &&
      command !== 'direct_credentials' &&
      command !== 'remote_stream_open' &&
      command !== 'start_login' &&
      command !== 'open_managed_login' &&
      command !== 'start_autoclaw_oauth_login'
    ) return;
    if (message !== '需要登录远端服务器' && message !== '远端登录已过期，请重新登录') return;
    if (typeof window === 'undefined' || window.location.pathname.endsWith('/login.html')) return;
    redirectingRemoteLogin = true;
    window.location.replace(`login.html${window.location.search}`);
  };

  /**
   * 调用命令并把失败值归一成 Error —— **所有命令都走这里**（定义成 invoke
   * 而不是让各调用点自己包，避免将来新增方法时漏掉）。
   */
  const invoke = (command, args) =>
    invokeRaw(command, args).then(
      result => {
        if (command === 'api_request' || command === 'api_request_text' || command === 'remote_stream_open') {
          emitNetworkStatus(true);
        }
        return result;
      },
      failure => {
        const error = asError(failure);
        if (isConnectionFailure(command, error.message)) {
          emitNetworkStatus(false, error.message);
        }
        redirectRemoteLogin(command, error.message);
        throw error;
      },
    );

  /** 统一调用管理 API：返回后端 data，失败时抛错（界面按原有 try/catch 处理） */
  const call = (method, path, body) =>
    invoke('api_request', { request: { method, path, body: body === undefined ? null : body } });

  /** 把渲染层的筛选条件转成查询串 */
  const toQuery = query => {
    if (!query) return '';
    if (typeof query === 'string') return query.startsWith('?') || query === '' ? query : '?' + query;
    // URLSearchParams 本身就是可用的查询串，直接取出来 —— 落到下面的
    // Object.entries 会得到空数组（它的数据不是自有可枚举属性），静默变成
    // 「没有参数」：调用方以为带了筛选条件、实际发的是全量请求
    //（曾经的清空事故：筛选清空变成了清空全部）。这里兜住，别让它再发生。
    if (query instanceof URLSearchParams) {
      const text = query.toString();
      return text ? '?' + text : '';
    }
    const params = new URLSearchParams();
    for (const [key, value] of Object.entries(query)) {
      if (value === undefined || value === null || value === '') continue;
      params.append(key, String(value));
    }
    const text = params.toString();
    return text ? '?' + text : '';
  };

  /**
   * 订阅后端事件。Tauri 的 listen 是异步的，这里同步返回取消函数，
   * 与原 preload 的用法（返回值即 unsubscribe）保持一致。
   *
   * target 缺省为 Any —— 后端 `emit` 的应用事件（login:state 等）对任何
   * 监听 target 都投递。但窗口**内置**事件（tauri://resize 等）不一样：
   * 壳侧按窗口 label 定向投递（Tauri 的 emit_to_window 只放行 Window /
   * WebviewWindow 两种监听 target，对 Any 一律不投），订阅它们必须传
   * 当前窗口的 target —— 见 onWindowResize。
   */
  const on = (event, callback, target, onReady) => {
    let unlisten = null;
    let disposed = false;
    invoke('plugin:event|listen', {
      event,
      target: target || { kind: 'Any' },
      handler: window.__TAURI_INTERNALS__.transformCallback(evt => callback(evt && evt.payload)),
    })
      .then(fn => {
        if (disposed && typeof fn === 'function') fn();
        else unlisten = fn;
        if (!disposed) onReady?.();
      })
      .catch(error => console.warn('订阅事件失败:', event, error));
    return () => {
      disposed = true;
      if (typeof unlisten === 'function') unlisten();
    };
  };

  on('management-session-changed', () => {
    window.dispatchEvent(new Event('wb:management-session-changed'));
  });

  window.workbuddyDesktop = {
    target,
    remoteRequest: (method, path, body, apiKey) => invoke('api_request', { request: { method, path, body, apiKey } }),
    serverAction: (action, input = {}) => invoke('server_action', { action, input }),
    // ── 平台 ──
    // 壳的编译目标平台（'macos' / 'windows' / 'linux'）。界面用它裁剪
    // 各平台不可用的功能（见文件头「平台标识」一节）。
    platform: '__AGENT2API_PLATFORM__',
    // 运行时桌面安装包版本号（远端模式下用于展示和版本兼容性对比）。
    clientVersion: '__AGENT2API_VERSION__',

    // ── 标题 ──
    // 应用标题（窗口标题、托盘提示同一份文案，见壳的 app_title）。开发版
    // 带 "Dev" 标记 —— 自绘标题栏与 document.title 都按它显示，两个实例
    // 同时跑时界面上一眼能分清。
    title: '__AGENT2API_TITLE__',

    // ── 界面直连网关的管理凭证 ────────────────────────────────
    // 桌面页面与 HTTP 网关跨源，不能靠 cookie；桥返回本机壳的短效会话。
    // 模型调用仍由界面显式选择 Key，管理会话不能替代模型授权。
    directCredentials: refresh => invoke('direct_credentials', { base: target?.base, refresh: refresh === true }),
    saveAssistantImage: id => invoke('save_assistant_image', { id: String(id || '') }),
    saveToolImage: id => invoke('save_tool_image', { id: String(id || '') }),
    saveModelTestImage: id => invoke('save_model_test_image', { id: String(id || '') }),
    saveBase64File: (filename, contentBase64) => invoke('save_base64_file', { filename: String(filename || ''), contentBase64: String(contentBase64 || '') }),

    // ── 会话 ──
    getState: query => call('GET', '/api/session' + toQuery({
      accounts: 'index',
      ...(query && typeof query === 'object' ? query : {}),
    })),
    openManagedLogin: (flow, interaction) => invoke('open_managed_login', { flow, interaction }),
    startLogin: (edition, mode, provider, socialRestore, options) =>
      invoke('start_login', {
        edition: edition || 'cn',
        mode: mode || 'embedded',
        // provider 缺省留给 Rust 侧兜底成 workbuddy：老界面（或将来别处的调用点）
        // 不传它时必须走原来那条链，这里不做猜测式整形
        provider: provider || null,
        // 第四参仍是第三方入口开关；动态登录 options 只能占第五参，不能挤掉它。
        socialRestore: socialRestore === true,
        ...(options === undefined ? {} : { options }),
      }),
    // URL / 裸 code 都原样交给网关；accepted / pending 不是登录完成，startLogin
    // 仍须等 /wait 的 done 才返回成功。这里只 invoke 一次；gateway 对 callback 与
    // interaction 的精确 POST 禁止 401 自动重放，也覆盖动态表单直接调用 api_request。
    submitLoginCallback: (state, callbackUrl) =>
      call('POST', '/api/session/login/callback', {
        state: String(state ?? ''),
        callbackUrl: String(callbackUrl ?? ''),
      }),
    getLoginState: () => invoke('login_state'),
    cancelLogin: state => invoke('cancel_login', state === undefined ? {} : { state: String(state ?? '') }),
    // ── AutoClaw 国际版 OAuth（**授权地址由界面先拿好**）──────────
    // 与 startLogin 的区别：那条是「壳去问后端要地址」，这条是「界面已经
    // 拿到地址了，壳只负责开窗口并等待」。原因是这条链前面有一次**必须在
    // 浏览器里跑完**的强制风控验证码（阿里云 SDK），而主窗口就是那个环境
    // —— 顺序因此被倒过来（见 commands.rs 的 start_autoclaw_oauth_login）。
    //
    // state / authUrl 来自 `POST /api/session/login/oauth/start`，
    // 界面原样把它们交给这里；两个都不能为空（壳侧会拒绝）。
    startAutoclawOauthLogin: (state, authUrl, mode) =>
      invoke('start_autoclaw_oauth_login', {
        state: String(state || ''),
        authUrl: String(authUrl || ''),
        // 缺省内嵌窗口：与另外几家的默认一致（系统浏览器是可选方式）
        mode: mode === 'external' ? 'external' : 'embedded',
      }),
    // AutoClaw OAuth 的两条前置查询（都直接走网关，不经壳）：
    //   captchaConfig 取风控配置（前端据此初始化阿里云 SDK）；
    //   oauthStart    带验证码参数换授权地址。
    // 放在这里而不是让界面自己拼路径：桥接层是「界面 → 网关」的唯一入口，
    // 绕开它（直接 invoke('api_request')）会丢掉 asError 的错误归一化
    // —— 那时 rejection 携带的是裸字符串，`error.message` 是 undefined，
    // 界面会显示成「登录失败：undefined」（见 sendSmsCode 的同款说明）。
    getAutoclawOauthCaptchaConfig: (provider, proxy) =>
      call('POST', '/api/session/login/oauth/captcha-config', {
        ...(provider ? { provider: String(provider) } : {}),
        ...(proxy !== undefined ? { proxy } : {}),
      }),
    startAutoclawOauth: (provider, vendor, captchaVerifyParam, proxy) =>
      call('POST', '/api/session/login/oauth/start', {
        ...(provider ? { provider: String(provider) } : {}),
        vendor: String(vendor || ''),
        captchaVerifyParam: String(captchaVerifyParam || ''),
        ...(proxy !== undefined ? { proxy } : {}),
      }),
    // ── ZCode 限时套餐领取（三个薄封装，直接打账号子路径接口）──────
    // 与上面 AutoClaw 那三个方法同一形态，**两处必须成对存在**：本文件是
    // 桌面壳的桥接，`server/src/web_shim.rs` 是 headless 面板的桥接 ——
    // 只加一边时，另一形态下的界面会报「当前环境不支持领取（桥接方法缺失）」
    // （zcode-claim.js 的 `api?.zcodeClaimPreview` 判定）。
    //
    // 契约（详见 `api/zcode_claim.rs` 的模块头）：
    //   · captchaConfig 拿阿里云风控配置（前端用它初始化滑块 SDK）；
    //     返回 `{enabled:false}` 表示上游此刻不要验证码 —— 前端**不该**弹滑块；
    //   · preview 只读探测，返回 `{plans:[...], deployed}`；
    //     `deployed:false` = 活动接口尚未部署（开抢前的正常状态，不是错误）；
    //   · claim 真正领取；`captchaVerifyParam` **可以为空**（上游此刻不要验证码
    //     时就不带那个头，见 `claim::claim` 的注释）。**业务失败也走 200**，
    //     由 `ok:false` + `failure` 表达（前端据此选提示文案）；返回里的
    //     `claimedAt` 是领取状态的落库时刻，前端拿它把按钮切成「今日已领」。
    zcodeClaimCaptchaConfig: accountId =>
      call('POST', `/api/accounts/${encodeURIComponent(String(accountId || ''))}/zcode-claim/captcha-config`),
    zcodeClaimPreview: accountId =>
      call('POST', `/api/accounts/${encodeURIComponent(String(accountId || ''))}/zcode-claim/preview`),
    zcodeClaim: (accountId, planOrPayload, captchaVerifyParam, captchaRegion) => {
      const body = planOrPayload && typeof planOrPayload === 'object' && !Array.isArray(planOrPayload) ? {
        provider: planOrPayload.provider, accountId: planOrPayload.accountId, configId: planOrPayload.configId,
        planId: planOrPayload.planId, captchaVerifyParam: planOrPayload.captchaVerifyParam,
        captchaRegion: planOrPayload.captchaRegion,
      } : {
        planId: planOrPayload ? String(planOrPayload) : '',
        captchaVerifyParam: String(captchaVerifyParam || ''),
        captchaRegion: captchaRegion ? String(captchaRegion) : '',
      };
      return call('POST', `/api/accounts/${encodeURIComponent(String(accountId || ''))}/zcode-claim`, body);
    },
    // ── ZCode 活动套餐通道的验证码令牌池（见 core/providers/zcode/captcha.rs）──
    // 它与上面三条**不是一回事**：那三条服务「领套餐」（用户动作，拖滑块拿串）；
    // 这两条服务**转发** —— 活动套餐的推理端点每条请求都要一个当次铸的令牌，而
    // 转发在后台发生，票据只由用户主动验证后提交；查询可以无参读概览，
    // 实际验证必须携带账号，WASM 提交还需 provider/accountId/configId 绑定。
    zcodeClaimVerification: payload => call('POST', '/api/zcode/claim-verification', payload),
    zcodeCaptchaStats: (accountId, provider) => call('GET', '/api/zcode/captcha' + toQuery({
      accountId: accountId == null ? '' : String(accountId),
      provider: provider == null ? '' : String(provider),
    })),
    pushZcodeCaptchaTokens: payload => {
      // 旧原生调用仍传数组；WASM 必须原样保留三项绑定，不能丢失后退到全局池。
      const body = Array.isArray(payload) ? { tokens: payload } : {
        provider: payload?.provider, accountId: payload?.accountId, configId: payload?.configId,
        tokens: Array.isArray(payload?.tokens) ? payload.tokens.map(item => ({ param: item?.param })) : [],
      };
      return call('POST', '/api/zcode/captcha', body);
    },
    onLoginState: callback => on('login:state', callback),
    // 动态登录说明、/wait 的 pending.hint 及已校验的系统浏览器授权链接（不含用户输入或凭据）。
    onLoginProgress: callback => on('login:progress', callback),
    // KukuAI 短信登录的窗口进度（壳侧监视任务推送，见 `start_kuku_sms`）：
    // {status: 'opening'|'filling'|'sending'|'sent'|'captcha'|'timeout'}。
    // 面板提示行据此实时显示，用户不会「点了没反应」。
    onKukuSmsStatus: callback => on('login:kuku-status', callback),
    refreshSession: async () => {
      await call('POST', '/api/session/refresh', {});
      return call('GET', '/api/session');
    },
    logout: async () => {
      await call('POST', '/api/session/logout', {});
      return call('GET', '/api/session');
    },

    // ── 配置 ──
    getConfig: () => call('GET', '/api/config'),
    saveConfig: payload => call('POST', '/api/config', payload),

    // ── 模型清单 ──
    // 手动刷新（「获取模型」弹窗）：只刷支持远程目录的家、强制绕过缓存，
    // 返回 `{results, refreshed, skipped, failed, models}` —— `models` 是
    // **session 形状**的聚合清单（同 /api/session 的那份），给「就地重绘
    // /api/session 快照」的调用方用；模型管理页那份 manage 视图（左栏计数、
    // 行的「来源」列）不在其中 —— 它由调用方在刷新落地后自己重拉
    // （见 models-fetch-modal.js 的 onRefreshed）。
    //
    // 可选入参两个键，都是新增的可选维度（老调用方不传 = 各家按默认选取 + 全部家）：
    //   · `{accounts: {providerId: accountId}}`：「获取模型」弹窗每行的
    //     「模型来源」下拉点名的账号（用谁去打该家的目录接口）；逐条结果里带
    //     `accountId` 供界面回读。
    //   · `{providers: [providerId, ...]}`：本次刷新的**范围白名单**，名单外的家
    //     不打网络也不进结果（弹窗按「模型管理页实有清单的家 ∪ 有启用账号的家」
    //     组装，见 models-fetch-modal.js 的 scopeProviders）。
    refreshModels: payload => call('POST', '/api/models/refresh', payload || {}),
    // 模型管理（启停 / 映射）：写接口都返回最新 {models, mappings, reasoningLevels}
    // 映射照抄 OmniProxy 语义：对外名自由命名（允许与上游 id 同名），同一对外名
    // 可在不同提供商各建一条（主备）；provider 为空 = 旧版全局语义
    //
    // 第 4 个参数是**思考等级绑定**（照抄 OmniProxy 的手动绑定列表，见
    // 模型管理页的下拉）：省略 = 不动已有等级（旧调用点的行为），
    // '' / null = 清成「不覆盖」，其它字符串 = 设成该等级。
    // 第 5 个参数是**映射开关**（chip 上的小滑块）：省略 = 不动，bool = 显式开 / 关。
    // 后端按「请求体里有没有这个键」区分三态，所以两个可选参数都展开成条件键 ——
    // 直接塞 `reasoning: reasoning || ''` 会把「不改」也变成「清空」，
    // 那是一次静默的数据丢失。
    getModelManage: () => call('GET', '/api/models/manage'),
    getClientIdentification: () => call('GET', '/api/client-identification'),
    saveClientIdentification: payload => call('PUT', '/api/client-identification', payload),
    previewClientIdentification: payload => call('POST', '/api/client-identification/preview', payload),
    getCompactRoutes: () => call('GET', '/api/models/compact-routes'),
    saveCompactRoutes: payload => call('PUT', '/api/models/compact-routes', payload),
    // 标题生成路由：与压缩路由同一形态（GET 配置 + 可选模型 + 修订号，PUT 整块保存）
    getTitleRoutes: () => call('GET', '/api/models/title-routes'),
    saveTitleRoutes: payload => call('PUT', '/api/models/title-routes', payload),
    setModelState: payload => call('POST', '/api/models/state', payload),
    setModelStatesBatch: payload => call('POST', '/api/models/state/batch', payload),
    setAutoEnableNewModels: enabled => call('POST', '/api/models/auto-enable', { autoEnableNewModels: Boolean(enabled) }),
    addModelMapping: (alias, target, provider, reasoning, enabled, create, ownedBy) => call('POST', '/api/models/mappings', {
      alias, target, provider,
      ...(reasoning === undefined ? {} : { reasoning }),
      ...(enabled === undefined ? {} : { enabled }),
      ...(create === undefined ? {} : { create }),
      ...(ownedBy === undefined ? {} : { ownedBy }),
    }),
    removeModelMapping: (alias, target, provider) => call('POST', '/api/models/mappings/remove', { alias, target, provider }),
    // 自定义模型（手动登记上游目录里没有的模型）。「移除」而不是「隐藏」——
    // 见后端 `api::model_manage::remove_custom` 的说明。
    addCustomModel: (provider, id) => call('POST', '/api/models/custom', { provider, id }),
    removeCustomModel: (provider, id) => call('POST', '/api/models/custom/remove', { provider, id }),
    // 能力位覆盖（只服务内置家；自定义家走 /api/custom-providers/models 的
    // 整表保存，见后端 handler 的说明）。`capabilities` 各键三态：不给 = 不改、
    // null = 恢复清单原值、给值 = 覆盖。
    setModelCapabilities: (provider, id, capabilities) => call('POST', '/api/models/capabilities', { provider, id, capabilities }),
    // 模型测试：以这一行的上游模型发一次**真实**请求（走生产转发链路、
    // 会消耗额度），候选被收窄到「这一家 × 指定的账号」，见后端
    // `api::model_test` 的模块头。
    //
    // payload 里各键都可选（键名就是后端请求体的键）：`account_id` 缺省 =
    // 全局优先级队列挑第一个；`prompt` / `system_prompt` / `reasoning` /
    // `stream` 缺省 = 最小请求；`test_id` 由前端生成 —— 测试跑着的时候可以用既有的
    // `terminateStatsRequest(id)` 把它掐掉（桌面壳的 invoke 没有 abort，
    // 这是前端唯一能中止在途测试的手段，见后端那段说明）。
    // 结论失败也返回 2xx：上游的错误在返回值的 status / error 里
    testModel: (payload, apiKey) => invoke('api_request', { request: {
      method: 'POST', path: '/api/models/test', body: payload || {}, apiKey: String(apiKey || ''),
    } }),
    getModelApiKeys: () => call('GET', '/api/model-access/keys'),
    // 模型行为指纹检测：参考库状态 / 拉取更新 / 生成探针 / 本地比对评分
    getFingerprintStatus: () => call('GET', '/api/models/fingerprint/status'),
    refreshFingerprintBank: () => call('POST', '/api/models/fingerprint/refresh', {}),
    generateFingerprintChallenges: payload => call('POST', '/api/models/fingerprint/challenges', payload || {}),
    analyzeFingerprint: payload => call('POST', '/api/models/fingerprint/analyze', payload || {}),
    getFingerprintRecords: () => call('GET', '/api/models/fingerprint/records'),
    saveFingerprintRecord: payload => call('POST', '/api/models/fingerprint/records', payload || {}),
    deleteFingerprintRecord: payload => call('POST', '/api/models/fingerprint/records/delete', payload || {}),

    // ── 网关 API Key（多把）──
    getKeys: () => call('GET', '/api/keys'),
    createKey: payload => call('POST', '/api/keys', payload || {}),
    updateKey: (id, patch) => call('PATCH', '/api/keys/' + encodeURIComponent(id), patch),
    deleteKey: id => call('DELETE', '/api/keys/' + encodeURIComponent(id)),
    cloneKey: id => call('POST', '/api/keys/' + encodeURIComponent(id) + '/clone', {}),
    resetKeyUsage: id => call('POST', '/api/keys/' + encodeURIComponent(id) + '/reset-usage', {}),

    // ── 多账号 ──
    getAccounts: query => call('GET', '/api/accounts' + toQuery(query)),
    queryAccounts: query => call('POST', '/api/accounts/query', query || {}),
    getAccountSelection: query => call('POST', '/api/accounts/selection', query || {}),
    getAccount: id => call('GET', '/api/accounts/' + encodeURIComponent(id)),
    getAccountSorting: () => call('GET', '/api/accounts/sorting'),
    saveAccountSorting: payload => call('PUT', '/api/accounts/sorting', payload || {}),
    getProviderGroups: () => call('GET', '/api/accounts/provider-groups'),
    saveProviderGroups: payload => call('PUT', '/api/accounts/provider-groups', payload || {}),
    // switchAccount 仅把账号移到全局队列第一位，不改变启用状态
    switchAccount: id => call('POST', '/api/accounts/current', { id }),
    refreshAccountToken: id => call('POST', '/api/accounts/refresh', id ? { id } : {}),
    removeAccount: id => call('DELETE', '/api/accounts/' + encodeURIComponent(id)),
    updateAccount: (id, patch) => call('PATCH', '/api/accounts/' + encodeURIComponent(id), patch),
    // 整队重排（账号页分组模式）：账号拖完组 / 拖完行之后，把**新队列整条**交上来
    // （从队首到队尾的 id 数组）。后端按顺序把全局 priority 编成 0、1、2…，所以
    // 「组顺位 + 组内顺位」一次落库，不存在逐条 PATCH 的中间态。
    reorderAccounts: queue =>
      call('POST', '/api/accounts/reorder', {
        queue: Array.isArray(queue) ? queue.map(item => String(item)) : [],
      }),
    moveAccount: (id, direction) =>
      call('POST', '/api/accounts/' + encodeURIComponent(id) + '/move', {
        direction: direction === 'down' ? 'down' : 'up',
      }),
    // 清除限流标记（账号页「限流明细」面板）：model 缺省 = 清掉该账号全部模型的标记
    clearRateLimits: (id, model, includeProvider) =>
      call('POST', '/api/accounts/' + encodeURIComponent(id) + '/rate-limits/clear',
        model ? { model } : { includeProvider: includeProvider === true }),
    // 按需查看单账号明文凭证（高敏操作，需二次确认/密码校验）
    revealAccountCredentials: (id, payload) =>
      call('POST', '/api/accounts/' + encodeURIComponent(id) + '/reveal-credentials', payload || {}),
    // ── 账号路由（策略 / 粘性 / 退避 / 垫底 / 熔断 + 队列可见化）──
    getRoutingErrors: () => call('GET', '/api/routing/errors'),
    saveRoutingErrors: payload => call('PUT', '/api/routing/errors', payload),
    getRoutingParallel: () => call('GET', '/api/routing/parallel'),
    saveRoutingParallel: payload => call('PUT', '/api/routing/parallel', payload),
    getRoutingConfig: () => call('GET', '/api/routing'),
    getRoutingWorkspace: (model, options) => call('GET', '/api/routing/workspace' + toQuery({ model, rev: options && options.rev })),
    saveRoutingProfile: payload => call('PUT', '/api/routing/profile', payload || {}),
    getRoutingGroups: () => call('GET', '/api/routing/groups'),
    saveRoutingGroup: payload => call('PUT', '/api/routing/groups', payload),
    previewRouting: payload => call('POST', '/api/routing/preview', payload),
    getRoutingSticky: model => call('GET', '/api/routing/sticky' + toQuery({ model })),
    clearRoutingSticky: payload => call('POST', '/api/routing/sticky/clear', payload || {}),
    getRoutingStickyCandidates: id => call('GET', '/api/routing/sticky/candidates' + toQuery({ id })),
    rebindRoutingSticky: payload => call('POST', '/api/routing/sticky/rebind', payload || {}),
    getRoutingReplays: query => call('GET', '/api/routing/replays' + toQuery(query)),
    getRoutingFlow: query => call('GET', '/api/routing/flow' + toQuery(query)),
    getRoutingTrace: query => call('GET', '/api/routing/trace' + toQuery(query)),
    getRoutingTraceRequest: query => call('GET', '/api/routing/trace/request' + toQuery(query)),
    setRoutingConfig: patch => call('PUT', '/api/routing', patch || {}),
    // 候选队列可见化（账号页「路由」面板的数据源）：model 缺省 = 不限模型的全局队列
    getRoutingQueue: model =>
      call('GET', '/api/routing/queue' + (model ? '?model=' + encodeURIComponent(model) : '')),
    batchAccounts: payload =>
      call('POST', '/api/accounts/batch', {
        action: String((payload && payload.action) || ''),
        ids: Array.isArray(payload && payload.ids) ? payload.ids : [],
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'proxy')
          ? { proxy: payload.proxy }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'maxConcurrent')
          ? { maxConcurrent: payload.maxConcurrent }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'maxRpm')
          ? { maxRpm: payload.maxRpm }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'rpmWaitSeconds')
          ? { rpmWaitSeconds: payload.rpmWaitSeconds }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'usageQuery')
          ? { usageQuery: payload.usageQuery }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'limiterGroups')
          ? { limiterGroups: payload.limiterGroups }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'limiters')
          ? { limiters: payload.limiters }
          : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'limiterMode')
          ? { limiterMode: payload.limiterMode }
          : {}),
      }),

    // ── 出网代理 ──
    getProxies: () => call('GET', '/api/proxies'),
    testProxy: payload => {
      const body = {};
      if (payload && typeof payload === 'object' && !Array.isArray(payload)) {
        if (typeof payload.id === 'string' && payload.id) body.id = payload.id;
        // proxy 允许显式 null（测直连），因此按字段存在性判断
        else if (Object.prototype.hasOwnProperty.call(payload, 'proxy')) body.proxy = payload.proxy;
      }
      return call('POST', '/api/proxies/test', body);
    },
    // ── Agent（本机 AI 客户端的配置接管）──
    // 与 `server/src/web_shim.rs` 的同名方法成对存在（教训同上）。契约见
    // `api::agents` 的模块头：
    //   · getAgents           全部客户端 + 用户配置 + 安装状态 + 派生读数
    //   · saveAgentProfiles   保存一个客户端的配置列表（不写客户端文件）
    //   · applyAgentProfile   写进客户端文件（单配置整段覆写 / 多配置只改
    //                         enabled），写前自动备份；响应带 `applied`
    //   · previewAgentProfile 写入预览（不落盘），响应带 `changed` 行号
    //   · restoreAgentClient  按最近一次备份还原
    //   · importAgentClient   从客户端现有文件里读回一套配置
    //   写操作都返回整份 `{clients}`（就地替换，页面不必再拉一次）。
    getAgents: options => call('GET', '/api/agents' + (options && options.refresh ? '?refresh=1' : '')),
    getAgentModels: gatewayKeyId => call('GET', '/api/agents/models' + (gatewayKeyId == null ? '' : '?gatewayKeyId=' + encodeURIComponent(gatewayKeyId))),
    saveAgentProfiles: payload => call('POST', '/api/agents/profiles', payload || {}),
    applyAgentProfile: payload => call('POST', '/api/agents/apply', payload || {}),
    previewAgentProfile: payload => call('POST', '/api/agents/preview', payload || {}),
    restoreAgentClient: payload => call('POST', '/api/agents/restore', payload || {}),
    importAgentClient: payload => call('POST', '/api/agents/import', payload || {}),
    // ── 本机 Agent 配置（连接远程服务器时操作当前电脑的客户端文件与资源）──
    getClientAgents: options => call('GET', '/api/client-agents' + (options && options.refresh ? '?refresh=1' : '')),
    saveClientAgentProfiles: payload => call('POST', '/api/client-agents/profiles', payload || {}),
    applyClientAgentProfile: payload => call('POST', '/api/client-agents/apply', payload || {}),
    previewClientAgentProfile: payload => call('POST', '/api/client-agents/preview', payload || {}),
    restoreClientAgentClient: payload => call('POST', '/api/client-agents/restore', payload || {}),
    importClientAgentClient: payload => call('POST', '/api/client-agents/import', payload || {}),
    getLocalDirectStatus: () => call('GET', '/api/agents/local-direct'),
    saveLocalDirectSettings: payload => call('PUT', '/api/agents/local-direct', payload || {}),
    syncLocalDirect: payload => call('POST', '/api/agents/local-direct/sync', payload || {}),
    getClientLocalDirectStatus: () => call('GET', '/api/agents/client-local-direct'),
    saveClientLocalDirectSettings: payload => call('PUT', '/api/agents/client-local-direct', payload || {}),
    syncClientLocalDirect: payload => call('POST', '/api/agents/client-local-direct/sync', payload || {}),
    renameClientLocalDirectDevice: payload => call('PUT', '/api/agents/client-local-direct/device-name', payload || {}),
    getClientDeviceIdentity: () => call('GET', '/api/client-collectors/device'),

    // ── 代理池（「网络代理」页）──
    // 与 `server/src/web_shim.rs` 的同名方法成对存在（那个文件是 headless
    // 面板的桥）：只加一边时，另一形态下的页面会报「桥接方法缺失」——
    // 标题栏那一族方法有同样的教训，见 zcode-claim 那段的说明。
    // 写操作返回最新代理列表；测试失败以 success:false 表达。
    getProxyPool: () => call('GET', '/api/proxies/pool'),
    createProxyPoolItem: payload => call('POST', '/api/proxies/pool', payload || {}),
    updateProxyPoolItem: payload => call('POST', '/api/proxies/pool/update', payload || {}),
    setProxyPoolItemEnabled: payload => call('POST', '/api/proxies/pool/enable', payload || {}),
    removeProxyPoolItem: (id, options) => call('POST', '/api/proxies/pool/remove', {
      id: String(id || ''),
      ...(options && options.resetUpdateProxy === true ? { resetUpdateProxy: true } : {}),
    }),
    testProxyPoolItem: id => call('POST', '/api/proxies/pool/test', { id: String(id || '') }),
    syncClashToProxyPool: () => call('POST', '/api/proxies/pool/sync-clash', {}),
    // ── 代理设置（「网络代理」页的设置弹窗：测试目标网址）──
    // 与 web_shim.rs 的同名方法成对存在（教训同上）。契约见 `api::proxies`
    // 的模块头 settings 两条：GET 带 `defaults`（弹窗的默认值读它），
    // POST 是整份表单、非法形状 400 + 一句可读的中文。
    getProxySettings: () => call('GET', '/api/proxies/settings'),
    saveProxySettings: payload => call('POST', '/api/proxies/settings', payload || {}),
    // ── 本机代理池（连接远程服务器时管理当前桌面设备的代理，供本机切号使用）──
    getClientProxyPool: () => call('GET', '/api/client-proxies/pool'),
    createClientProxyPoolItem: payload => call('POST', '/api/client-proxies/pool', payload || {}),
    updateClientProxyPoolItem: payload => call('POST', '/api/client-proxies/pool/update', payload || {}),
    setClientProxyPoolItemEnabled: payload => call('POST', '/api/client-proxies/pool/enable', payload || {}),
    removeClientProxyPoolItem: (id, options) => call('POST', '/api/client-proxies/pool/remove', {
      id: String(id || ''),
      ...(options && options.resetUpdateProxy === true ? { resetUpdateProxy: true } : {}),
    }),
    testClientProxyPoolItem: id => call('POST', '/api/client-proxies/pool/test', { id: String(id || '') }),
    syncClashToClientProxyPool: () => call('POST', '/api/client-proxies/pool/sync-clash', {}),
    testClientProxy: payload => {
      const body = {};
      if (payload && typeof payload === 'object' && !Array.isArray(payload)) {
        if (Object.prototype.hasOwnProperty.call(payload, 'proxy')) body.proxy = payload.proxy;
      }
      return call('POST', '/api/client-proxies/test', body);
    },
    getClientProxySettings: () => call('GET', '/api/client-proxies/settings'),
    saveClientProxySettings: payload => call('POST', '/api/client-proxies/settings', payload || {}),

    // 桌面壳的文件夹选择框：参数名与命令签名一致（camelCase ← Rust 的 snake_case）
    pickFolder: defaultDir => invoke('pick_folder', { defaultDir: defaultDir == null ? null : String(defaultDir) }),
    pickAgentConfigFile: defaultPath => invoke('pick_agent_config_file', { defaultPath: defaultPath == null ? null : String(defaultPath) }),
    pickDesktopClient: defaultPath => invoke('pick_desktop_client', { defaultPath: defaultPath == null ? null : String(defaultPath) }),
    pickBunExecutable: defaultPath => invoke('pick_bun_executable', { defaultPath: defaultPath == null ? null : String(defaultPath) }),
    readLocalDesktopCredentials: provider => invoke('read_local_desktop_credentials', { provider: String(provider || '') }),

    // ── 积分 / 签到 ──
    getUsage: () => call('GET', '/api/usage'),
    getCheckinStatus: () => call('GET', '/api/checkin/status'),
    claimCheckin: () => call('POST', '/api/checkin', {}),
    // `id` 给定 = 只查那一个账号（账号页每行的「积分」按钮走这条）。
    // 它**不看启用状态** —— 禁用只是「不参与转发」，与余额能否查无关；
    // 按启用挡掉会让单查退化成一句「未返回余额数据」。见 core::usage_query。
    getAllBalances: id =>
      call('GET', '/api/accounts/usage' + (id ? '?id=' + encodeURIComponent(id) : '')),
    // 最近一次「定时查询积分」的结果快照（形状同上，多一个 at 时间戳）。
    // 账号页轮询它，于是用户不点按钮也能看到最新余额。
    startBalanceQuery: (target, replace) => Array.isArray(target)
      ? call('POST', '/api/accounts/usage/start', { ids: target, replace: replace === true })
      : call('POST', '/api/accounts/usage/start', { id: target || null, replace: replace === true }),
    cancelBalanceQuery: (id, requestId) => call('POST', '/api/accounts/usage/cancel', { id, requestId }),
    getBalancesSnapshot: (ids, options) => {
      const resultsRev = options && typeof options.resultsRev === 'string' && options.resultsRev ? options.resultsRev : '';
      if (Array.isArray(ids)) {
        return call('POST', '/api/accounts/usage/snapshot', resultsRev ? { ids, resultsRev } : { ids });
      }
      return call('GET', '/api/accounts/usage/snapshot' + (resultsRev ? '?resultsRev=' + encodeURIComponent(resultsRev) : ''));
    },
    // 逐账号活跃连接数 `{counts: {id: n}}`（只含非零项，缺失即 0）。
    // 账号页「连接数」列 2 秒轮询它 —— 后端是进程内计数，这条请求很轻。
    getAccountConnections: () => call('GET', '/api/accounts/connections'),
    checkinAllAccounts: arg => call(
      'POST',
      '/api/accounts/checkin',
      typeof arg === 'string' ? { id: arg } : (arg && typeof arg === 'object' ? arg : {}),
    ),
    // 叫停正在跑的手动批量签到；回 `{ cancelled }`。
    stopCheckinAll: () => call('POST', '/api/accounts/checkin/cancel', {}),
    // 起一轮后台的手动批量签到（立刻回状态，不等跑完）与它的状态（进度 / 结果）。
    startCheckinAll: arg => call('POST', '/api/accounts/checkin/start', arg && typeof arg === 'object' ? arg : {}),
    getCheckinStatus: () => call('GET', '/api/accounts/checkin/status'),
    getCampaignRewards: id =>
      call('GET', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/campaigns'),
    claimCampaignReward: (id, campaignId) =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/campaigns/claim', { campaignId }),
    redeemCampaignBenefit: (id, code) =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/campaigns/redeem', { code }),
    getOfficeaceSubscription: id =>
      call('GET', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/officeace-subscription'),
    activateOfficeaceSubscription: (id, confirmAgreements, agreements) =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/officeace-subscription/activate', { confirmAgreements: confirmAgreements === true, agreements: Array.isArray(agreements) ? agreements : [] }),
    // ── Loomy 新手任务（查询 / 一键领取）──
    // 签到完成后的配套动作：界面查询该账号的任务状态，有未领取的弹窗展示并领取
    // （见 ui-islands 的 accounts-dialog-onboarding）。与 `server/src/web_shim.rs`
    // 的同名方法成对维护（headless 面板同一份界面，缺一边会在那一形态下静默失效）。
    //
    // `refresh`：界面手点「查询任务」时传 true → 后端 `?refresh=1` 强制实查上游。
    // 不带（进页面 / 签到后的自动补领）吃后端的**结算记忆** —— 一次性福利领完就
    // 不再问上游（见 server 的 api::onboarding 模块说明）。
    getOnboardingTasks: (id, refresh) =>
      call('GET', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/onboarding'
        + (refresh ? '?refresh=1' : '')),
    claimOnboardingTasks: id =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/onboarding/claim', {}),
    // ── WorkBuddy 成长任务（国内版：盘点 / 单任务执行 / 开学季 / 猫猫旅行）──
    // 从参考项目 workbuddy2api 的 task_runner.py 与 school_open_day_2026.py 移植，
    // 见 server 的 api::growth 模块头。与 `server/src/web_shim.rs` 的同名方法
    // **必须成对维护**（headless 面板同一份界面，缺一边会在那一形态下静默失效）。
    //
    // `getGrowthStatus` 是只读盘点（任务 / 能量 / 旅行 / 开学季四块）；执行拆成
    // **单任务**端点（runGrowthTask）—— 全量逐条留 1s+ 写间隔会超过管理 API 的
    // 60 秒转发超时，界面的「一键完成」在本地循环逐条调用并逐条显示进度。
    getGrowthStatus: id =>
      call('GET', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/growth'),
    runGrowthTask: (id, code, mode) =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/growth/task',
        { code: code, mode: mode || 'full' }),
    runGrowthSchool: (id, lottery) =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/growth/school',
        { lottery: lottery === true }),
    runGrowthTravel: id =>
      call('POST', '/api/accounts/' + encodeURIComponent(String(id || '')) + '/growth/travel', {}),

    // ── 手机验证码登录（AutoClaw 两地区 / Loomy / Tabbit 国内版）──
    // 与网页登录那条链（开窗口、等回调）不同：上游没有授权页，就是「发码 →
    // 用码换 token」两次同步调用，所以走管理 API 而不是 start_login。
    //
    // 与 `server/src/web_shim.rs` 的同名方法**必须成对维护**（那边是 headless
    // 面板的桥接，同款约束见其 ZCode 那段的说明）：界面只认这两份桥，端点也
    // 由它们各自选 —— 只改一边时另一形态会**静默走错家**，issue #93 就是漏改
    // web_shim 那一半导致的（浏览器面板的 loomy 落进了 AutoClaw 端点）。
    //
    // 必须走 call 而不是让界面自己 invoke('api_request')：call 会经 invoke/asError
    // 把壳侧 `Err(String)` 归一成 Error —— 绕过它时 rejection 携带的是**裸字符串**，
    // 界面的 `error.message` 会拿到 undefined，显示成「登录失败：undefined」。
    // `sendSmsCode` 返回的 deviceId 要原样回传给 verify（上游把验证码绑在发码时
    // 那台设备上，见 api::session::login_sms_send 的说明）。
    // ── `sendSmsCode` 的入参形态（两种都收）──────────────────────
    // 老界面传**裸手机号字符串**（历史契约），新界面传 `{phone, provider}`。
    // 两种都要收：界面与壳是两个独立产物，升级不同步时旧界面不能直接坏掉。
    //
    // `provider` 是**要添加的那一家**：在 AutoClaw 两个地区之间它是「哪一个
    // 地区」（`autoclaw` 国内版 / `autoclaw-intl` 国际版）—— 两家的接口是同一套
    // 路径、两个站点，因此原样带上去，国际版会在后端被明确拒绝（它的手机验证码
    // 入口已移除，见 api::session::login_sms_send）；Loomy 则整条链路都不同，
    // 由下面那行选端点。省略即国内版（与老界面的行为一致）。
    sendSmsCode: input => {
      const isObject = input && typeof input === 'object';
      const phone = String((isObject ? input.phone : input) || '');
      const provider = isObject && input.provider ? String(input.provider) : '';
      // Loomy / Tabbit 国内版各用自己的短信端点，中间态分别叫 msgid / uuid；
      // AutoClaw 沿用既有端点，`provider` 原样带上去由后端判地区。
      //
      // KukuAI 又是**第三条链**：百度通行证没有可直连的发码 API（发码要页面上
      // 的风控签名，见 `login::kuku_sms_script`），所以发码由**壳开登录窗口替用户
      // 点**——走壳命令 `login_kuku_sms_send`（返回 {state}），verify 时才真正
      // 登录。走 invoke 而不是 call：这条命令操作的是壳侧 WebView 窗口。
      if (provider === 'kuku') {
        return invoke('login_kuku_sms_send', { phone, options: isObject && Object.prototype.hasOwnProperty.call(input, 'proxy') ? { proxy: input.proxy } : undefined });
      }
      const path = provider === 'loomy'
        ? '/api/session/login/loomy/sms/send'
        : provider === 'tabbit'
          ? '/api/session/login/tabbit/sms/send'
          : '/api/session/login/sms/send';
      return call('POST', path, {
        phone,
        ...(provider ? { provider } : {}),
        // Tabbit 国内站可能在发码前要求滑块验证。声明这一点后，网关会用
        // 200 + `{status:"captcha", captcha:{verifyUrl}}` 回这种状态（界面据此
        // 开验证页），而不是回 409 错误；不声明的旧界面拿到的是一句可读提示。
        // uuid 在「过完验证重发」时要沿用同一轮登录（上游把码绑在它上面）。
        ...(isObject && input.supportsCaptcha ? { supportsCaptcha: true } : {}),
        ...(isObject && input.uuid ? { uuid: String(input.uuid) } : {}),
        ...(isObject && Object.prototype.hasOwnProperty.call(input, 'proxy') ? { proxy: input.proxy } : {}),
      });
    },
    // 打开上游给的人机验证页（目前只有 Tabbit 国内站会在发码前要滑块）。
    // 复用 `open_release_page`：它只放行 http(s)，且 Windows 走 ShellExecuteW
    // —— URL 里的 `&`（verifyUrl 就带）不会被当成命令分隔符。
    openVerifyPage: url => invoke('open_release_page', { url: String(url || '') }),
    verifySmsLogin: payload => {
      const provider = (payload && payload.provider) ? String(payload.provider) : '';
      // KukuAI：验证码由壳写入登录窗口（`login_kuku_sms_verify`），
      // 完成后返回 {account, list}（与添加账号的响应同形状，见
      // `login::submit_kuku_sms_code`）。
      if (provider === 'kuku') {
        return invoke('login_kuku_sms_verify', { code: String((payload && payload.code) || '') });
      }
      const path = provider === 'loomy'
        ? '/api/session/login/loomy/sms/verify'
        : provider === 'tabbit'
          ? '/api/session/login/tabbit/sms/verify'
          : '/api/session/login/sms/verify';
      return call('POST', path, {
        phone: String((payload && payload.phone) || ''),
        code: String((payload && payload.code) || ''),
        // deviceId（AutoClaw）/ msgid（Loomy）/ uuid（Tabbit）/ name 可选：
        // 按「有值才带」整形；发码返回的中间态必须原样回传，不能丢掉。
        ...((payload && payload.deviceId) ? { deviceId: String(payload.deviceId) } : {}),
        ...((payload && payload.msgid) ? { msgid: String(payload.msgid) } : {}),
        ...((payload && payload.uuid) ? { uuid: String(payload.uuid) } : {}),
        ...((payload && payload.name) ? { name: String(payload.name) } : {}),
        ...(payload && Object.prototype.hasOwnProperty.call(payload, 'proxy') ? { proxy: payload.proxy } : {}),
        ...(provider ? { provider } : {}),
      });
    },

    // ── 定时签到 ──
    getAutoCheckin: () => call('GET', '/api/auto-checkin'),
    saveAutoCheckin: patch => call('POST', '/api/auto-checkin', patch),
    runAutoCheckinNow: () => call('POST', '/api/auto-checkin/run', {}),
    // 定时签到的**条目**（签到中心「定时签到」页）：列表 / 保存一条 / 删除 / 立即执行
    getCheckinSchedules: () => call('GET', '/api/checkin-schedules'),
    saveCheckinSchedule: patch => call('POST', '/api/checkin-schedules', patch),
    deleteCheckinSchedule: id =>
      call('POST', '/api/checkin-schedules/' + encodeURIComponent(String(id || '')) + '/delete', {}),
    runCheckinSchedule: id =>
      call('POST', '/api/checkin-schedules/' + encodeURIComponent(String(id || '')) + '/run', {}),
    // WorkBuddy 国际版日活保活的模型链（读 / 存；与 web_shim.rs 的同名方法成对）
    getCheckinKeepalive: () => call('GET', '/api/checkin-keepalive'),
    saveCheckinKeepalive: (models, apiKeyId) => call('POST', '/api/checkin-keepalive', { models, apiKeyId }),
    // 猫猫旅行定时排程（国内版）：读 / 存开关与时刻 / 立即巡检全部
    // （与 web_shim.rs 的同名方法成对；调度体在 core::growth_scheduler）
    getTravelSchedule: () => call('GET', '/api/travel-schedule'),
    saveTravelSchedule: patch => call('POST', '/api/travel-schedule', patch),
    runTravelScheduleNow: () => call('POST', '/api/travel-schedule/run', {}),
    // WorkBuddy 国际版日活任务的手动粒度入口（mode: full | claim | keepalive）及详情/重置
    runCheckinActivity: (id, mode) => call('POST', '/api/checkin-activity', { id, mode }),
    getCheckinActivityStatus: id => call('GET', '/api/checkin-activity/status?id=' + encodeURIComponent(String(id || ''))),
    resetCheckinActivity: id => call('POST', '/api/checkin-activity/reset', { id }),
    // 签到中心的聚合快照（每日签到分组 / 自动签到设置 / 签到历史 / 一次性项入口），
    // 见 api::checkin_center 的模块头 —— 页面打开只打这一条
    getCheckinCenter: () => call('GET', '/api/checkin-center'),
    // Qoder UMID 组件（设备风控身份）的状态与安装（与 web_shim.rs 的同名方法成对）。
    // 桌面端页面是 tauri:// 协议、裸 fetch 到不了后端，所以只能走这条桥
    //（call 会把 X-API-Key 一并带上，见 gateway::request_builder）。
    getQoderUmid: () => call('GET', '/api/qoder-umid'),
    installQoderUmid: () => call('POST', '/api/qoder-umid/install', {}),
    // 签到记录明细台账（签到记录页）：查询（limit/offset/outcome/provider/keyword/start/end）
    // 与清空（全清必须显式 all=1，护栏见 api::checkin_records 的模块头）
    getCheckinRecords: params => {
      const query = new URLSearchParams();
      for (const [key, value] of Object.entries(params || {})) {
        if (value !== undefined && value !== null && value !== '') query.set(key, String(value));
      }
      const text = query.toString();
      return call('GET', '/api/checkin-records' + (text ? '?' + text : ''));
    },
    clearCheckinRecords: params => {
      const query = new URLSearchParams();
      for (const [key, value] of Object.entries(params || {})) {
        if (value !== undefined && value !== null && value !== '') query.set(key, String(value));
      }
      const text = query.toString();
      return call('DELETE', '/api/checkin-records' + (text ? '?' + text : ''));
    },

    // ── 间隔型定时任务（凭证自动维护 / 定时查询积分 / 模型刷新 / 两个前端自动刷新）──
    // 改一条任务用 PATCH（后端同时受理 POST 作别名：CORS 允许方法里没有 PATCH，
    // 浏览器直连时预检会拦下它；走本桥的调用两种都能用，这里按规范用 PATCH）。
    getMaintenance: query => call('GET', '/api/maintenance?' + new URLSearchParams(query || {}).toString()),
    getMaintenanceRecord: id => call('GET', '/api/maintenance/records/' + encodeURIComponent(id)),
    runMaintenance: id => call('POST', '/api/maintenance/run/' + encodeURIComponent(id), {}),
    retryMaintenance: (id, itemId) => call('POST', '/api/maintenance/records/' + encodeURIComponent(id) + '/retry', itemId == null ? {} : { itemId }),
    getWarmupConfig: () => call('GET', '/api/maintenance/warmup/config'),
    saveWarmupConfig: config => call('POST', '/api/maintenance/warmup/config', { config }),
    runManualWarmup: payload => call('POST', '/api/maintenance/warmup/manual', payload || {}),
    getScheduledTasks: () => call('GET', '/api/scheduled-tasks'),
    saveScheduledTask: (id, patch) =>
      call('PATCH', '/api/scheduled-tasks/' + encodeURIComponent(String(id || '')), patch),
    runScheduledTask: id =>
      call('POST', '/api/scheduled-tasks/' + encodeURIComponent(String(id || '')) + '/run', {}),

    // ── 软件更新 ──
    // checkUpdate 走壳命令：当前版本号只有壳知道（后端是独立进程），
    // 由壳把版本带上去交给后端比较
    checkUpdate: () => invoke('check_update'),
    // 设置页「版本信息」：一次取全（版本 / 环境 / 路径 / 开关 / 计数）。
    // 桌面端另由壳命令补三件**只有壳知道**的事：运行时 package_info 版本
    // （后端编译期常量在「装的是哪个包」这件事上不是权威）、WebView2 版本
    // （界面白屏 / 渲染异常时它是决定性的）、是否 dev 构建。
    // 与 `web_shim.rs` 的同名方法必须成对存在 —— 少一边时另一半形态会报
    // 「桥接方法缺失」。
    getSystemInfo: options =>
      invoke('system_info', { hideUsername: options?.hideUsername === true }),
    // 最近一次「检查更新」的结果（定时任务写入；app.js 轮询它亮侧栏徽标）
    getUpdateStatus: () => call('GET', '/api/update/status'),
    getAdvertisements: () => call('GET', '/api/advertisements'),
    getActiveVoucher: () => call('GET', '/api/vouchers/active'),
    claimVoucher: (campaignId) => call('POST', '/api/vouchers/claim', { campaignId: campaignId || '' }),
    // 「软件更新」的出网线路：null = 直连。更新面板「检查更新」左侧的下拉读写
    // （检查与下载安装包都走它，后端出口候选的第一优先级）
    getUpdateProxy: () => call('GET', '/api/update/proxy'),
    setUpdateProxy: payload => call('POST', '/api/update/proxy', payload),
    // 「加入 beta 版」：读只报 {enabled}，写传 {enabled: true|false}。
    // 打开后更新检查把官网的预发布版一并纳入候选（后端下一次检查就换通道）；
    // 写响应带 saved（false = 本次运行已生效、重启会回到原通道）
    getUpdateBeta: () => call('GET', '/api/update/beta'),
    setUpdateBeta: payload => call('POST', '/api/update/beta', payload),
    getUpdateChannels: () => call('GET', '/api/update/channels'),
    setUpdateChannels: payload => call('POST', '/api/update/channels', payload),
    downloadUpdate: payload => invoke('download_update', {
      url: String((payload && payload.url) || ''),
      name: (payload && payload.name) ? String(payload.name) : null,
    }),
    updateProgress: () => invoke('update_progress'),
    cancelUpdate: () => invoke('cancel_update'),
    runInstaller: (path, restart, force) =>
      invoke('run_installer', { path: String(path || ''), restart: restart !== false, force: force === true }),
    getInstallPreflight: () => invoke('update_install_preflight'),
    openUpdateDownloadDir: path =>
      invoke('open_update_download_dir', { path: path ? String(path) : null }),
    onInstallProgress: callback =>
      on('exit:install-progress', callback, {
        kind: 'WebviewWindow',
        label: window.__TAURI_INTERNALS__.metadata.currentWebview.label,
      }),
    // ── 桌面客户端独立更新（远端模式下不依赖本机网关，直接由桌面壳检查/下载/安装）──
    getClientUpdateStatus: () => invoke('client_update_status'),
    checkClientUpdate: () => invoke('client_update_check'),
    getClientUpdateChannels: () => invoke('client_update_get_channels'),
    setClientUpdateChannels: payload => invoke('client_update_set_channels', {
      stable: typeof payload?.stable === 'boolean' ? payload.stable : null,
      beta: typeof payload?.beta === 'boolean' ? payload.beta : null,
    }),
    getClientUpdateSchedule: () => invoke('client_update_get_schedule'),
    setClientUpdateSchedule: payload => invoke('client_update_set_schedule', {
      enabled: typeof payload?.enabled === 'boolean' ? payload.enabled : null,
      interval: typeof payload?.interval === 'number' ? payload.interval : null,
    }),
    getClientUpdateProxy: () => invoke('client_update_get_proxy'),
    setClientUpdateProxy: payload => invoke('client_update_set_proxy', {
      proxy: payload && Object.prototype.hasOwnProperty.call(payload, 'proxy') ? payload.proxy : null,
    }),
    onClientUpdateStatus: callback => on('client-update-status', callback),
    downloadClientUpdate: payload => invoke('client_update_download', {
      url: String((payload && payload.url) || ''),
      name: (payload && payload.name) ? String(payload.name) : null,
    }),
    clientUpdateProgress: () => invoke('client_update_progress'),
    cancelClientUpdate: () => invoke('client_update_cancel'),
    runClientInstaller: (path, restart, force) =>
      invoke('client_run_installer', { path: String(path || ''), restart: restart !== false, force: force === true }),
    openReleasePage: url => invoke('open_release_page', { url: String(url || '') }),

    // ── 关键词替换（原指纹脱敏）──
    // 部分更新；保留布尔签名以兼容缓存中的旧界面。
    getSanitize: () => call('GET', '/api/sanitize'),
    saveSanitize: patch => call('PUT', '/api/sanitize',
      typeof patch === 'boolean' ? { sanitizeBlacklistFingerprints: patch } : patch),

    // ── 隐私脱敏 ──
    getPrivacy: () => call('GET', '/api/privacy'),
    savePrivacy: patch => call('PUT', '/api/privacy', patch || {}),
    testPrivacy: payload => call('POST', '/api/privacy/test', payload || {}),

    // ── 开发者角色兼容开关 ──
    // 与 getSanitize / saveSanitize 同形：GET 读、PUT 写，响应体就是新状态。
    // 与 web_shim.rs 的同名方法逐字同形（漏一侧的症状见下面 getCors 那段）。
    getWebToolEmulation: () => call('GET', '/api/web-tool-emulation'),
    saveWebToolEmulation: enabled => call('PUT', '/api/web-tool-emulation', { enabled: enabled === true }),
    getDeveloperRoleCompat: () => call('GET', '/api/developer-role-compat'),
    saveDeveloperRoleCompat: enabled =>
      call('PUT', '/api/developer-role-compat', { developerRoleCompat: enabled === true }),

    // ── 第三方模型回答完自动折叠过程开关 ──
    // 与 getDeveloperRoleCompat / saveDeveloperRoleCompat 同形：GET 读、PUT 写，
    // 响应体就是新状态。与 web_shim.rs 的同名方法逐字同形（漏一侧的症状见
    // getCors 那段）。
    getReasoningCollapse: () => call('GET', '/api/reasoning-collapse'),
    saveReasoningCollapse: enabled =>
      call('PUT', '/api/reasoning-collapse', { thirdPartyReasoningCollapse: enabled === true }),

    // ── Cline 伪装头 ──
    // 与 getSanitize / saveSanitize 同形：GET 读（overrides + effective），
    // PUT 整体替换覆盖表（空值 = 不发该头，删行 = 回落默认值）。
    getClineHeaders: () => call('GET', '/api/cline/headers'),
    saveClineHeaders: overrides => call('PUT', '/api/cline/headers', { overrides }),

    // 兼容尚未刷新的旧设置页；新界面使用通用提供商设置接口。
    getZcodeVersion: () => call('GET', '/api/zcode/version'),
    saveZcodeVersion: version => call('PUT', '/api/zcode/version', { version }),

    // ── 网关面跨域访问（/v1/*，默认关）──
    // 与 web_shim.rs 的 getCors / saveCors 逐字同形：桌面壳走 Tauri IPC 到
    // /api/cors，网页端走同源 fetch，两边接口名与签名必须一致（界面代码零改动
    // 地跑在两边）。上一轮加这个开关时只补了 web_shim 那一侧，桌面壳这侧漏了，
    // 于是设置页读不到值，卡在「未能读取网关跨域访问设置」。
    getCors: () => call('GET', '/api/cors'),
    saveCors: enabled => call('PUT', '/api/cors', { corsEnabled: enabled === true }),

    // ── 额度快照只读接口（GET /v1/quota，默认关）──
    getQuotaApi: () => call('GET', '/api/quota'),
    saveQuotaApi: enabled => call('PUT', '/api/quota', { quotaApiEnabled: enabled === true }),

    // ── 机器人校验（两端各一个开关）与面板账户（设置页「账户」分类）──
    // 与 web_shim.rs 的同名方法逐字同形。此前这组只存在于网页桥：桌面端
    // 读不到 `getCaptchaSetting`，设置页那张开关一直是置灰的（这也是它后来
    // 从「安全」搬到「账户」的原因之一）。
    getBranding: () => call('GET', '/api/branding'),
    saveBranding: patch => call('PUT', '/api/branding', patch || {}),
    syncBrandingTitle: () => invoke('sync_branding_title'),
    getCaptchaSetting: () => call('GET', '/api/captcha'),
    // patch 是 `{captchaDesktop?, captchaWeb?}`（部分更新）；旧签名传布尔值时
    // 视为「两端一起改」，兼容还没刷新的界面缓存（旧 islands/ui.js）。
    saveCaptchaSetting: patch =>
      call(
        'PUT',
        '/api/captcha',
        typeof patch === 'boolean' ? { captchaEnabled: patch } : (patch || {}),
      ),
    getPanelAccount: () => call('GET', '/api/panel/account'),
    changePanelPassword: (oldPassword, newPassword) =>
      call('POST', '/api/panel/change-password', {
        oldPassword: String(oldPassword || ''),
        newPassword: String(newPassword || ''),
      }),
    changePanelUsername: (currentPassword, newUsername) =>
      call('POST', '/api/panel/change-username', {
        currentPassword: String(currentPassword || ''),
        newUsername: String(newUsername || ''),
      }),
    getIpBlacklist: () => call('GET', '/api/panel/ip-blacklist'),
    saveIpBlacklistSettings: payload =>
      call('PUT', '/api/panel/ip-blacklist/settings', payload || {}),
    banIpAddress: payload => call('POST', '/api/panel/ip-blacklist/ban', payload || {}),
    unbanIpAddress: ip => call('POST', '/api/panel/ip-blacklist/unban', { ip: String(ip || '') }),
    clearIpBlacklist: () => call('POST', '/api/panel/ip-blacklist/clear', {}),
    getIpWhitelist: () => call('GET', '/api/panel/ip-whitelist'),
    saveIpWhitelistSettings: payload =>
      call('PUT', '/api/panel/ip-whitelist/settings', payload || {}),
    addIpWhitelistEntry: payload => call('POST', '/api/panel/ip-whitelist/add', payload || {}),
    removeIpWhitelistEntry: cidr =>
      call('POST', '/api/panel/ip-whitelist/remove', { cidr: String(cidr || '') }),
    clearIpWhitelist: () => call('POST', '/api/panel/ip-whitelist/clear', {}),
    getSafeEntry: () => call('GET', '/api/panel/safe-entry'),
    saveSafeEntry: payload => call('PUT', '/api/panel/safe-entry', payload || {}),
    getApiKeyManagement: () => call('GET', '/api/panel/api-key-management'),
    saveApiKeyManagement: allow =>
      call('PUT', '/api/panel/api-key-management', { allowApiKeyManagement: allow === true }),

    // ── models.dev 模型元数据（能力位与逐模型思考档位）──
    // 与 web_shim.rs 的同名方法逐字同形（桌面壳走 Tauri IPC，网页端走同源
    // fetch，两边接口名与签名必须一致 —— 漏一侧的症状见上面 getCors 那段）。
    // GET 读开关 + 索引状态；refresh 真打公网，返回结果行与刷新后的状态。
    getModelsDev: () => call('GET', '/api/models/metadata'),
    saveModelsDev: enabled =>
      call('PUT', '/api/models/metadata', { modelsDevEnabled: enabled === true }),
    refreshModelsDev: () => call('POST', '/api/models/metadata/refresh'),

    // ── 系统提示词与内容拦截降级 ──
    // 与 getRetry / saveRetry 同形：GET 读、PUT 写（允许部分字段），响应体是
    // 生效后的全量状态（含降级是否生效）。`clearDegrade` 是同一端点上的一个
    // 动作位（参考项目只能等到零点，本项目允许用户当场解除）。
    getPrompt: () => call('GET', '/api/prompt'),
    getPromptRules: () => call('GET', '/api/prompt/rules'),
    savePromptRules: payload => call('PUT', '/api/prompt/rules', payload),
    previewPromptRules: payload => call('POST', '/api/prompt/rules/preview', payload),
    savePrompt: payload =>
      call('PUT', '/api/prompt', {
        promptMode: payload && payload.promptMode != null ? String(payload.promptMode) : null,
        promptFile: payload && payload.promptFile != null ? String(payload.promptFile) : null,
        // 界面里编辑的提示词正文（空串 = 清除这一份、回落文件 / 内置默认；
        // null = 这一项不改）。正文原样送过去，桥接层不做任何裁剪或换行归一。
        promptText: payload && payload.promptText != null ? String(payload.promptText) : null,
        // 按提供商的覆盖：整张稀疏表原样透传（值是对象，或 null = 删掉这一家）。
        // 这里**不**做字段级归一 —— 那张表的语义（部分更新 / null 表示删除）由
        // 后端定，桥接层再实现一遍只会多一处可能与后端分叉的解析。
        promptProviders: payload && payload.promptProviders != null ? payload.promptProviders : null,
        // 网关自带提示词的逐家开关（另一维，值是布尔或 null）—— 同样原样透传
        promptGateway: payload && payload.promptGateway != null ? payload.promptGateway : null,
        // 网关自带提示词的正文覆盖（`{"<id>": {identity?, stable?, dynamic?} | null}`）：
        // 同样是原样透传，段名与部分更新的语义都由后端定
        promptGatewayText: payload && payload.promptGatewayText != null ? payload.promptGatewayText : null,
        clearDegrade: !!(payload && payload.clearDegrade),
      }),

    // ── 运行日志 ──
    getLogs: query => call('GET', '/api/logs' + toQuery(query)),
    getLogStats: () => call('GET', '/api/logs/stats'),
    // ── 插件页面清单 ──
    // 侧边栏要按插件申报的页面动态生成菜单（见 ui/app.js 的 adoptPluginPages）。
    // 只读、只要 `packs[].ui[]` 与 `enabled` 两个字段，但仍然走完整端点：
    // 另开一条「只给页面清单」的端点会让「菜单」与「插件状态」两个事实分开取，
    // 装 / 卸之后两边可能对不上。
    getPlugins: rev => call('GET', '/api/plugins' + toQuery(rev ? { scope: 'badge', rev } : { scope: 'badge' })),
    // ── 侧边栏布局（分组 / 顺序 / 显隐）──
    // 布局的权威副本在库里（`kv` 的 `sidebarLayout` 键），页面侧的
    // localStorage 只是首帧缓存 —— 桌面壳与网页端是两个 origin，localStorage
    // 互不相通，只有库那一份能让「在 WebUI 里隐藏的菜单，客户端也不显示」。
    // 读回 `{layout}`，`layout: null` = 库里没存过（界面回落默认布局）。
    // 写整份（null = 恢复默认）。规整（校验 / 补位）在前端做，后端只存不解释，
    // 理由见 api::sidebar_layout 的模块头。
    getSidebarLayout: () => call('GET', '/api/sidebar-layout'),
    saveSidebarLayout: layout =>
      call('PUT', '/api/sidebar-layout', { layout: layout === undefined ? null : layout }),
    // 清空支持筛选条件（可选对象，与 getLogs 同一套键）：带条件 = 只删命中的，
    // 不传 = 全部清空（后端两种语义不同，见 logs_api::clear_logs）
    clearLogs: query => call('DELETE', '/api/logs' + toQuery(query)),
    exportLogs: query => invoke('export_logs', { query: typeof query === 'string' ? query : toQuery(query).replace(/^\?/, '') }),

    // ── 请求统计报表 / 数据保留 ──
    // range 只认 today / yesterday / 7 / 30 / month / all / custom，非法值由后端返回 400
    // （不在这里静默改口径：界面选了什么就该拿到什么，报错比默默换区间好排查）。
    // dates（`{start, end}`，`YYYY-MM-DD`）**只在 range=custom 时**给：
    // 后端对 custom 会强制要求这两个参数，其余档位带上反而是噪音
    getStatsSummary: (range, dates, options) => call('GET', '/api/stats/summary' + toQuery({
      range,
      startDate: dates && dates.start,
      endDate: dates && dates.end,
      apiKey: options && options.apiKey,
      client: options && options.client,
      origin: options && options.origin,
      view: options && options.view,
    })),
    // 积分报表（按账号 × 天的实测积分消耗）。档位与 dates 的口径同上；
    // 没有 apiKey / client / origin —— 积分按账号扣，快照里没有「哪把 Key 发的」
    getStatsCredits: (range, dates) => call('GET', '/api/stats/credits' + toQuery({
      range,
      startDate: dates && dates.start,
      endDate: dates && dates.end,
    })),
    // 筛选条件是可选对象，复用上面 toQuery 的「空值跳过」语义：
    // 清空的输入框不该变成 `?model=` 这种永不命中的条件
    getStatsRequests: query => call('GET', '/api/stats/requests' + toQuery(query)),
    getStatsRequestDetail: query => call('GET', '/api/stats/requests/detail' + toQuery(query)),
    // 筛选下拉的候选清单（出现过的模型 / 提供商）。不带参数、不随筛选变化 ——
    // 它只在进页面时拉一次（理由见 api::stats_api::stats_request_filters）。
    // 读不到时前端只保留「全部」选项，不弹错（筛选器退化成不可用，列表照常）
    getStatsRequestFilters: () => call('GET', '/api/stats/requests/filters'),
    // 清空同样支持筛选条件（带条件 = 只删命中的明细，不传 = 全部清空）
    clearStatsRequests: query => call('DELETE', '/api/stats/requests' + toQuery(query)),
    // 按 id 取单条请求的原始正文 `{id, requestBody, responseBody, truncated}`
    // （详情弹窗「预览对话」的数据源；列表接口不回正文，行保持轻）。
    // 找不到给 404，前端据此提示「没有保存原始报文」。
    getStatsRequestRaw: (id, rowId) => call('GET', '/api/stats/requests/raw' + toQuery(
      id && typeof id === 'object' ? id : { id, rowId }
    )),
    // 手动终止一条**在途**请求（详情弹窗的「终止请求」按钮）：
    // 受理 `{success:true,terminated:true}`；不在进行中给 404（已结束 /
    // 上次启动遗留的进行中行），前端据此提示刷新列表
    terminateStatsRequest: id => call('POST', '/api/stats/requests/terminate' + toQuery({ id })),
    // 清理弹窗的预览统计 `{all, raw, dbBytes, vacuumRunning, lastVacuum}`：
    // 与 DELETE 共用同一份筛选解析（后端 filter_from_params），预览说删 N 条、
    // 确认删掉的就是 N 条 —— 预览与执行必须同源，否则就是新的「清空事故」
    getStatsClearPreview: query => call('GET', '/api/stats/requests/clear-preview' + toQuery(query)),
    // 后台压缩数据库（checkpoint + VACUUM）：已受理 {started:true}；重复触发 409，
    // 进度靠 getStatsClearPreview 的 vacuumRunning / lastVacuum 轮询
    compactStatsDb: () => call('POST', '/api/stats/requests/compact'),
    getRetention: () => call('GET', '/api/retention'),
    // PUT 是后端已定契约（允许部分字段 + 立即清理）。
    // gateway.rs 的 request_builder 支持 GET/POST/PUT/PATCH/DELETE，
    // 且对 PUT 无 body 时会补一个空对象，所以这里直接透传即可。
    saveRetention: patch => call('PUT', '/api/retention', patch),

    // ── 数据存储概况（设置页「保存位置」）──
    // 只读：数据统一在配置目录的 agent2api.db 里，不再支持换目录
    // （改造前的 relocateStorage / storageProgress 两条写命令已随单库语义删除，
    //  见 server/api/storage_api.rs 的模块头）。
    getStorage: () => call('GET', '/api/storage'),

    // ── 数据结构升级（旧 JSON/JSONL → 统一 SQLite 库）──
    // 启动时只探测、不自动迁移；界面拿到 pending 后弹窗，用户点「升级」才导入。
    // 旧数据不会被删除（只改名为 *.migrated），详见 server/api/upgrade_api.rs。
    getUpgrade: () => call('GET', '/api/upgrade'),
    runUpgrade: () => call('POST', '/api/upgrade/run', {}),

    // ── 请求重试（设置页「通用 → 请求重试」）──
    // 转发层退避的次数 / 间隔，存后端 config.json（/api/retry）。
    // 契约同 saveRetention：PUT 允许部分字段，返回生效后的全量值。
    getRetry: () => call('GET', '/api/retry'),
    saveRetry: patch => call('PUT', '/api/retry', patch),

    // ── 上游请求超时（设置页「通用 → 请求超时」）──
    // 四项秒数（连接 / 等待响应 / 流式空闲 / 非流式响应体），存配置（/api/timeouts）。
    // 契约同 saveRetry：PUT 允许部分字段，返回生效后的全量值。
    getTimeouts: () => call('GET', '/api/timeouts'),
    saveTimeouts: patch => call('PUT', '/api/timeouts', patch),
    getStreamKeepalive: () => call('GET', '/api/stream-keepalive'),
    saveStreamKeepalive: patch => call('PUT', '/api/stream-keepalive', patch),
    // ── 排队等待（设置页「通用 → 排队等待」）──
    // 次数 / 单次秒数，存配置（/api/queue）。契约同 saveTimeouts。
    getQueue: () => call('GET', '/api/queue'),
    saveQueue: patch => call('PUT', '/api/queue', patch),

    // ── 会话图片压缩（设置页「网关 → 图片压缩」）──
    // 开关 + 长边 / 质量 / 阈值三项，存配置（/api/image-compress）。契约同
    // saveQueue：PUT 允许部分字段，返回生效后的全量值。只作用在对话链路
    // （生图 / 图片编辑走独立分支，不经过压缩）。与 web_shim.rs 的同名方法
    // 逐字同形（漏一侧 = 设置页那一格读不到值）。
    getImageCompress: () => call('GET', '/api/image-compress'),
    saveImageCompress: patch => call('PUT', '/api/image-compress', patch),

    // ── Claude Code Auto mode 服务器端安全检查（设置页「网关 → Claude Code 自动模式安全检查」）──
    getSafeguards: () => call('GET', '/api/safeguards'),
    saveSafeguards: patch => call('PUT', '/api/safeguards', patch),

    // ── 余额自动查询调度策略（设置页「网关 → 余额自动查询调度」与账号页快捷弹窗）──
    getUsageSchedule: () => call('GET', '/api/usage-schedule'),
    saveUsageSchedule: patch => call('PUT', '/api/usage-schedule', patch),

    // ── 验证码令牌池（设置页「网关 → 验证码令牌池」）──
    // ZCode 活动套餐通道令牌池的补货节奏（目标 / 轮询间隔 / 单轮上限），
    // 存配置（/api/zcode/captcha-pool）。契约同 saveTimeouts。
    getCaptchaPool: () => call('GET', '/api/zcode/captcha-pool'),
    saveCaptchaPool: patch => call('PUT', '/api/zcode/captcha-pool', patch),

    // ── 调试模式（设置页「通用 → 调试模式」）──
    // 开关存配置（debugMode）：开启后转发层把上游原始报文（凭据类头已脱敏）
    // 落到统一库的 debug_traffic 表，请求日志页的「详情」列据此展示。
    getDebug: options => call('GET', options && options.lightweight ? '/api/debug?view=switch' : '/api/debug'),
    saveDebug: mode => call('PUT', '/api/debug', typeof mode === 'string' ? { mode } : { debugMode: mode }),
    // 按 id 取一条请求的原始报文（列表接口不返回报文，见后端 debug_api 的模块头）。
    // 找不到时后端给 404，前端据此显示「该请求没有保存原始报文」。
    getDebugTraffic: id => call('GET', '/api/debug/traffic?id=' + encodeURIComponent(id)),

    // ── 事件 ──
    onStateChanged: callback => on('accounts:state-changed', callback),
    onAutoMaintained: callback => on('accounts:auto-maintained', callback),
    // 启动失败（含端口冲突）。payload 是 StartupFailure：
    // { message, conflict, canEndOccupant }。事件只是「去查一次」的提醒，
    // 状态以 getBackendStatus 为准 —— 它可能在界面订阅之前就发出去了。
    onBackendError: callback => on('backend:error', callback),
    onBackendReady: callback => on('backend:ready', callback),
    // 先订阅再领取待办，避免窗口重建时丢失托盘点击。
    onTrayUpdateCheck: callback => on('tray:check-update', callback, {
      kind: 'WebviewWindow',
      label: window.__TAURI_INTERNALS__.metadata.currentWebview.label,
    }, callback),
    takeTrayUpdateCheck: () => invoke('take_update_check_request'),
    // 网页深链接导入（agent2api://）：先订阅通知，订阅就绪后自动拉取冷启动或重建前的待确认队列。
    onDeepLinkImport: callback => on('deep-link:import', callback, {
      kind: 'WebviewWindow',
      label: window.__TAURI_INTERNALS__.metadata.currentWebview.label,
    }, callback),
    takeDeepLinkImports: () => invoke('take_deep_link_imports'),
    onFloatIslandNavigate: callback => on('float-island-navigate', callback, {
      kind: 'WebviewWindow',
      label: window.__TAURI_INTERNALS__.metadata.currentWebview.label,
    }),

    // ── 本壳特有：后端就绪状态与端口冲突处置（界面可选使用） ──
    // 后端返回 { ready, phase, port, portFromEnv, failure }：failure 为 null 表示
    // 启动正常，非 null 时带 { message, conflict, canEndOccupant }，
    // 界面据此决定给不给「结束占用进程 / 更换端口」两个出口。
    getBackendStatus: () => invoke('backend_status'),
    waitForBackend: () => invoke('wait_for_backend'),
    // 查 / 结束占用网关端口的进程（只动查到的那个 PID，不做无差别清理）
    getPortOccupant: () => invoke('port_occupant'),
    endPortOccupant: () => invoke('end_port_occupant'),
    // 换端口：checkPort 只探测不写盘（供输入框即时校验），
    // changePort 会写设置文件并重启后端，changePort 内部已包含一次探测
    checkPort: port => invoke('check_port', { port: Number(port) }),
    changePort: port => invoke('change_port', { port: Number(port) }),
    restartApp: () => invoke('restart_app'),

    // ── 本壳特有：局域网访问（issue #48）──
    // 设置页「局域网访问」面板专用的四条命令。命令说明（管理员前置、自动补
    // 首把 Key、随重启生效）见 commands.rs 同名命令的注释；网页端 shim 不提供
    // 这一组（网页面板本身就在局域网可达的 HTTP 端口上，界面按 platform==='web'
    // 不渲染这一块），与 zcode-claim 那组的教训不同 —— 那组两个形态都要用，
    // 这组只服务桌面形态。
    panelAdminStatus: () => invoke('panel_admin_status'),
    panelRegister: (username, password) =>
      invoke('panel_register', {
        username: String(username || '').trim(),
        password: String(password || ''),
      }),
    // ── 本机管理会话 ──────────────────────────────────────────
    // 登录相关方法保留给旧页面；本机壳不依赖网页管理员令牌。
    panelSessionStatus: () => invoke('panel_session_status'),
    panelSessionStore: (accessToken, refreshToken, expiresIn) =>
      invoke('panel_session_store', {
        accessToken: String(accessToken || ''),
        refreshToken: String(refreshToken || ''),
        expiresIn: Number.isFinite(Number(expiresIn)) ? Number(expiresIn) : 0,
      }),
    panelSessionClear: () => invoke('panel_session_clear'),
    changeLanAccess: (enabled, panel) =>
      invoke('change_lan_access', { enabled: enabled === true, panel: panel === true }),
    localIp: () => invoke('local_ip'),

    // ── 本壳特有：窗口主题 ──
    // 三态语义：'dark' / 'light' 把窗口主题钉死，null 交回系统跟随（对应 Rust 侧的 None）。
    // 跟随系统时必须真的传 null，不能整形回只有两态：窗口被手动主题钉住时，
    // WebView2 的 prefers-color-scheme 会跟着窗口主题走而不是系统主题，
    // 渲染层再读 matchMedia 就拿到被污染的值，切「跟随系统」会卡在手动主题上。
    // 其它非法值（undefined 等）没有明确语义，按跟随系统兜底，同样走 null。
    setWindowTheme: theme => invoke('set_window_theme', {
      theme: theme === 'dark' || theme === 'light' ? theme : null,
    }),

    // ── 本壳特有：界面缩放（设置页「显示 → 界面缩放」）──
    // 入参是**因子**（0.8 ~ 1.3），与壳命令 set_zoom 一致；界面上的百分数
    // 除以 100 再传进来。返回实际生效的因子（壳侧会规整并校验范围），
    // 调用方拿它回写显示。网页端 shim 里没有这个方法（浏览器自带缩放，
    // 界面按 platform==='web' 把这一项禁用掉，不会走到这里）。
    setZoom: scale => invoke('set_zoom', { scale }),

    // 原生托盘与系统对话框使用进程级语言；词典初始化和切换时都会同步。
    setUiLocale: locale => invoke('set_ui_locale', { locale: String(locale || '') }),

    // ── 本壳特有：自定义标题栏的窗口三键 ──
    // 主窗口去掉了系统装饰（lib.rs 建窗处 decorations(false)），最小化 /
    // 最大化 / 关闭改由界面标题栏承担（titlebar.js）。这四个方法是对壳命令
    // 的薄映射，与其它命令一样统一走 invoke（错误归一成 Error）。
    // 网页版 shim 里对应给出拒绝 / 空实现（浏览器没有应用窗口）——
    // 标题栏在网页端根本不渲染（titlebar.js 的 platform 守卫），这里只是兜底。
    windowReady: () => invoke('window_ready'),
    windowMinimize: () => invoke('window_minimize'),
    // 切换最大化 / 还原。「当前是否最大化」的事实来源是 windowIsMaximized
    // 的查询结果：双击标题栏的切换走 data-tauri-drag-region 的原生行为，
    // 不经这里，界面靠 onWindowResize 重查来同步图标
    windowToggleMaximize: () => invoke('window_toggle_maximize'),
    // 关闭 = 发出 CloseRequested，与点系统关闭按钮同语义：「关闭到托盘」
    // 开启时被壳拦成隐藏（托盘继续转发），否则正常退出
    windowClose: () => invoke('window_close'),
    windowIsMaximized: () => invoke('window_is_maximized'),
    windowIsHidden: () => invoke('window_is_hidden'),
    // 窗口尺寸变化（含最大化 / 还原 / 拖拽缩放）。Tauri 的内置窗口事件
    // `tauri://resize` 每次变化都会发出，界面订阅后重查 windowIsMaximized
    // 即可让标题栏图标保持同步（事件名收在桥里，界面不出现 Tauri 字样）。
    // 注意 target 不能用缺省的 Any：窗口内置事件按窗口 label 定向投递
    // （见 on 的注释），这里用 Tauri 注入的 metadata 拿当前窗口 label ——
    // 与 invoke 一样是调用时才取值，不依赖桥接脚本的注入时序
    onWindowResize: callback =>
      on('tauri://resize', callback, {
        kind: 'WebviewWindow',
        label: window.__TAURI_INTERNALS__.metadata.currentWebview.label,
      }),
    onWindowVisibilityChange: callback =>
      on('wb:window-visibility', callback, {
        kind: 'WebviewWindow',
        label: window.__TAURI_INTERNALS__.metadata.currentWebview.label,
      }),

    // ── 本壳特有：应用设置与账号导入导出 ──
    // 这四项不走 api_request：设置存在桌面端本地（与后端无关），
    // 导入导出需要调用系统文件对话框，只有壳进程能做。
    getAppSettings: () => invoke('get_app_settings'),
    getGraphicsSettings: () => invoke('get_graphics_settings'),
    saveGraphicsSettings: enabled => invoke('save_graphics_settings', { enabled }),
    // 参数名 patch 必须与 Rust 侧 save_app_settings 的形参名一致
    saveAppSettings: patch => invoke('save_app_settings', { patch }),
    exportAccounts: () => invoke('export_accounts'),
    exportAccountFiles: selection => invoke('export_account_files', { selection }),
    importAccounts: () => invoke('import_accounts'),
    // ── 整库备份 / 恢复（设置页「整库备份 / 恢复」）──
    // 文件由后端按壳选的路径直读直写（见 api/backup_api.rs），壳只负责
    // 系统对话框；参数名 includeLogs 必须与 Rust 侧 export_database 的形参一致
    exportDatabase: (includeLogs, password) => invoke('export_database', { includeLogs, password }),
    importDatabase: password => invoke('import_database', { password }),
    // 恢复进度（设置页的不可关闭弹窗每 500ms 拉一次）。走通用 call 而不是
    // invoke：这条是纯读、无参数，后端已经有 GET /api/backup/progress，
    // 不必为它再加一条壳命令。
    getBackupProgress: () => call('GET', '/api/backup/progress'),

    // ── 云同步（设置页「数据 → 云同步」）──
    // 上传 / 下载要打外网传几 MB，通用 call 的 60 秒超时不够，所以这两条走
    // 壳命令（`cloud_sync_upload` / `cloud_sync_download`，内部放宽到 300 秒）；
    // 其余四条都是小请求，走通用 call 即可。
    // 密码类字段传空串 = 沿用后端已保存的那份（见 api::cloud_sync 的模块头）。
    getCloudSync: () => call('GET', '/api/cloud-sync'),
    saveCloudSync: payload => call('PUT', '/api/cloud-sync', payload || {}),
    testCloudSync: payload => call('POST', '/api/cloud-sync/test', payload || {}),
    getCloudSyncRemote: () => call('GET', '/api/cloud-sync/remote'),
    cloudSyncUpload: () => invoke('cloud_sync_upload'),
    cloudSyncDownload: () => invoke('cloud_sync_download'),
    importCloudSyncKey: password => invoke('cloud_sync_import_key', { password }),

    // ── 系统通知（设置页「通知」）──
    getNotifications: () => call('GET', '/api/notifications'),
    saveNotifications: payload => call('PUT', '/api/notifications', payload || {}),
    testNotification: payload => call('POST', '/api/notifications/test', payload || {}),

    // ── 面板 OAuth 第三方登录（设置页「账户」）──
    getOauthSettings: () => call('GET', '/api/panel/oauth/settings'),
    saveOauthSettings: payload => call('PUT', '/api/panel/oauth/settings', payload || {}),
    startOauthBind: payload => call('POST', '/api/panel/oauth/bind-url', payload || {}),
    pollOauthState: state => call('GET', '/api/panel/oauth/poll' + toQuery({ state })),

    // ── 模型计价 ──
    getModelPricing: () => call('GET', '/api/model-pricing'),
    saveModelPricing: payload => call('PUT', '/api/model-pricing', payload || {}),
    refreshFxRate: () => call('POST', '/api/model-pricing/fx/refresh', {}),

    // ── 设置页一次取齐配置 ──
    getSettingsBootstrap: () => call('GET', '/api/settings/bootstrap'),
  };
  if (target) {
    const api = window.workbuddyDesktop;
    /*__REMOTE_STREAM__*/
    // 这些操作依赖同机网关；pickAgentConfigFile 与 pickFolder 在远端模式下仍服务于「当前电脑」视角，由渲染层按当前视角决定是否展示。
    for (const name of ['changePort', 'checkPort', 'localIp', 'changeLanAccess', 'panelAdminStatus', 'panelRegister',
      'openManagedLogin', 'saveAssistantImage', 'saveToolImage', 'saveModelTestImage']) delete api[name];
    api.panelSessionStatus = () => api.getBackendStatus().then(s => ({ authenticated: s.ready, registered: s.probe?.panel?.registered }));
    api.panelLogout = api.panelSessionClear = () => api.serverAction('logout');
    // 多个页面同时读状态时共用一次探测，不放大对慢速远端的请求。
    let pending;
    api.getBackendStatus = () => pending || (pending = invoke('backend_status').finally(() => { pending = null; }));
  }
})();
"#;
