#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigFormat {
    Json,
    Jsonc,
    Toml,
    JsonEnv,
    Yaml,
}

impl ConfigFormat {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Json => "json",
            Self::Jsonc => "jsonc",
            Self::Toml => "toml",
            Self::JsonEnv => "json+env",
            Self::Yaml => "yaml",
        }
    }
}

#[derive(Debug, Clone, Copy)]
pub struct ClientDef {
    pub id: &'static str,
    pub name: &'static str,
    pub vendor: &'static str,
    pub hue: u16,
    pub letter: &'static str,
    pub icon: &'static str,
    pub icon_full: bool,
    pub format: ConfigFormat,
    pub binaries: &'static [&'static str],
    pub behavior: &'static str,
    pub protocols: &'static [&'static str],
    pub writable: bool,
    pub gateway: bool,
    pub models: bool,
    pub effort: bool,
    pub default_model: bool,
    pub toggle: bool,
    pub env_key: bool,
    pub needs_restart: bool,
    pub note: &'static str,
    pub docs: &'static str,
}

pub const CLIENTS: &[ClientDef] = &[
    ClientDef {
        id: "claude-code", name: "Claude Code", vendor: "Anthropic", hue: 28, letter: "CC",
        icon: "claude-code.svg", icon_full: false, format: ConfigFormat::Json, binaries: &["claude"],
        behavior: "single", protocols: &["anthropic"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "多模型菜单需要 Claude Code 2.1.242+，逐模型思考设置需要 2.1.251+；项目或托管设置仍可能覆盖用户设置。",
        docs: "https://code.claude.com/docs/en/settings",
    },
    ClientDef {
        id: "claude-desktop", name: "Claude Desktop", vendor: "Anthropic", hue: 28, letter: "CD",
        icon: "claude-desktop.svg", icon_full: false, format: ConfigFormat::Json, binaries: &[],
        behavior: "single", protocols: &["anthropic"], writable: true, gateway: true,
        models: true, effort: false, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "写入 Claude Desktop 第三方配置（3P profile），与官方登录隔离；接入本网关支持任意模型与路由组（含 1M 上下文），删除配置可恢复官方登录，切换后需完全重启 Claude Desktop。",
        docs: "https://claude.ai/download",
    },
    ClientDef {
        id: "codex", name: "Codex", vendor: "OpenAI", hue: 160, letter: "CX",
        icon: "codex.png", icon_full: true, format: ConfigFormat::Toml, binaries: &["codex"],
        behavior: "single", protocols: &["responses"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: true,
        needs_restart: true, note: "CLI 与桌面版共用用户配置；每个模型写入独立能力目录，不覆盖 ChatGPT 登录凭证。",
        docs: "https://developers.openai.com/codex/config-reference/",
    },
    ClientDef {
        id: "opencode", name: "OpenCode", vendor: "OpenCode", hue: 300, letter: "OC",
        icon: "opencode.svg", icon_full: true, format: ConfigFormat::Jsonc, binaries: &["opencode"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: true,
        needs_restart: true, note: "适配 v1 provider 配置；提供商可并存，默认模型只在应用为默认时改变。v2 providers 格式暂不写入。",
        docs: "https://opencode.ai/docs/config/",
    },
    ClientDef {
        id: "workbuddy", name: "WorkBuddy", vendor: "Tencent", hue: 250, letter: "WB",
        icon: "workbuddy.svg", icon_full: true, format: ConfigFormat::Json, binaries: &["workbuddy", "codebuddy"],
        behavior: "models", protocols: &["openai_chat"], writable: true, gateway: true,
        models: true, effort: true, default_model: false, toggle: true, env_key: false,
        needs_restart: true, note: "模型加入客户端选择器；实际会话模型由 WorkBuddy 内选择。",
        docs: "https://www.workbuddy.ai/docs/workbuddy/From-Beginner-to-Expert-Guide/Function-Description/Model",
    },
    ClientDef {
        id: "zcode", name: "ZCode", vendor: "Z.ai", hue: 265, letter: "ZC",
        icon: "zcode.png", icon_full: true, format: ConfigFormat::Json, binaries: &["zcode"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic", "gemini"], writable: true, gateway: true,
        models: true, effort: false, default_model: false, toggle: true, env_key: false,
        needs_restart: true, note: "提供商及模型可并存；Gemini 协议需要 ZCode 4.2.0+，本页不把提供商排序当作会话默认模型。",
        docs: "https://zcode.ai/",
    },
    ClientDef {
        id: "cline", name: "Cline CLI", vendor: "Cline", hue: 130, letter: "CL",
        icon: "cline.png", icon_full: true, format: ConfigFormat::Json, binaries: &["cline"],
        behavior: "single", protocols: &["openai_chat"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "适配 providers.json v1；旧版扩展状态文件不在本页写入范围内。",
        docs: "https://docs.cline.bot/cline-cli/overview",
    },
    ClientDef {
        id: "gemini-cli", name: "Gemini CLI", vendor: "Google", hue: 220, letter: "GM",
        icon: "gemini-cli.svg", icon_full: true, format: ConfigFormat::JsonEnv, binaries: &["gemini"],
        behavior: "single", protocols: &["gemini"], writable: true, gateway: true,
        models: false, effort: false, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "支持接入本网关或管理 Gemini API 直连配置。",
        docs: "https://geminicli.com/docs/reference/configuration/",
    },
    ClientDef {
        id: "kimi-code", name: "Kimi Code", vendor: "Moonshot", hue: 30, letter: "KM",
        icon: "kimi-code.png", icon_full: true, format: ConfigFormat::Toml, binaries: &["kimi"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "按 models 与 providers 原生表管理；旧版与新版能力、协议字段分别处理。",
        docs: "https://www.kimi.com/code/docs/en/kimi-code-cli/configuration/providers.html",
    },
    ClientDef {
        id: "zed", name: "Zed", vendor: "Zed Industries", hue: 40, letter: "ZD",
        icon: "zed.png", icon_full: true, format: ConfigFormat::Jsonc, binaries: &["zed"],
        behavior: "providers", protocols: &["openai_chat", "responses"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "API Key 必须在 Zed 提供商设置中保存，或由环境变量提供；本页不会写入系统凭证。",
        docs: "https://zed.dev/docs/ai/use-api-access",
    },
    ClientDef {
        id: "crush", name: "Crush", vendor: "Charm", hue: 320, letter: "CR",
        icon: "crush.png", icon_full: true, format: ConfigFormat::Json, binaries: &["crush"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: false,
        needs_restart: true, note: "仅编辑原生 JSON 配置；存在优先级更高的 crushrc 时禁止写入。",
        docs: "https://github.com/charmbracelet/crush/tree/main/docs/config",
    },
    ClientDef {
        id: "dsh", name: "DeepSeek Harness", vendor: "DeepSeek", hue: 220, letter: "DS",
        icon: "dsh.svg", icon_full: true, format: ConfigFormat::Yaml, binaries: &["dsh"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic"], writable: true, gateway: true,
        models: true, effort: true, default_model: true, toggle: false, env_key: true,
        needs_restart: false, note: "旧版使用 settings.yaml；0.1.7 起使用所选运行方式的 cordis.patch.yml。密钥独立保存，写入校验不代表 DSH 已加载。",
        docs: "https://github.com/deepseek-ai/deepseek-harness",
    },
    ClientDef {
        id: "hermes", name: "Hermes Agent", vendor: "Nous Research", hue: 38, letter: "HM",
        icon: "hermes.svg", icon_full: true, format: ConfigFormat::Yaml, binaries: &["hermes"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic"], writable: true, gateway: true,
        models: true, effort: false, default_model: true, toggle: false, env_key: true,
        needs_restart: false, note: "管理 Hermes Agent 的 config.yaml（model 与 providers）及同目录 .env 密钥；支持多提供商并存与多 Profile 切换，保留 YAML 注释与其它设置。",
        docs: "https://github.com/NousResearch/hermes-agent",
    },
    ClientDef {
        id: "qoder", name: "Qoder CLI", vendor: "Alibaba", hue: 195, letter: "QD",
        icon: "qoder.png", icon_full: true, format: ConfigFormat::Json, binaries: &["qodercli", "qoderclicn"],
        behavior: "readonly", protocols: &[], writable: false, gateway: false,
        models: false, effort: false, default_model: false, toggle: false, env_key: false,
        needs_restart: true, note: "官方 BYOK 由 /model 向导和账号目录决定，当前仅检测与读取，不猜测写入格式。",
        docs: "https://docs.qoder.com/cli/custom-models",
    },
    ClientDef {
        id: "cursor-cli", name: "Cursor CLI", vendor: "Anysphere", hue: 210, letter: "CU",
        icon: "cursor-cli.png", icon_full: true, format: ConfigFormat::Json, binaries: &["cursor-agent", "agent"],
        behavior: "readonly", protocols: &[], writable: false, gateway: false,
        models: false, effort: false, default_model: false, toggle: false, env_key: false,
        needs_restart: true, note: "可读取原生模型选择；没有经过验证的任意网关基址字段，暂不开放写入。",
        docs: "https://cursor.com/docs/cli/reference/configuration",
    },
    ClientDef {
        id: "antigravity", name: "Antigravity", vendor: "Google", hue: 220, letter: "AG",
        icon: "antigravity.png", icon_full: false, format: ConfigFormat::Json, binaries: &["agy", "antigravity"],
        behavior: "readonly", protocols: &[], writable: false, gateway: false,
        models: false, effort: false, default_model: false, toggle: false, env_key: false,
        needs_restart: true, note: "使用 Google 官方账号与内置模型，不提供自定义网关地址；当前支持检测桌面端与 CLI 安装状态，并管理用户级提示词、Skill 与 MCP。",
        docs: "https://antigravity.google/docs/getting-started",
    },
    ClientDef {
        id: "vscode-copilot", name: "VS Code Copilot", vendor: "GitHub", hue: 205, letter: "VC",
        icon: "vscode-copilot.svg", icon_full: true, format: ConfigFormat::Jsonc, binaries: &["code", "code-insiders"],
        behavior: "providers", protocols: &["openai_chat", "responses", "anthropic"], writable: true, gateway: true,
        models: true, effort: true, default_model: false, toggle: false, env_key: false,
        needs_restart: true, note: "写入 VS Code 聊天自定义接口配置（chatLanguageModels.json），保留原有 Copilot 会员与其它提供商设置；实际对话模型在 VS Code 聊天选择器中切换。",
        docs: "https://code.visualstudio.com/docs/copilot/customization/language-models",
    },
];

pub fn find(id: &str) -> Option<&'static ClientDef> {
    CLIENTS.iter().find(|def| def.id == id)
}
