export type RequestProtocolDisplay = {
  client: string
  upstream: string
  converted: boolean
  /** 列表主行展示文本（发生转换时为上游协议，未转换时为唯一协议，空为 ''） */
  mainLabel: string
  /** 列表次行展示文本（仅发生转换时为下游请求协议，否则为 ''） */
  subLabel: string
  mainFullLabel: string
  subFullLabel: string
  /** 详情页与移动端单行展示：未转换 `/v1/chat/completions`，发生转换 `/v1/messages → /v1/chat/completions`，未知 `''` */
  inlineText: string
}

export type RequestProtocolContext = {
  provider?: unknown
  isStream?: boolean | null
}

type Translate = (key: string) => string

const identity: Translate = text => text

function geminiEndpoint(ctx?: RequestProtocolContext): string {
  const provider = String(ctx?.provider ?? '').trim().toLowerCase()
  const nonStream = ctx?.isStream === false
  if (provider === 'antigravity') {
    return nonStream ? '/v1internal:generateContent' : '/v1internal:streamGenerateContent'
  }
  if (provider === 'accio') {
    return '/api/adk/llm/generateContent'
  }
  return nonStream ? '/v1beta/models:generateContent' : '/v1beta/models:streamGenerateContent'
}

export function normalizeRequestProtocol(raw: unknown): string {
  const trimmed = String(raw ?? '').trim().toLowerCase()
  switch (trimmed) {
    case '':
      return ''
    case 'chat':
    case 'chat_completions':
    case 'openai_chat':
    case 'openai':
    case '/chat/completions':
    case '/v1/chat/completions':
      return 'chat_completions'
    case 'responses':
    case 'openai_responses':
    case '/responses':
    case '/v1/responses':
      return 'responses'
    case 'anthropic':
    case 'messages':
    case 'anthropic_messages':
    case '/messages':
    case '/v1/messages':
      return 'anthropic'
    case 'gemini':
    case 'antigravity_gemini':
    case ':generatecontent':
    case ':streamgeneratecontent':
      return 'gemini'
    case 'images_generations':
    case 'image_generations':
    case '/images/generations':
    case '/v1/images/generations':
      return 'images_generations'
    case 'images_edits':
    case 'image_edits':
    case '/images/edits':
    case '/v1/images/edits':
      return 'images_edits'
    case 'images':
    case 'openai_images':
    case '/images':
      return 'images'
    case 'embeddings':
    case 'embedding':
    case 'openai_embeddings':
    case '/embeddings':
    case '/v1/embeddings':
      return 'embeddings'
    case 'rerank':
    case 'reranks':
    case 'cohere_rerank':
    case '/rerank':
    case '/v1/rerank':
    case '/v2/rerank':
      return 'rerank'
    case 'decisions':
    case 'decision':
    case 'openai_decisions':
    case '/decisions':
    case '/v1/decisions':
      return 'decisions'
    case 'systemone':
    case 'system_one':
    case 'system-one':
    case 'typesafe_systemone':
    case '/systemone':
    case '/v1/systemone':
      return 'systemone'
    case 'tts':
    case 'speech':
    case 'audio_speech':
    case '/audio/speech':
    case '/v1/audio/speech':
      return 'tts'
    case 'gemini_tts':
      return 'gemini_tts'
    case 'transcription':
    case 'transcriptions':
    case 'asr':
    case 'stt':
    case 'audio_transcription':
    case 'audio_transcriptions':
    case '/audio/transcriptions':
    case '/v1/audio/transcriptions':
      return 'transcription'
    case 'claude_cli':
      return 'claude_cli'
    case 'ai_sdk_ndjson':
      return 'ai_sdk_ndjson'
    case 'chatglm_snapshot':
      return 'chatglm_snapshot'
    case 'proprietary':
      return 'proprietary'
    default:
      return trimmed
  }
}

export function requestProtocolShortLabel(
  raw: unknown,
  translate: Translate = identity,
  ctx?: RequestProtocolContext,
): string {
  const key = normalizeRequestProtocol(raw)
  switch (key) {
    case '':
      return ''
    case 'chat_completions':
      return '/v1/chat/completions'
    case 'responses':
      return '/v1/responses'
    case 'anthropic':
      return '/v1/messages'
    case 'gemini':
      return geminiEndpoint(ctx)
    case 'images_generations':
      return '/v1/images/generations'
    case 'images_edits':
      return '/v1/images/edits'
    case 'images':
      return '/v1/images'
    case 'embeddings':
      return '/v1/embeddings'
    case 'rerank':
      return '/v1/rerank'
    case 'decisions':
      return '/v1/decisions'
    case 'systemone':
      return '/v1/systemone'
    case 'tts':
      return '/v1/audio/speech'
    case 'gemini_tts':
      return 'Gemini TTS'
    case 'transcription':
      return '/v1/audio/transcriptions'
    case 'claude_cli':
      return 'Claude CLI'
    case 'ai_sdk_ndjson':
      return 'AI SDK'
    case 'chatglm_snapshot':
      return 'ChatGLM'
    case 'proprietary':
      return translate('私有协议')
    default:
      return String(raw ?? '').trim()
  }
}

export function requestProtocolFullLabel(
  raw: unknown,
  translate: Translate = identity,
  ctx?: RequestProtocolContext,
): string {
  const key = normalizeRequestProtocol(raw)
  switch (key) {
    case '':
      return ''
    case 'chat_completions':
      return '/v1/chat/completions (OpenAI Chat Completions)'
    case 'responses':
      return '/v1/responses (OpenAI Responses)'
    case 'anthropic':
      return '/v1/messages (Anthropic Messages)'
    case 'gemini': {
      const provider = String(ctx?.provider ?? '').trim().toLowerCase()
      const family = provider === 'antigravity'
        ? 'Antigravity Gemini'
        : provider === 'accio'
          ? 'Accio Gemini'
          : 'Gemini API'
      return `${geminiEndpoint(ctx)} (${family})`
    }
    case 'images_generations':
      return '/v1/images/generations (OpenAI Images)'
    case 'images_edits':
      return '/v1/images/edits (OpenAI Images)'
    case 'images':
      return '/v1/images (OpenAI Images)'
    case 'embeddings':
      return '/v1/embeddings (OpenAI Embeddings)'
    case 'rerank':
      return '/v1/rerank (Rerank)'
    case 'decisions':
      return '/v1/decisions (OpenAI Decisions)'
    case 'systemone':
      return '/v1/systemone (System One)'
    case 'tts':
      return '/v1/audio/speech (OpenAI Speech)'
    case 'gemini_tts':
      return '/v1beta/models:generateContent (Gemini TTS)'
    case 'transcription':
      return '/v1/audio/transcriptions (OpenAI Transcription)'
    case 'claude_cli':
      return 'Claude Code CLI'
    case 'ai_sdk_ndjson':
      return 'AI SDK NDJSON'
    case 'chatglm_snapshot':
      return 'ChatGLM'
    case 'proprietary':
      return translate('私有协议')
    default:
      return String(raw ?? '').trim()
  }
}

function isSpecificImages(key: string): boolean {
  return key === 'images_generations' || key === 'images_edits'
}

export function describeRequestProtocol(
  clientRaw: unknown,
  upstreamRaw: unknown,
  translate: Translate = identity,
  ctx?: RequestProtocolContext,
): RequestProtocolDisplay {
  const client = normalizeRequestProtocol(clientRaw)
  const upstream = normalizeRequestProtocol(upstreamRaw)
  const sameImageFamily =
    (client === 'images' && isSpecificImages(upstream))
    || (upstream === 'images' && isSpecificImages(client))
  const converted = Boolean(client && upstream && client !== upstream && !sameImageFamily)
  const shown = sameImageFamily
    ? (isSpecificImages(upstream) ? upstream : client)
    : (upstream || client)
  const mainKey = converted ? upstream : shown
  const subKey = converted ? client : ''
  const mainCtx = ctx
  const subCtx: RequestProtocolContext | undefined = converted ? { isStream: ctx?.isStream } : ctx
  const mainLabel = requestProtocolShortLabel(mainKey, translate, mainCtx)
  const subLabel = requestProtocolShortLabel(subKey, translate, subCtx)
  const mainFullLabel = requestProtocolFullLabel(mainKey, translate, mainCtx)
  const subFullLabel = requestProtocolFullLabel(subKey, translate, subCtx)
  const inlineText = converted
    ? `${subLabel} → ${mainLabel}`
    : mainLabel
  return {
    client,
    upstream,
    converted,
    mainLabel,
    subLabel,
    mainFullLabel,
    subFullLabel,
    inlineText,
  }
}
