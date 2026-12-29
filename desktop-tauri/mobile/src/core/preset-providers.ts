export type CustomProtocolOption = {
  value: string
  label: string
}

export const CUSTOM_PROTOCOL_OPTIONS: ReadonlyArray<CustomProtocolOption> = [
  { value: 'chat_completions', label: 'OpenAI - Chat Completions' },
  { value: 'responses', label: 'OpenAI - Responses' },
  { value: 'anthropic', label: 'Anthropic - Messages' },
  { value: 'gemini', label: 'Google - Gemini' },
  { value: 'images', label: 'OpenAI - Images (/images/generations)' },
  { value: 'embeddings', label: 'OpenAI - Embeddings' },
  { value: 'rerank', label: 'Rerank (/rerank)' },
  { value: 'decisions', label: 'OpenAI - Decisions (/decisions)' },
  { value: 'systemone', label: 'System One (/systemone)' },
  { value: 'tts', label: 'OpenAI - Speech (/audio/speech)' },
  { value: 'gemini_tts', label: 'Gemini - Speech (/audio/speech, 翻译)' },
  { value: 'transcription', label: 'OpenAI - Transcription (/audio/transcriptions)' },
]

export type PresetProviderTemplate = {
  key: string
  name: string
  aliases?: string[]
  protocol: string
  baseUrl: string
  placeholder?: string
  hint?: string
  quirks?: {
    urlSuffix?: string
    headers?: Record<string, string>
    anthropicToolType?: string
  }
  clientEmulation?: string
  account?: {
    noAuth?: boolean
  }
  balance?: {
    scheme: string
  }
}

const ANTHROPIC_BETA_HEADERS = {
  'Anthropic-Beta': 'claude-code-20250219,interleaved-thinking-2025-05-14',
}

export const PRESET_PROVIDER_TEMPLATES: ReadonlyArray<PresetProviderTemplate> = [
  {
    key: 'beichen',
    name: '北辰 API',
    protocol: 'chat_completions',
    baseUrl: 'https://api.beichenapi.com/v1',
    hint: '使用北辰控制台生成的 API Key；可用模型与价格以平台实时信息为准。',
  },
  {
    key: 'openai',
    name: 'OpenAI',
    protocol: 'chat_completions',
    baseUrl: 'https://api.openai.com/v1',
  },
  {
    key: 'anthropic',
    name: 'Anthropic',
    protocol: 'anthropic',
    baseUrl: 'https://api.anthropic.com',
    quirks: { headers: { ...ANTHROPIC_BETA_HEADERS } },
  },
  {
    key: 'google-ai-studio',
    name: 'Google AI Studio',
    aliases: ['Google', 'Gemini', 'AI Studio', 'Google Gemini'],
    protocol: 'gemini',
    baseUrl: 'https://generativelanguage.googleapis.com',
    hint: '官方 Gemini API，填 Google AI Studio 密钥即可使用',
  },
  {
    key: 'openrouter',
    name: 'OpenRouter',
    protocol: 'chat_completions',
    baseUrl: 'https://openrouter.ai/api/v1',
    hint: '一个 Key 用遍多家模型，模型名用「厂商/模型」全称（如 deepseek/deepseek-chat）',
    quirks: {
      headers: { 'HTTP-Referer': 'https://endpoint-proxy.local', 'X-Title': 'Endpoint Proxy' },
    },
    balance: { scheme: 'openrouter' },
  },
  {
    key: 'huggingface',
    name: 'HuggingFace',
    protocol: 'chat_completions',
    baseUrl: 'https://router.huggingface.co/v1',
    hint: '走 Inference Providers 路由，Key 在 hf.co/settings/tokens 创建',
  },
  {
    key: 'nvidia',
    name: 'NVIDIA',
    protocol: 'chat_completions',
    baseUrl: 'https://integrate.api.nvidia.com/v1',
    hint: 'NVIDIA NIM 托管端点，Key 在 integrate.api.nvidia.com 申请',
  },
  {
    key: 'deepseek',
    name: 'DeepSeek',
    protocol: 'chat_completions',
    baseUrl: 'https://api.deepseek.com',
    hint: 'Anthropic 兼容端点在 https://api.deepseek.com/anthropic（协议换 anthropic 时填它）',
    balance: { scheme: 'deepseek' },
  },
  {
    key: 'glm',
    name: 'GLM Coding',
    protocol: 'anthropic',
    baseUrl: 'https://api.z.ai/api/anthropic',
    hint: '国际版 z.ai 的 Coding 套餐；OpenAI 兼容地址为 https://api.z.ai/api/coding/paas/v4',
    quirks: { urlSuffix: '?beta=true', headers: { ...ANTHROPIC_BETA_HEADERS } },
    balance: { scheme: 'zhipu_zai_coding' },
  },
  {
    key: 'glm-cn',
    name: 'GLM 中国',
    protocol: 'chat_completions',
    baseUrl: 'https://open.bigmodel.cn/api/coding/paas/v4',
    hint: '智谱 bigmodel.cn 的 Coding 套餐，Key 在 open.bigmodel.cn/usercenter/apikeys',
    balance: { scheme: 'zhipu_coding' },
  },
  {
    key: 'minimax',
    name: 'Minimax Coding',
    protocol: 'anthropic',
    baseUrl: 'https://api.minimax.io/anthropic',
    hint: '国际站 Coding 套餐；OpenAI 兼容地址为 https://api.minimax.io/v1',
    quirks: {
      urlSuffix: '?beta=true',
      headers: { ...ANTHROPIC_BETA_HEADERS },
      anthropicToolType: 'custom',
    },
  },
  {
    key: 'minimax-cn',
    name: 'Minimax 中国',
    protocol: 'anthropic',
    baseUrl: 'https://api.minimaxi.com/anthropic',
    hint: '国内站（minimaxi.com）；OpenAI 兼容地址为 https://api.minimaxi.com/v1',
    quirks: {
      urlSuffix: '?beta=true',
      headers: { ...ANTHROPIC_BETA_HEADERS },
      anthropicToolType: 'custom',
    },
  },
  {
    key: 'siliconflow-cn',
    name: '硅基流动 国内版',
    aliases: ['硅基流动', 'SiliconFlow', 'siliconflow.cn'],
    protocol: 'chat_completions',
    baseUrl: 'https://api.siliconflow.cn/v1',
    hint: '硅基流动国内站（siliconflow.cn）API Key，与国际站账号及余额不互通',
  },
  {
    key: 'siliconflow',
    name: '硅基流动 国际版',
    aliases: ['硅基流动', 'SiliconFlow', 'siliconflow.com'],
    protocol: 'chat_completions',
    baseUrl: 'https://api.siliconflow.com/v1',
    hint: '硅基流动国际站（siliconflow.com）API Key，与国内站账号及余额不互通',
  },
  {
    key: 'volcengine-ark',
    name: '火山方舟',
    protocol: 'chat_completions',
    baseUrl: 'https://ark.cn-beijing.volces.com/api/coding/v3',
    hint: '火山引擎 Coding 套餐；通用推理接入点为 https://ark.cn-beijing.volces.com/api/v3',
  },
  {
    key: 'alicode',
    name: 'Alibaba',
    protocol: 'chat_completions',
    baseUrl: 'https://coding.dashscope.aliyuncs.com/v1',
    hint: '阿里云百炼 Coding 套餐（国内站）',
  },
  {
    key: 'alicode-intl',
    name: 'Alibaba Coding',
    protocol: 'chat_completions',
    baseUrl: 'https://coding-intl.dashscope.aliyuncs.com/v1',
    hint: '阿里云百炼 Coding 套餐（国际站）',
  },
  {
    key: 'alims-intl',
    name: 'Alibaba Studio',
    protocol: 'chat_completions',
    baseUrl: 'https://dashscope-intl.aliyuncs.com/compatible-mode/v1',
    hint: '阿里云百炼模型服务（国际站，OpenAI 兼容模式）',
  },
  {
    key: 'alitp-intl',
    name: 'Alibaba Token Plan',
    protocol: 'chat_completions',
    baseUrl: 'https://token-plan.ap-southeast-1.maas.aliyuncs.com/compatible-mode/v1',
    hint: '阿里云 Token Plan 套餐（国际站）',
  },
  {
    key: 'alitp-cn',
    name: '阿里云百炼 Token Plan 国内版',
    aliases: ['Alibaba', 'Alibaba Token Plan', 'Aliyun', '阿里云', '百炼', '阿里云百炼', 'DashScope', 'Token Plan', 'token-plan.cn-beijing.maas.aliyuncs.com'],
    protocol: 'chat_completions',
    baseUrl: 'https://token-plan.cn-beijing.maas.aliyuncs.com/compatible-mode/v1',
    hint: '阿里云百炼国内站 Token Plan 套餐；请使用 Token Plan 专属 API Key（不要与按量付费 Key 混用）；Anthropic 兼容地址为 https://token-plan.cn-beijing.maas.aliyuncs.com/apps/anthropic',
  },
  {
    key: 'xiaomi-tokenplan',
    name: '小米 MiMo (Token Plan)',
    protocol: 'chat_completions',
    baseUrl: 'https://token-plan-sgp.xiaomimimo.com/v1',
    hint: '小米 MiMo Token Plan 套餐（新加坡站）',
  },
  {
    key: 'opencode-go',
    name: 'OpenCode Go',
    protocol: 'chat_completions',
    baseUrl: 'https://opencode.ai/zen/go/v1',
    hint: '已内置按模型自动分流协议：Claude 模型走 Anthropic - Messages，OpenAI 模型走 OpenAI - Responses。转发必须填 OpenCode Go 的 API Key。',
    balance: { scheme: 'opencode' },
  },
  {
    key: 'opencode-zen',
    name: 'OpenCode Zen',
    protocol: 'chat_completions',
    baseUrl: 'https://opencode.ai/inference/v1',
    hint: '免费模型不用填 Key（默认勾上「该上游无需鉴权」）；付费模型则填 Zen 的 API Key。',
    clientEmulation: 'opencode',
    account: { noAuth: true },
  },
  {
    key: 'clinepass',
    name: 'Cline Pass',
    protocol: 'chat_completions',
    baseUrl: 'https://api.cline.bot/api/v1',
    hint: 'Cline Pass 的 API Key 在 app.cline.bot 获取（订阅制）；所需客户端请求头已随模板预置。',
    quirks: {
      headers: {
        'User-Agent': 'Cline/3.0.62',
        'HTTP-Referer': 'https://cline.bot',
        'X-Title': 'Cline',
        'X-IS-MULTIROOT': 'false',
        'X-CLIENT-TYPE': 'cline-sdk',
        'X-CLIENT-VERSION': '3.0.62',
        'X-PLATFORM': 'terminal',
        'X-PLATFORM-VERSION': '3.0.62',
        'X-CORE-VERSION': '0.0.70',
      },
    },
  },
  {
    key: 'ollama-local',
    name: 'Ollama（本地）',
    protocol: 'chat_completions',
    baseUrl: 'http://localhost:11434/v1',
    hint: '本机 Ollama 的 OpenAI 兼容端点，无需 API Key（默认已勾上「该上游无需鉴权」）。',
    account: { noAuth: true },
  },
  {
    key: 'sub2api',
    name: 'Sub2API',
    protocol: 'chat_completions',
    baseUrl: '',
    placeholder: 'https://你的 Sub2API 站点地址（OpenAI 兼容填到 /v1）',
    hint: '自建聚合面板：填你自己的站点地址。',
    balance: { scheme: 'sub2api' },
  },
  {
    key: 'newapi',
    name: 'NewAPI',
    protocol: 'chat_completions',
    baseUrl: '',
    placeholder: 'https://你的 NewAPI 站点地址（OpenAI 兼容填到 /v1）',
    hint: '自建聚合面板：填你自己的站点地址。',
    balance: { scheme: 'new_api' },
  },
  {
    key: 'sensenova',
    name: '商汤日日新',
    protocol: 'chat_completions',
    baseUrl: 'https://token.sensenova.cn/v1',
    hint: '商汤日日新的 OpenAI 兼容端点。',
    balance: { scheme: 'sensenova' },
  },
  {
    key: 'moonshot-cn',
    name: 'Kimi / Moonshot 国内版',
    protocol: 'chat_completions',
    baseUrl: 'https://api.moonshot.cn/v1',
    hint: 'Kimi / Moonshot 国内站按量 API Key',
  },
  {
    key: 'moonshot',
    name: 'Kimi / Moonshot 国际版',
    protocol: 'chat_completions',
    baseUrl: 'https://api.moonshot.ai/v1',
    hint: 'Kimi / Moonshot 国际站按量 API Key',
  },
  {
    key: 'stepfun-cn',
    name: 'StepFun 国内版',
    protocol: 'chat_completions',
    baseUrl: 'https://api.stepfun.com/v1',
    hint: 'StepFun 国内站按量 API Key',
  },
  {
    key: 'stepfun',
    name: 'StepFun 国际版',
    protocol: 'chat_completions',
    baseUrl: 'https://api.stepfun.ai/v1',
    hint: 'StepFun 国际站按量 API Key',
  },
  {
    key: 'longcat',
    name: 'LongCat',
    protocol: 'chat_completions',
    baseUrl: 'https://api.longcat.chat/openai/v1',
    hint: 'LongCat 的 OpenAI 兼容端点',
  },
  {
    key: 'tencent-tokenhub-cn',
    name: '腾讯 TokenHub 国内版',
    protocol: 'chat_completions',
    baseUrl: 'https://tokenhub.tencentmaas.com/v1',
    hint: '腾讯 TokenHub 国内站按量 API Key',
  },
  {
    key: 'tencent-tokenhub',
    name: '腾讯 TokenHub 国际版',
    protocol: 'chat_completions',
    baseUrl: 'https://tokenhub-intl.tencentmaas.com/v1',
    hint: '腾讯 TokenHub 国际站按量 API Key',
  },
  {
    key: 'tencent-tokenplan-cn',
    name: '腾讯 Token Plan 国内版',
    aliases: ['Tencent', '腾讯云', '腾讯', 'TokenHub', 'Token Plan', 'tokenhub.tencentmaas.com'],
    protocol: 'chat_completions',
    baseUrl: 'https://tokenhub.tencentmaas.com/plan/v3',
    hint: '腾讯云国内站 Token Plan 套餐；请使用 Token Plan 专属 API Key（不是按量 TokenHub API Key 或 WorkBuddy 凭证）；Anthropic 兼容地址为 https://tokenhub.tencentmaas.com/plan/anthropic',
  },
  {
    key: 'xai',
    name: 'xAI',
    protocol: 'chat_completions',
    baseUrl: 'https://api.x.ai/v1',
    hint: 'xAI 的 OpenAI 兼容端点',
  },
  {
    key: 'mistral',
    name: 'Mistral',
    protocol: 'chat_completions',
    baseUrl: 'https://api.mistral.ai/v1',
    hint: 'Mistral 的 OpenAI 兼容端点',
  },
  {
    key: 'groq',
    name: 'Groq',
    protocol: 'chat_completions',
    baseUrl: 'https://api.groq.com/openai/v1',
    hint: 'Groq 的 OpenAI 兼容端点',
  },
  {
    key: 'nous',
    name: 'Nous Portal',
    protocol: 'chat_completions',
    baseUrl: 'https://inference-api.nousresearch.com/v1',
    hint: 'Nous Portal 的按量 API',
  },
  {
    key: 'aihubmix',
    name: 'AiHubMix',
    protocol: 'chat_completions',
    baseUrl: 'https://aihubmix.com/v1',
    hint: 'AiHubMix 的 OpenAI 兼容端点',
  },
  {
    key: 'lmstudio',
    name: 'LM Studio（本地）',
    protocol: 'chat_completions',
    baseUrl: 'http://localhost:1234/v1',
    hint: '先在网关所在机器启动 LM Studio 服务；默认无需鉴权，启用认证后取消勾选并填写 API Key。',
    account: { noAuth: true },
  },
  {
    key: 'xiaomi',
    name: '小米 MiMo',
    protocol: 'chat_completions',
    baseUrl: 'https://api.xiaomimimo.com/v1',
    hint: '小米 MiMo 按量 API',
  },
]
