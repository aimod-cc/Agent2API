#!/usr/bin/env node
/**
 * Generate light/dark SVG visual assets for the 6-language GitHub READMEs.
 *
 * Usage:
 *   node scripts/generate-readme-assets.mjs
 *
 * All assets are written to assets/readme/ and use pure SVG/CSS animations
 * with prefers-reduced-motion fallbacks (no scripts, no external stylesheets).
 */

import { mkdirSync, writeFileSync } from 'node:fs';
import { dirname, join } from 'node:path';
import { fileURLToPath } from 'node:url';

const HERE = dirname(fileURLToPath(import.meta.url));
const ASSETS_DIR = join(HERE, '..', 'assets', 'readme');
mkdirSync(ASSETS_DIR, { recursive: true });

const FONT = "-apple-system, BlinkMacSystemFont, 'Segoe UI', 'PingFang SC', 'Hiragino Sans GB', 'Microsoft YaHei', 'Malgun Gothic', sans-serif";
const MONO = "ui-monospace, SFMono-Regular, 'SF Mono', Menlo, Consolas, monospace";

const esc = (s) =>
  String(s)
    .replaceAll('&', '&amp;')
    .replaceAll('<', '&lt;')
    .replaceAll('>', '&gt;')
    .replaceAll('"', '&quot;')
    .replaceAll("'", '&apos;');

const PALETTES = {
  light: {
    cardBgAlt: '#ffffff',
    border: '#d0d7de',
    borderSoft: '#e2e8f0',
    ink: '#1f2328',
    ink2: '#4b5563',
    ink3: '#656d76',
    brand: '#007AFF',
    cyan: '#0891B2',
    brandBd: 'rgba(0,122,255,0.24)',
    glow1: 'rgba(0,122,255,0.16)',
    glow2: 'rgba(6,182,212,0.12)',
    dot: 'rgba(31,35,40,0.075)',
    wire: '#cbd5e1',
    pillBg: 'rgba(255,255,255,0.92)',
    pillBd: '#d0d7de',
    badgeBg: 'rgba(0,122,255,0.08)',
    badgeFg: '#0056b8',
    hubBg: '#ffffff',
    hubRing: 'rgba(0,122,255,0.24)',
  },
  dark: {
    cardBgAlt: '#161b22',
    border: '#30363d',
    borderSoft: '#242c37',
    ink: '#f0f6fc',
    ink2: '#b6c2cf',
    ink3: '#8b949e',
    brand: '#3B82F6',
    cyan: '#22D3EE',
    brandBd: 'rgba(96,165,250,0.34)',
    glow1: 'rgba(0,122,255,0.28)',
    glow2: 'rgba(34,211,238,0.18)',
    dot: 'rgba(240,246,252,0.065)',
    wire: '#30363d',
    pillBg: 'rgba(22,27,34,0.92)',
    pillBd: '#30363d',
    badgeBg: 'rgba(59,130,246,0.16)',
    badgeFg: '#79c0ff',
    hubBg: '#161b22',
    hubRing: 'rgba(59,130,246,0.38)',
  },
};

const LOCALES = {
  'zh-CN': {
    badge: '本地 AI 路由网关',
    badgeW: 152,
    subtitle: 'AI 路由网关 · Agent 客户端一键接管',
    subtitleSize: 22,
    desc1: '统一 OpenAI / Anthropic / 生图接口，集中管理',
    desc2: '多账号选路、独立插件扩展、代理池与全景请求报表',
    descSize: 15.5,
    chips: [
      { label: 'Rust + Tauri 2', w: 116 },
      { label: 'AGPL-3.0', w: 88 },
      { label: '6 种语言', w: 86 },
      { label: 'Win / macOS / Linux / Docker', w: 198 },
    ],
    topoLeftTitle: '本机客户端',
    topoRightTitle: '统一调度与出口',
    rightNodes: [
      { label: '多账号路由池', color: '#007AFF' },
      { label: '独立插件沙箱', color: '#8B5CF6' },
      { label: '自定义 API', color: '#10B981' },
      { label: '独立出网代理', color: '#06B6D4' },
    ],
    entries: {
      desktop: { title: '桌面客户端', sub: 'Windows / macOS / Linux · 托盘常驻', cta: '查看安装包与快速上手' },
      server: { title: '服务端 & Docker', sub: '双架构容器 · 网页与手机面板', cta: '一键启动命令与部署手册' },
      plugins: { title: '插件生态 & 官网', sub: '独立插件按需装 · agent2api.dev', cta: '浏览开发文档与插件说明' },
    },
    pillarsLabel: '六大核心能力',
    pillars: [
      { title: '统一模型接口', line1: 'OpenAI Chat / Responses / Images 与', line2: 'Anthropic Messages，内置网页工具模拟', color: '#007AFF', icon: 'M6 9h12M15 6l3 3-3 3M18 15H6M9 12l-3 3 3 3' },
      { title: '多账号智能路由', line1: '优先级编排、负载均衡与会话粘性，', line2: '遇到 429 自动故障切换并记录回放轨迹', color: '#06B6D4', icon: 'M4 17l5-5 4 4 7-8M16 8h4v4' },
      { title: 'Agent 客户端接管', line1: '自动识别本机 AI 客户端，多套配置导入、', line2: '写入前差异预览与一键切换回滚', color: '#10B981', icon: 'M6 5h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM9 10l2.5 2L9 14M13 14h3' },
      { title: '独立插件沙箱', line1: '提供商、定时任务与本地采集按需安装，', line2: '区域与额度隔离，敏感权限需明确授权', color: '#8B5CF6', icon: 'M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM16 13v6M13 16h6' },
      { title: '代理池与分权密钥', line1: '单账号绑定独立出网代理，按客户端限制', line2: '可用模型、并发与额度，支持登录人机验证', color: '#F59E0B', icon: 'M12 3l7 3v5c0 4.8-3 8.2-7 10-4-1.8-7-5.2-7-10V6l7-3ZM9.5 12l1.8 1.8 3.5-3.6' },
      { title: '全景报表与自动维护', line1: '365 天活跃热力图、缓存命中率与余额监控，', line2: '按各家窗口自动签到并支持未签补签', color: '#EC4899', icon: 'M5 19V9M10 19V5M15 19v-7M20 19v-4' },
    ],
    footerSlogan: '一个本地网关，连通你的全部 AI 客户端与模型额度',
    footerSloganSize: 22.5,
    footerSub: '如果 Agent2API 帮到了你，欢迎点亮右上角 Star，支持项目持续迭代',
    footerBtn1: '★  去点 Star',
    footerBtn2: '↓  下载最新版',
  },
  en: {
    badge: 'Local AI Routing Gateway',
    badgeW: 196,
    subtitle: 'Local AI Routing Gateway · Agent Takeover',
    subtitleSize: 21,
    desc1: 'Unified OpenAI, Anthropic & Images APIs with',
    desc2: 'multi-account routing, isolated plugins & request analytics',
    descSize: 15.5,
    chips: [
      { label: 'Rust + Tauri 2', w: 116 },
      { label: 'AGPL-3.0', w: 88 },
      { label: '6 Languages', w: 102 },
      { label: 'Win / macOS / Linux / Docker', w: 198 },
    ],
    topoLeftTitle: 'LOCAL CLIENTS',
    topoRightTitle: 'ROUTING & EXITS',
    rightNodes: [
      { label: 'Account Pools', color: '#007AFF' },
      { label: 'WASM Plugins', color: '#8B5CF6' },
      { label: 'Custom APIs', color: '#10B981' },
      { label: 'Proxy Exits', color: '#06B6D4' },
    ],
    entries: {
      desktop: { title: 'Desktop App', sub: 'Win / macOS / Linux · Tray-ready', cta: 'Get installers & quick start' },
      server: { title: 'Server & Docker', sub: 'amd64 / arm64 · Web & mobile UI', cta: 'One-line deploy & guide' },
      plugins: { title: 'Plugins & Docs', sub: 'On-demand plugins · agent2api.dev', cta: 'Explore plugin & user docs' },
    },
    pillarsLabel: 'Six Core Capabilities',
    pillars: [
      { title: 'Unified Model APIs', line1: 'OpenAI Chat / Responses / Images &', line2: 'Anthropic Messages with web tool emulation', color: '#007AFF', icon: 'M6 9h12M15 6l3 3-3 3M18 15H6M9 12l-3 3 3 3' },
      { title: 'Multi-Account Routing', line1: 'Priority ordering, load balancing, sticky', line2: 'sessions & 429 failover with replay traces', color: '#06B6D4', icon: 'M4 17l5-5 4 4 7-8M16 8h4v4' },
      { title: 'Agent Client Takeover', line1: 'Auto-detect local clients, import profiles,', line2: 'preview config diffs & switch cleanly', color: '#10B981', icon: 'M6 5h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM9 10l2.5 2L9 14M13 14h3' },
      { title: 'Isolated Plugin Sandbox', line1: 'Install providers, scheduled tasks & usage', line2: 'collectors on demand with explicit permissions', color: '#8B5CF6', icon: 'M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM16 13v6M13 16h6' },
      { title: 'Proxy Pools & Key Scopes', line1: 'Per-account outbound proxies plus scoped', line2: 'keys for model allowlists, quotas & concurrency', color: '#F59E0B', icon: 'M12 3l7 3v5c0 4.8-3 8.2-7 10-4-1.8-7-5.2-7-10V6l7-3ZM9.5 12l1.8 1.8 3.5-3.6' },
      { title: 'Analytics & Maintenance', line1: '365-day heatmap, cache hit rate & balance', line2: 'tracking with per-window check-in & catch-up', color: '#EC4899', icon: 'M5 19V9M10 19V5M15 19v-7M20 19v-4' },
    ],
    footerSlogan: 'One local gateway for all your AI clients and model quotas',
    footerSloganSize: 21,
    footerSub: 'If Agent2API saves you time, a Star helps the project keep growing',
    footerBtn1: '★  Star on GitHub',
    footerBtn2: '↓  Latest Release',
  },
  'zh-Hant': {
    badge: '本地 AI 路由閘道',
    badgeW: 152,
    subtitle: 'AI 路由閘道 · Agent 客戶端一鍵接管',
    subtitleSize: 22,
    desc1: '統一 OpenAI / Anthropic / 生圖介面，集中管理',
    desc2: '多帳號選路、獨立插件擴充、代理池與全景請求報表',
    descSize: 15.5,
    chips: [
      { label: 'Rust + Tauri 2', w: 116 },
      { label: 'AGPL-3.0', w: 88 },
      { label: '6 種語言', w: 86 },
      { label: 'Win / macOS / Linux / Docker', w: 198 },
    ],
    topoLeftTitle: '本機客戶端',
    topoRightTitle: '統一調度與出口',
    rightNodes: [
      { label: '多帳號路由池', color: '#007AFF' },
      { label: '獨立插件沙盒', color: '#8B5CF6' },
      { label: '自訂 API', color: '#10B981' },
      { label: '獨立出口代理', color: '#06B6D4' },
    ],
    entries: {
      desktop: { title: '桌面客戶端', sub: 'Windows / macOS / Linux · 常駐系統匣', cta: '查看安裝包與快速上手' },
      server: { title: '伺服器 & Docker', sub: '雙架構容器 · 網頁與手機面板', cta: '一鍵啟動指令與部署手冊' },
      plugins: { title: '插件生態 & 官網', sub: '獨立插件按需安裝 · agent2api.dev', cta: '瀏覽開發文件與插件說明' },
    },
    pillarsLabel: '六大核心能力',
    pillars: [
      { title: '統一模型介面', line1: 'OpenAI Chat / Responses / Images 與', line2: 'Anthropic Messages，內建網頁工具模擬', color: '#007AFF', icon: 'M6 9h12M15 6l3 3-3 3M18 15H6M9 12l-3 3 3 3' },
      { title: '多帳號智慧路由', line1: '優先順序編排、負載平衡與工作階段黏性，', line2: '遇到 429 自動故障切換並記錄回放軌跡', color: '#06B6D4', icon: 'M4 17l5-5 4 4 7-8M16 8h4v4' },
      { title: 'Agent 客戶端接管', line1: '自動辨識本機 AI 客戶端，多套設定匯入、', line2: '寫入前差異預覽與一鍵切換回滾', color: '#10B981', icon: 'M6 5h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM9 10l2.5 2L9 14M13 14h3' },
      { title: '獨立插件沙盒', line1: '供應商、排程任務與本機採集按需安裝，', line2: '區域與額度隔離，敏感權限需明確授權', color: '#8B5CF6', icon: 'M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM16 13v6M13 16h6' },
      { title: '代理池與分權金鑰', line1: '單帳號綁定獨立出口代理，依客戶端限制', line2: '可用模型、併發與額度，支援登入人機驗證', color: '#F59E0B', icon: 'M12 3l7 3v5c0 4.8-3 8.2-7 10-4-1.8-7-5.2-7-10V6l7-3ZM9.5 12l1.8 1.8 3.5-3.6' },
      { title: '全景報表與自動維護', line1: '365 天活躍熱力圖、快取命中率與餘額監控，', line2: '依各家視窗自動簽到並支援未簽補簽', color: '#EC4899', icon: 'M5 19V9M10 19V5M15 19v-7M20 19v-4' },
    ],
    footerSlogan: '一個本地閘道，連通你的全部 AI 客戶端與模型額度',
    footerSloganSize: 22.5,
    footerSub: '如果 Agent2API 幫到了你，歡迎點亮右上角 Star，支持專案持續迭代',
    footerBtn1: '★  去點 Star',
    footerBtn2: '↓  下載最新版',
  },
  ja: {
    badge: 'ローカル AI ゲートウェイ',
    badgeW: 196,
    subtitle: 'AI ルーティングゲートウェイ · 一括設定',
    subtitleSize: 20,
    desc1: 'OpenAI / Anthropic / 画像 API を統合し、',
    desc2: '複数アカウント制御・プラグイン・レポートを一元管理',
    descSize: 14.5,
    chips: [
      { label: 'Rust + Tauri 2', w: 116 },
      { label: 'AGPL-3.0', w: 88 },
      { label: '6 言語対応', w: 94 },
      { label: 'Win / macOS / Linux / Docker', w: 198 },
    ],
    topoLeftTitle: 'ローカルクライアント',
    topoRightTitle: '統合制御と出口',
    rightNodes: [
      { label: 'アカウント制御', color: '#007AFF' },
      { label: 'WASM プラグイン', color: '#8B5CF6' },
      { label: 'カスタム API', color: '#10B981' },
      { label: '専用プロキシ', color: '#06B6D4' },
    ],
    entries: {
      desktop: { title: 'デスクトップ版', sub: 'Win / macOS / Linux · 常駐トレイ', cta: 'インストーラーと導入手順' },
      server: { title: 'サーバー & Docker', sub: 'amd64 / arm64 · Web & モバイル', cta: '起動コマンドと手順書' },
      plugins: { title: 'プラグイン & 公式サイト', sub: '必要な機能だけ導入 · agent2api.dev', cta: '開発ドキュメントを開く' },
    },
    pillarsLabel: '6 つの主な機能',
    pillars: [
      { title: '統一モデル API', line1: 'OpenAI Chat / Responses / Images と', line2: 'Anthropic Messages・Web ツール模擬', color: '#007AFF', icon: 'M6 9h12M15 6l3 3-3 3M18 15H6M9 12l-3 3 3 3' },
      { title: '複数アカウント制御', line1: '優先順位・負荷分散・セッション固定、', line2: '429 自動切替とリプレイ履歴の記録', color: '#06B6D4', icon: 'M4 17l5-5 4 4 7-8M16 8h4v4' },
      { title: 'Agent 設定管理', line1: 'ローカルクライアントを自動検出し、', line2: '差分プレビュー付きで切替・復元', color: '#10B981', icon: 'M6 5h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM9 10l2.5 2L9 14M13 14h3' },
      { title: '独立プラグイン環境', line1: 'プロバイダー・定期タスク・利用量収集を', line2: '個別管理し、機密操作は明示承認', color: '#8B5CF6', icon: 'M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM16 13v6M13 16h6' },
      { title: 'プロキシと権限キー', line1: 'アカウント別プロキシとクライアント別', line2: '許可モデル・同時実行・上限管理', color: '#F59E0B', icon: 'M12 3l7 3v5c0 4.8-3 8.2-7 10-4-1.8-7-5.2-7-10V6l7-3ZM9.5 12l1.8 1.8 3.5-3.6' },
      { title: 'レポートと自動保守', line1: '365 日ヒートマップ・キャッシュ率・残高', line2: '監視と時間枠ごとの自動チェックイン', color: '#EC4899', icon: 'M5 19V9M10 19V5M15 19v-7M20 19v-4' },
    ],
    footerSlogan: '1 つのゲートウェイで全 AI クライアントとモデルを統合',
    footerSloganSize: 20,
    footerSub: 'お役に立ったら、右上の Star で応援していただけると嬉しいです',
    footerBtn1: '★  Star を付ける',
    footerBtn2: '↓  最新版を入手',
  },
  ko: {
    badge: '로컬 AI 라우팅 게이트웨이',
    badgeW: 196,
    subtitle: 'AI 라우팅 게이트웨이 · 클라이언트 통합',
    subtitleSize: 20.5,
    desc1: 'OpenAI / Anthropic / 이미지 API를 통합하고',
    desc2: '멀티 계정 라우팅·플러그인·프록시·리포트를 한곳에서 관리',
    descSize: 14.5,
    chips: [
      { label: 'Rust + Tauri 2', w: 116 },
      { label: 'AGPL-3.0', w: 88 },
      { label: '6개 언어', w: 86 },
      { label: 'Win / macOS / Linux / Docker', w: 198 },
    ],
    topoLeftTitle: '로컬 클라이언트',
    topoRightTitle: '통합 라우팅 및 출구',
    rightNodes: [
      { label: '멀티 계정 풀', color: '#007AFF' },
      { label: '독립 플러그인', color: '#8B5CF6' },
      { label: '사용자 정의 API', color: '#10B981' },
      { label: '개별 프록시', color: '#06B6D4' },
    ],
    entries: {
      desktop: { title: '데스크톱 앱', sub: 'Win / macOS / Linux · 트레이 상주', cta: '설치 파일과 빠른 시작' },
      server: { title: '서버 & Docker', sub: 'amd64 / arm64 · 웹 및 모바일', cta: '실행 명령과 배포 가이드' },
      plugins: { title: '플러그인 & 공식 사이트', sub: '필요할 때만 설치 · agent2api.dev', cta: '개발 문서와 가이드 보기' },
    },
    pillarsLabel: '6가지 핵심 기능',
    pillars: [
      { title: '통합 모델 API', line1: 'OpenAI Chat / Responses / Images와', line2: 'Anthropic Messages · 웹 도구 모의 호출', color: '#007AFF', icon: 'M6 9h12M15 6l3 3-3 3M18 15H6M9 12l-3 3 3 3' },
      { title: '멀티 계정 라우팅', line1: '우선순위·부하 분산·세션 고정 지원,', line2: '429 자동 전환 및 리플레이 추적 기록', color: '#06B6D4', icon: 'M4 17l5-5 4 4 7-8M16 8h4v4' },
      { title: 'Agent 클라이언트 관리', line1: '로컬 클라이언트를 자동 감지하고', line2: '변경 미리보기와 원클릭 전환 제공', color: '#10B981', icon: 'M6 5h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM9 10l2.5 2L9 14M13 14h3' },
      { title: '독립 플러그인 샌드박스', line1: '공급자·예약 작업·사용량 수집기를', line2: '필요 시 설치하고 권한을 명시 승인', color: '#8B5CF6', icon: 'M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM16 13v6M13 16h6' },
      { title: '프록시 풀 및 권한 키', line1: '계정별 프록시와 클라이언트별 모델·', line2: '동시성·사용량 한도 키 제어', color: '#F59E0B', icon: 'M12 3l7 3v5c0 4.8-3 8.2-7 10-4-1.8-7-5.2-7-10V6l7-3ZM9.5 12l1.8 1.8 3.5-3.6' },
      { title: '리포트 및 자동 유지보수', line1: '365일 히트맵·캐시 적중률·잔액 확인', line2: '및 시간대별 자동 체크인과 보충 실행', color: '#EC4899', icon: 'M5 19V9M10 19V5M15 19v-7M20 19v-4' },
    ],
    footerSlogan: '하나의 로컬 게이트웨이로 모든 AI 클라이언트를 연결하세요',
    footerSloganSize: 20.5,
    footerSub: '도움이 되셨다면 오른쪽 위 Star로 프로젝트를 응원해 주세요',
    footerBtn1: '★  Star 누르기',
    footerBtn2: '↓  최신 버전',
  },
  'pt-BR': {
    badge: 'Gateway Local de IA',
    badgeW: 176,
    subtitle: 'Gateway de IA · Gerenciamento de Agentes',
    subtitleSize: 20.5,
    desc1: 'APIs unificadas OpenAI, Anthropic e Imagens com',
    desc2: 'roteamento multi-conta, plugins isolados e relatórios',
    descSize: 15,
    chips: [
      { label: 'Rust + Tauri 2', w: 116 },
      { label: 'AGPL-3.0', w: 88 },
      { label: '6 Idiomas', w: 92 },
      { label: 'Win / macOS / Linux / Docker', w: 198 },
    ],
    topoLeftTitle: 'CLIENTES LOCAIS',
    topoRightTitle: 'ROTEAMENTO & SAÍDAS',
    rightNodes: [
      { label: 'Pool de Contas', color: '#007AFF' },
      { label: 'Plugins WASM', color: '#8B5CF6' },
      { label: 'APIs Custom', color: '#10B981' },
      { label: 'Proxies', color: '#06B6D4' },
    ],
    entries: {
      desktop: { title: 'App Desktop', sub: 'Win / macOS / Linux · Bandeja', cta: 'Instaladores e início rápido' },
      server: { title: 'Servidor & Docker', sub: 'amd64 / arm64 · Web e mobile', cta: 'Deploy rápido e guia completo' },
      plugins: { title: 'Plugins & Docs', sub: 'Sob demanda · agent2api.dev', cta: 'Explorar documentação' },
    },
    pillarsLabel: 'Seis Recursos Principais',
    pillars: [
      { title: 'APIs Unificadas', line1: 'OpenAI Chat / Responses / Images e', line2: 'Anthropic Messages com emulação web', color: '#007AFF', icon: 'M6 9h12M15 6l3 3-3 3M18 15H6M9 12l-3 3 3 3' },
      { title: 'Roteamento Multi-conta', line1: 'Prioridade, balanceamento, afinidade e', line2: 'failover 429 com replay de decisões', color: '#06B6D4', icon: 'M4 17l5-5 4 4 7-8M16 8h4v4' },
      { title: 'Clientes Agent', line1: 'Detecta clientes locais, importa perfis,', line2: 'mostra prévia de diff e troca seguro', color: '#10B981', icon: 'M6 5h12a2 2 0 0 1 2 2v10a2 2 0 0 1-2 2H6a2 2 0 0 1-2-2V7a2 2 0 0 1 2-2ZM9 10l2.5 2L9 14M13 14h3' },
      { title: 'Plugins em Sandbox', line1: 'Provedores, tarefas e coletores sob', line2: 'demanda com permissão explícita', color: '#8B5CF6', icon: 'M5 5h6v6H5zM13 5h6v6h-6zM5 13h6v6H5zM16 13v6M13 16h6' },
      { title: 'Proxies e Chaves', line1: 'Proxies por conta e chaves com limite', line2: 'de modelos, concorrência e cota', color: '#F59E0B', icon: 'M12 3l7 3v5c0 4.8-3 8.2-7 10-4-1.8-7-5.2-7-10V6l7-3ZM9.5 12l1.8 1.8 3.5-3.6' },
      { title: 'Relatórios e Rotinas', line1: 'Mapa de 365 dias, cache, saldos e', line2: 'check-in diário por janela de provedor', color: '#EC4899', icon: 'M5 19V9M10 19V5M15 19v-7M20 19v-4' },
    ],
    footerSlogan: 'Um gateway local para todos os seus clientes de IA',
    footerSloganSize: 21,
    footerSub: 'Se o Agent2API ajudou você, uma Star ajuda o projeto a crescer',
    footerBtn1: '★  Dar Star',
    footerBtn2: '↓  Última Versão',
  },
};

/** Official Agent2API BrandMark (identical geometry & solid #007AFF from brand-logo.tsx / favicon.svg) */
function brandIcon(x, y, size, glowFilterId) {
  const scale = (size / 24).toFixed(4);
  const filterAttr = glowFilterId ? ` filter="url(#${glowFilterId})"` : '';
  return `
  <g transform="translate(${x}, ${y}) scale(${scale})"${filterAttr}>
    <rect width="24" height="24" rx="5.4" fill="#007AFF"/>
    <g fill="none" stroke="#FFFFFF" stroke-width="2.2" stroke-linecap="round" stroke-linejoin="round">
      <path d="M5.23 9.24h10.71"/>
      <path d="M15.94 6.72 18.77 9.24 15.94 11.76"/>
      <path d="M18.77 14.76H8.06"/>
      <path d="M8.06 12.24 5.23 14.76 8.06 17.28"/>
    </g>
  </g>`;
}

function buildHero(lang, theme) {
  const p = PALETTES[theme];
  const c = LOCALES[lang];
  const id = `hero-${lang}-${theme}`;

  const leftXs = 640;
  const hubX = 875;
  const hubY = 200;
  const rightX = 995;
  const ys = [92, 164, 236, 308];
  const leftNodes = ['Claude Code', 'Codex', 'OpenCode', 'DSH / Copilot'];
  const nodeW = 114;
  const rightW = 152;
  const nodeH = 38;

  const leftPaths = ys
    .map((y, i) => {
      const x1 = leftXs + nodeW;
      const d = `M ${x1} ${y} C ${x1 + 56} ${y}, ${hubX - 96} ${hubY}, ${hubX - 48} ${hubY}`;
      return `
      <path d="${d}" fill="none" stroke="${p.wire}" stroke-width="1.5"/>
      <path class="flow flow-${i}" d="${d}" fill="none" stroke="url(#${id}-flow-l)" stroke-width="2" stroke-linecap="round" stroke-dasharray="8 14"/>`;
    })
    .join('');

  const rightPaths = ys
    .map((y, i) => {
      const d = `M ${hubX + 48} ${hubY} C ${hubX + 96} ${hubY}, ${rightX - 46} ${y}, ${rightX} ${y}`;
      return `
      <path d="${d}" fill="none" stroke="${p.wire}" stroke-width="1.5"/>
      <path class="flow flow-r-${i}" d="${d}" fill="none" stroke="${c.rightNodes[i].color}" stroke-opacity="0.85" stroke-width="2" stroke-linecap="round" stroke-dasharray="8 14"/>`;
    })
    .join('');

  const leftNodesSvg = leftNodes
    .map((label, i) => {
      const y = ys[i] - nodeH / 2;
      return `
      <g>
        <rect x="${leftXs}" y="${y}" width="${nodeW}" height="${nodeH}" rx="12" fill="${p.pillBg}" stroke="${p.pillBd}" stroke-width="1"/>
        <circle cx="${leftXs + 16}" cy="${ys[i]}" r="3.5" fill="${p.brand}" opacity="0.85"/>
        <text x="${leftXs + 28}" y="${ys[i] + 4.5}" font-family="${FONT}" font-size="12.5" font-weight="600" fill="${p.ink}">${esc(label)}</text>
      </g>`;
    })
    .join('');

  const rightNodesSvg = c.rightNodes
    .map((item, i) => {
      const y = ys[i] - nodeH / 2;
      return `
      <g>
        <rect x="${rightX}" y="${y}" width="${rightW}" height="${nodeH}" rx="12" fill="${p.pillBg}" stroke="${p.pillBd}" stroke-width="1"/>
        <rect x="${rightX + 12}" y="${ys[i] - 5}" width="10" height="10" rx="3" fill="${item.color}"/>
        <text x="${rightX + 30}" y="${ys[i] + 4.5}" font-family="${FONT}" font-size="12.2" font-weight="600" fill="${p.ink}">${esc(item.label)}</text>
      </g>`;
    })
    .join('');

  let chipX = 56;
  const chipsSvg = c.chips
    .map(({ label, w }) => {
      const svg = `
      <g>
        <rect x="${chipX}" y="316" width="${w}" height="32" rx="16" fill="${p.pillBg}" stroke="${p.pillBd}" stroke-width="1"/>
        <text x="${chipX + w / 2}" y="336.5" text-anchor="middle" font-family="${FONT}" font-size="12" font-weight="600" fill="${p.ink2}">${esc(label)}</text>
      </g>`;
      chipX += w + 10;
      return svg;
    })
    .join('');

  return `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="400" viewBox="0 0 1200 400" role="img" aria-label="Agent2API Hero Banner">
  <defs>
    <linearGradient id="${id}-bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${theme === 'dark' ? '#0f172a' : '#f8fbff'}"/>
      <stop offset="55%" stop-color="${theme === 'dark' ? '#0d1117' : '#f3f7fc'}"/>
      <stop offset="100%" stop-color="${theme === 'dark' ? '#111827' : '#eef5ff'}"/>
    </linearGradient>
    <radialGradient id="${id}-glow1" cx="0.22" cy="0.22" r="0.58">
      <stop offset="0%" stop-color="${p.glow1}"/>
      <stop offset="100%" stop-color="rgba(0,122,255,0)"/>
    </radialGradient>
    <radialGradient id="${id}-glow2" cx="0.78" cy="0.52" r="0.45">
      <stop offset="0%" stop-color="${p.glow2}"/>
      <stop offset="100%" stop-color="rgba(6,182,212,0)"/>
    </radialGradient>
    <linearGradient id="${id}-flow-l" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="${p.cyan}"/>
      <stop offset="100%" stop-color="${p.brand}"/>
    </linearGradient>
    <pattern id="${id}-dots" width="24" height="24" patternUnits="userSpaceOnUse">
      <circle cx="2" cy="2" r="1.1" fill="${p.dot}"/>
    </pattern>
    <filter id="${id}-icon-glow" x="-30%" y="-30%" width="160%" height="160%">
      <feDropShadow dx="0" dy="8" stdDeviation="10" flood-color="#007AFF" flood-opacity="${theme === 'dark' ? '0.45' : '0.26'}"/>
    </filter>
    <filter id="${id}-hub-shadow" x="-35%" y="-35%" width="170%" height="170%">
      <feDropShadow dx="0" dy="8" stdDeviation="14" flood-color="#007AFF" flood-opacity="${theme === 'dark' ? '0.35' : '0.18'}"/>
    </filter>
    <clipPath id="${id}-clip">
      <rect x="1" y="1" width="1198" height="398" rx="24"/>
    </clipPath>
  </defs>
  <style>
    @keyframes a2aFlow { from { stroke-dashoffset: 44; } to { stroke-dashoffset: 0; } }
    @keyframes a2aPulse { 0%, 100% { opacity: 0.45; transform: scale(1); } 50% { opacity: 0.14; transform: scale(1.16); } }
    @keyframes a2aDot { 0%, 100% { opacity: 1; } 50% { opacity: 0.45; } }
    .flow { animation: a2aFlow 2.6s linear infinite; }
    .flow-1 { animation-duration: 2.9s; }
    .flow-2 { animation-duration: 2.4s; }
    .flow-3 { animation-duration: 3.2s; }
    .flow-r-1 { animation-duration: 3.0s; }
    .flow-r-2 { animation-duration: 2.3s; }
    .pulse-ring { transform-box: fill-box; transform-origin: center; animation: a2aPulse 3.4s ease-in-out infinite; }
    .pulse-ring-2 { transform-box: fill-box; transform-origin: center; animation: a2aPulse 3.4s ease-in-out 1.7s infinite; }
    .live-dot { animation: a2aDot 2.2s ease-in-out infinite; }
    @media (prefers-reduced-motion: reduce) {
      .flow, .pulse-ring, .pulse-ring-2, .live-dot { animation: none; }
    }
  </style>
  <g clip-path="url(#${id}-clip)">
    <rect x="1" y="1" width="1198" height="398" rx="24" fill="url(#${id}-bg)"/>
    <rect x="1" y="1" width="1198" height="398" fill="url(#${id}-dots)"/>
    <rect x="1" y="1" width="1198" height="398" fill="url(#${id}-glow1)"/>
    <rect x="1" y="1" width="1198" height="398" fill="url(#${id}-glow2)"/>
    <rect x="606" y="42" width="1" height="316" fill="${p.borderSoft}" opacity="0.85"/>

    <g>
      <rect x="56" y="52" width="${c.badgeW}" height="30" rx="15" fill="${p.badgeBg}" stroke="${p.brandBd}" stroke-width="1"/>
      <circle class="live-dot" cx="73" cy="67" r="4" fill="#10B981"/>
      <text x="85" y="71.5" font-family="${FONT}" font-size="12" font-weight="600" fill="${p.badgeFg}">${esc(c.badge)}</text>
    </g>

    ${brandIcon(56, 108, 68, `${id}-icon-glow`)}

    <text x="142" y="158" font-family="${FONT}" font-size="52" font-weight="800" letter-spacing="-1.6" fill="${p.ink}">Agent2API</text>

    <text x="56" y="226" font-family="${FONT}" font-size="${c.subtitleSize}" font-weight="700" fill="${p.ink}">${esc(c.subtitle)}</text>
    <text x="56" y="262" font-family="${FONT}" font-size="${c.descSize}" fill="${p.ink2}">${esc(c.desc1)}</text>
    <text x="56" y="286" font-family="${FONT}" font-size="${c.descSize}" fill="${p.ink2}">${esc(c.desc2)}</text>

    ${chipsSvg}

    <g>
      <text x="640" y="52" font-family="${FONT}" font-size="11" font-weight="700" letter-spacing="1.1" fill="${p.ink3}">${esc(c.topoLeftTitle)}</text>
      <text x="995" y="52" font-family="${FONT}" font-size="11" font-weight="700" letter-spacing="1.1" fill="${p.ink3}">${esc(c.topoRightTitle)}</text>

      ${leftPaths}
      ${rightPaths}
      ${leftNodesSvg}
      ${rightNodesSvg}

      <circle class="pulse-ring" cx="${hubX}" cy="${hubY}" r="58" fill="none" stroke="${p.brand}" stroke-width="1.5"/>
      <circle class="pulse-ring-2" cx="${hubX}" cy="${hubY}" r="72" fill="none" stroke="${p.cyan}" stroke-width="1"/>
      <circle cx="${hubX}" cy="${hubY}" r="48" fill="${p.hubBg}" stroke="${p.hubRing}" stroke-width="1.5" filter="url(#${id}-hub-shadow)"/>
      ${brandIcon(hubX - 22, hubY - 22, 44, `${id}-icon-glow`)}
    </g>
  </g>
  <rect x="1" y="1" width="1198" height="398" rx="24" fill="none" stroke="${p.border}" stroke-width="1"/>
</svg>`;
}

function buildEntryCard(kind, lang, theme) {
  const p = PALETTES[theme];
  const entry = LOCALES[lang].entries[kind];
  const id = `entry-${kind}-${lang}-${theme}`;

  const styleMap = {
    desktop: {
      accent: '#007AFF',
      soft: theme === 'dark' ? 'rgba(0,122,255,0.18)' : 'rgba(0,122,255,0.10)',
      arrow: '→',
      icon: `<rect x="4" y="5" width="18" height="12" rx="2.4" fill="none" stroke="#007AFF" stroke-width="2"/><path d="M9 21h8M13 17v4" fill="none" stroke="#007AFF" stroke-width="2" stroke-linecap="round"/>`,
    },
    server: {
      accent: '#10B981',
      soft: theme === 'dark' ? 'rgba(16,185,129,0.18)' : 'rgba(16,185,129,0.10)',
      arrow: '→',
      icon: `<rect x="4" y="4.5" width="18" height="6.5" rx="2" fill="none" stroke="#10B981" stroke-width="2"/><rect x="4" y="14" width="18" height="6.5" rx="2" fill="none" stroke="#10B981" stroke-width="2"/><circle cx="8" cy="7.75" r="1" fill="#10B981"/><circle cx="8" cy="17.25" r="1" fill="#10B981"/><path d="M12 7.75h6M12 17.25h6" stroke="#10B981" stroke-width="1.8" stroke-linecap="round"/>`,
    },
    plugins: {
      accent: '#8B5CF6',
      soft: theme === 'dark' ? 'rgba(139,92,246,0.18)' : 'rgba(139,92,246,0.10)',
      arrow: '↗',
      icon: `<rect x="4.5" y="4.5" width="7" height="7" rx="2" fill="none" stroke="#8B5CF6" stroke-width="2"/><rect x="14.5" y="4.5" width="7" height="7" rx="2" fill="none" stroke="#8B5CF6" stroke-width="2"/><rect x="4.5" y="14.5" width="7" height="7" rx="2" fill="none" stroke="#8B5CF6" stroke-width="2"/><path d="M18 14.5v7M14.5 18h7" stroke="#8B5CF6" stroke-width="2" stroke-linecap="round"/>`,
    },
  };

  const s = styleMap[kind];
  const titleSize = entry.title.length > 12 ? 16.5 : 18.5;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="388" height="136" viewBox="0 0 388 136" role="img" aria-label="${esc(entry.title)}">
  <defs>
    <radialGradient id="${id}-g" cx="0.9" cy="0.1" r="0.65">
      <stop offset="0%" stop-color="${s.soft}"/>
      <stop offset="100%" stop-color="rgba(0,0,0,0)"/>
    </radialGradient>
  </defs>
  <style>
    @media (prefers-reduced-motion: reduce) { * { animation: none; } }
  </style>
  <rect x="0.75" y="0.75" width="386.5" height="134.5" rx="18" fill="${p.cardBgAlt}" stroke="${p.border}" stroke-width="1"/>
  <rect x="0.75" y="0.75" width="386.5" height="134.5" rx="18" fill="url(#${id}-g)"/>
  <rect x="22" y="22" width="44" height="44" rx="13" fill="${s.soft}"/>
  <g transform="translate(31, 31)">${s.icon}</g>
  <text x="80" y="41" font-family="${FONT}" font-size="${titleSize}" font-weight="700" fill="${p.ink}">${esc(entry.title)}</text>
  <text x="80" y="63" font-family="${FONT}" font-size="12.5" fill="${p.ink3}">${esc(entry.sub)}</text>
  <line x1="22" y1="86" x2="366" y2="86" stroke="${p.borderSoft}" stroke-width="1"/>
  <text x="22" y="114" font-family="${FONT}" font-size="13" font-weight="600" fill="${s.accent}">${esc(entry.cta)}</text>
  <text x="366" y="115" text-anchor="end" font-family="${FONT}" font-size="17" font-weight="700" fill="${s.accent}">${s.arrow}</text>
</svg>`;
}

function buildPillars(lang, theme) {
  const p = PALETTES[theme];
  const c = LOCALES[lang];

  const cardW = 388;
  const cardH = 144;
  const gapX = 18;
  const gapY = 18;

  const cards = c.pillars
    .map((item, idx) => {
      const col = idx % 3;
      const row = Math.floor(idx / 3);
      const x = col * (cardW + gapX);
      const y = row * (cardH + gapY);
      const soft = `${item.color}${theme === 'dark' ? '26' : '16'}`;
      return `
  <g transform="translate(${x}, ${y})">
    <rect x="0.75" y="0.75" width="${cardW - 1.5}" height="${cardH - 1.5}" rx="18" fill="${p.cardBgAlt}" stroke="${p.border}" stroke-width="1"/>
    <rect x="22" y="22" width="40" height="40" rx="12" fill="${soft}"/>
    <g transform="translate(30, 30)" fill="none" stroke="${item.color}" stroke-width="1.9" stroke-linecap="round" stroke-linejoin="round">
      <path d="${item.icon}"/>
    </g>
    <text x="74" y="48" font-family="${FONT}" font-size="16" font-weight="700" fill="${p.ink}">${esc(item.title)}</text>
    <text x="22" y="92" font-family="${FONT}" font-size="13" fill="${p.ink2}">${esc(item.line1)}</text>
    <text x="22" y="114" font-family="${FONT}" font-size="13" fill="${p.ink2}">${esc(item.line2)}</text>
  </g>`;
    })
    .join('');

  return `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="308" viewBox="0 0 1200 308" role="img" aria-label="${esc(c.pillarsLabel)}">
  <style>
    @media (prefers-reduced-motion: reduce) { * { animation: none; } }
  </style>
  ${cards}
</svg>`;
}

function buildDivider(theme) {
  const p = PALETTES[theme];
  const id = `div-${theme}`;
  return `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="24" viewBox="0 0 1200 24" role="presentation">
  <defs>
    <linearGradient id="${id}-l" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="${p.border}" stop-opacity="0"/>
      <stop offset="100%" stop-color="${p.border}" stop-opacity="0.95"/>
    </linearGradient>
    <linearGradient id="${id}-r" x1="0" y1="0" x2="1" y2="0">
      <stop offset="0%" stop-color="${p.border}" stop-opacity="0.95"/>
      <stop offset="100%" stop-color="${p.border}" stop-opacity="0"/>
    </linearGradient>
  </defs>
  <style>
    @media (prefers-reduced-motion: reduce) { * { animation: none; } }
  </style>
  <rect x="0" y="11.5" width="564" height="1" fill="url(#${id}-l)"/>
  <rect x="636" y="11.5" width="564" height="1" fill="url(#${id}-r)"/>
  <rect x="576" y="2" width="48" height="20" rx="10" fill="${p.cardBgAlt}" stroke="${p.border}" stroke-width="1"/>
  <g transform="translate(591, 3) scale(0.75)" fill="none" stroke="${p.brand}" stroke-width="2.1" stroke-linecap="round" stroke-linejoin="round">
    <path d="M5.23 9.24h10.71M15.94 6.72 18.77 9.24 15.94 11.76M18.77 14.76H8.06M8.06 12.24 5.23 14.76 8.06 17.28"/>
  </g>
</svg>`;
}

function buildFooter(lang, theme) {
  const p = PALETTES[theme];
  const c = LOCALES[lang];
  const id = `footer-${lang}-${theme}`;

  return `<svg xmlns="http://www.w3.org/2000/svg" width="1200" height="160" viewBox="0 0 1200 160" role="img" aria-label="Agent2API Footer Banner">
  <defs>
    <linearGradient id="${id}-bg" x1="0" y1="0" x2="1" y2="1">
      <stop offset="0%" stop-color="${theme === 'dark' ? '#0f172a' : '#f8fbff'}"/>
      <stop offset="100%" stop-color="${theme === 'dark' ? '#131d2e' : '#edf4ff'}"/>
    </linearGradient>
    <radialGradient id="${id}-glow" cx="0.5" cy="0.0" r="0.72">
      <stop offset="0%" stop-color="${p.glow1}"/>
      <stop offset="100%" stop-color="rgba(0,122,255,0)"/>
    </radialGradient>
    <filter id="${id}-icon-glow" x="-30%" y="-30%" width="160%" height="160%">
      <feDropShadow dx="0" dy="6" stdDeviation="8" flood-color="#007AFF" flood-opacity="${theme === 'dark' ? '0.45' : '0.24'}"/>
    </filter>
  </defs>
  <style>
    @media (prefers-reduced-motion: reduce) { * { animation: none; } }
  </style>
  <rect x="1" y="1" width="1198" height="158" rx="22" fill="url(#${id}-bg)" stroke="${p.border}" stroke-width="1"/>
  <rect x="1" y="1" width="1198" height="158" rx="22" fill="url(#${id}-glow)"/>
  ${brandIcon(48, 52, 56, `${id}-icon-glow`)}
  <text x="122" y="75" font-family="${FONT}" font-size="${c.footerSloganSize}" font-weight="800" fill="${p.ink}">${esc(c.footerSlogan)}</text>
  <text x="122" y="103" font-family="${FONT}" font-size="13.5" fill="${p.ink2}">${esc(c.footerSub)}</text>

  <g transform="translate(720, 60)">
    <rect width="136" height="40" rx="20" fill="${p.brand}"/>
    <text x="68" y="25" text-anchor="middle" font-family="${FONT}" font-size="13" font-weight="700" fill="#ffffff">${esc(c.footerBtn1)}</text>
  </g>
  <g transform="translate(868, 60)">
    <rect width="140" height="40" rx="20" fill="${p.pillBg}" stroke="${p.pillBd}" stroke-width="1"/>
    <text x="70" y="25" text-anchor="middle" font-family="${FONT}" font-size="13" font-weight="600" fill="${p.ink}">${esc(c.footerBtn2)}</text>
  </g>
  <g transform="translate(1020, 60)">
    <rect width="132" height="40" rx="20" fill="${p.pillBg}" stroke="${p.pillBd}" stroke-width="1"/>
    <text x="66" y="25" text-anchor="middle" font-family="${MONO}" font-size="12.5" font-weight="600" fill="${p.brand}">agent2api.dev ↗</text>
  </g>
</svg>`;
}

const files = [];
for (const theme of ['light', 'dark']) {
  files.push([`divider-${theme}.svg`, buildDivider(theme)]);
  for (const lang of Object.keys(LOCALES)) {
    files.push([`hero-${lang}-${theme}.svg`, buildHero(lang, theme)]);
    files.push([`pillars-${lang}-${theme}.svg`, buildPillars(lang, theme)]);
    files.push([`footer-${lang}-${theme}.svg`, buildFooter(lang, theme)]);
    for (const kind of ['desktop', 'server', 'plugins']) {
      files.push([`entry-${kind}-${lang}-${theme}.svg`, buildEntryCard(kind, lang, theme)]);
    }
  }
}

for (const [name, svg] of files) {
  writeFileSync(join(ASSETS_DIR, name), svg, 'utf8');
}
console.log(`Generated ${files.length} SVG assets in ${ASSETS_DIR}`);
