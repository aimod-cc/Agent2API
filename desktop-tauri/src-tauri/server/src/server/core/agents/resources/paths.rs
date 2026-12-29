use std::path::PathBuf;
use super::super::{paths, ClientDef, ConfigFormat};

pub struct ResourcePaths {
    pub prompt: Option<PathBuf>,
    pub skills: Vec<PathBuf>,
    pub mcp: Option<(PathBuf, ConfigFormat, Vec<&'static str>)>,
    pub note: &'static str,
}

fn dir(env: &str, fallback: PathBuf) -> PathBuf {
    std::env::var_os(env).filter(|value| !value.is_empty()).map(PathBuf::from).unwrap_or(fallback)
}

pub fn for_client(def: &ClientDef) -> ResourcePaths {
    let detection = paths::detect(def);
    for_detection(def, &detection)
}

pub fn for_detection(def: &ClientDef, detection: &paths::Detection) -> ResourcePaths {
    let home = paths::home();
    let config = detection.path.clone();
    let parent = config.parent().map(PathBuf::from).unwrap_or_else(|| home.clone());
    let json_mcp = |path, keys| Some((path, ConfigFormat::Json, keys));
    match def.id {
        "claude-code" => {
            let root = dir("CLAUDE_CONFIG_DIR", home.join(".claude"));
            let mcp = std::env::var_os("CLAUDE_CONFIG_DIR").filter(|value| !value.is_empty())
                .map(|value| PathBuf::from(value).join(".claude.json")).unwrap_or_else(|| home.join(".claude.json"));
            ResourcePaths { prompt: Some(root.join("CLAUDE.md")), skills: vec![root.join("skills")], mcp: json_mcp(mcp, vec!["mcpServers"]),
                note: "管理用户级 CLAUDE.md、Skill 与 MCP；项目级和托管设置仍可覆盖它们。" }
        }
        "claude-desktop" => {
            let mcp_path = super::super::claude_desktop_paths::active_mcp_config_path(&config);
            let skills_root = dir("CLAUDE_CONFIG_DIR", home.join(".claude")).join("skills");
            ResourcePaths {
                prompt: None,
                skills: vec![skills_root],
                mcp: json_mcp(mcp_path, vec!["mcpServers"]),
                note: "MCP 写入当前生效模式对应的 claude_desktop_config.json（3P 模式写入 Claude-3p，官方模式写入 Claude），仅支持 stdio 命令（远程 HTTP 服务自动经本地 Node 桥接）；本地 Skill 与 Claude Code 共用 ~/.claude/skills。",
            }
        }
        "codex" => ResourcePaths { prompt: Some(parent.join("AGENTS.md")), skills: vec![home.join(".agents/skills"), parent.join("skills")],
            mcp: Some((config, ConfigFormat::Toml, vec!["mcp_servers"])), note: "Skill 同时列出共享 .agents/skills 与旧 .codex/skills；MCP 保留 TOML 注释与其它设置。" },
        "gemini-cli" => ResourcePaths { prompt: Some(parent.join("GEMINI.md")), skills: vec![parent.join("skills")], mcp: json_mcp(config, vec!["mcpServers"]),
            note: "管理用户级 GEMINI.md、Skill 与 settings.json 中的 MCP；HTTP 服务使用 httpUrl 字段。" },
        "opencode" => ResourcePaths { prompt: Some(parent.join("AGENTS.md")), skills: vec![parent.join("skills")], mcp: Some((config, ConfigFormat::Jsonc, vec!["mcp"])),
            note: "按 OpenCode v1 原生格式管理：本地 MCP 的 command 是数组，远程类型为 remote。" },
        "zcode" => {
            let root = dir("ZCODE_HOME", home.join(".zcode"));
            ResourcePaths { prompt: Some(root.join("AGENTS.md")), skills: vec![root.join("skills")], mcp: json_mcp(root.join("cli/config.json"), vec!["mcp", "servers"]),
                note: "管理 ZCode 用户提示词与 Skill；MCP 写入 CLI 配置，不改模型提供商配置。" }
        }
        "workbuddy" => {
            let root = dir("WORKBUDDY_CONFIG_DIR", dir("CODEBUDDY_CONFIG_DIR", if parent.ends_with(".workbuddy") { parent } else { home.join(".codebuddy") }));
            let mcp = [root.join("mcp.json"), root.join(".mcp.json")].into_iter().find(|path| path.is_file()).unwrap_or_else(|| root.join("mcp.json"));
            ResourcePaths { prompt: Some(root.join("CODEBUDDY.md")), skills: vec![root.join("skills")], mcp: json_mcp(mcp, vec!["mcpServers"]),
                note: "按 CodeBuddy 引擎的用户目录管理；项目规则不会被覆盖。" }
        }
        "cursor-cli" => ResourcePaths { prompt: None, skills: vec![home.join(".cursor/skills")], mcp: json_mcp(home.join(".cursor/mcp.json"), vec!["mcpServers"]),
            note: "支持用户级 Skill 与 MCP；Cursor 的全局规则未确认可安全修改的文件格式，暂不开放提示词写入。" },
        "dsh" => {
            let dsh_home = super::super::dsh_paths::home_for(&config);
            let mcp = (!detection.unsupported)
                .then(|| detection.resource_path.clone())
                .flatten()
                .map(|path| (path, ConfigFormat::Yaml, Vec::new()));
            ResourcePaths { prompt: None, skills: vec![dsh_home.join("skills"), dir("DSH_AGENTS_HOME", home.join(".agents")).join("skills")],
                mcp,
                note: "DSH 的 Skill 使用共享用户目录；MCP 写入所选运行方式的插件配置，保留其他内容。多套配置请先在 Agent 页选择目标。" }
        }
        "hermes" => ResourcePaths {
            prompt: Some(parent.join("SOUL.md")),
            skills: vec![parent.join("skills")],
            mcp: Some((config, ConfigFormat::Yaml, vec!["mcp_servers"])),
            note: "按当前所选 Hermes Profile 目录管理 SOUL.md、skills 与 config.yaml 中的 mcp_servers，保留 YAML 注释与其它设置。",
        },
        "kimi-code" => ResourcePaths { prompt: None, skills: vec![home.join(".kimi/skills"), home.join(".config/agents/skills")],
            mcp: json_mcp(dir("KIMI_SHARE_DIR", home.join(".kimi")).join("mcp.json"), vec!["mcpServers"]),
            note: "支持 Kimi 用户级 Skill 与 MCP；Skill 路径独立于 KIMI_SHARE_DIR，项目 AGENTS.md 不在此页修改。" },
        "cline" => {
            let cline_dir = dir("CLINE_DIR", home.join(".cline"));
            let mcp_path = std::env::var_os("CLINE_MCP_SETTINGS_PATH")
                .filter(|value| !value.is_empty())
                .map(PathBuf::from)
                .unwrap_or_else(|| parent.join("cline_mcp_settings.json"));
            ResourcePaths {
                prompt: None,
                skills: vec![cline_dir.join("skills"), home.join(".agents/skills")],
                mcp: json_mcp(mcp_path, vec!["mcpServers"]),
                note: "支持 Cline CLI 用户级 Skill（~/.cline/skills 与 ~/.agents/skills）与 cline_mcp_settings.json 中的 MCP；远程 HTTP 服务使用 streamableHttp 类型。",
            }
        }
        "zed" => ResourcePaths {
            prompt: None,
            skills: vec![home.join(".agents/skills")],
            mcp: Some((config, ConfigFormat::Jsonc, vec!["context_servers"])),
            note: "支持 Zed 全局 Skill（~/.agents/skills）与 settings.json 中的 context_servers（MCP），保留 JSONC 注释与其它编辑器设置。",
        },
        "crush" => {
            let skills_root = dir("CRUSH_SKILLS_DIR", parent.join("skills"));
            let mcp = (!detection.unsupported).then(|| (config, ConfigFormat::Json, vec!["mcp"]));
            ResourcePaths {
                prompt: None,
                skills: vec![skills_root, home.join(".agents/skills")],
                mcp,
                note: "支持 Crush 用户级 Skill 与 crush.json 中的 mcp 配置；若同目录存在优先级更高的 crushrc，将禁止写入 JSON MCP 配置。",
            }
        }
        "qoder" => ResourcePaths {
            prompt: None,
            skills: vec![parent.join("skills")],
            mcp: json_mcp(config, vec!["mcpServers"]),
            note: "支持 Qoder CLI 用户级 Skill 与 settings.json 中的 mcpServers（兼容国际版 .qoder 与国内版 .qoder-cn 目录）。",
        },
        "vscode-copilot" => ResourcePaths {
            prompt: None,
            skills: vec![home.join(".copilot").join("skills"), home.join(".agents").join("skills")],
            mcp: Some((parent.join("mcp.json"), ConfigFormat::Jsonc, vec!["servers"])),
            note: "支持 VS Code Copilot 用户级 Skill（~/.copilot/skills 与 ~/.agents/skills）与用户级 mcp.json；自定义指令为多文件目录，暂不在此页修改。",
        },
        "antigravity" => {
            let gemini = home.join(".gemini");
            let config_dir = gemini.join("config");
            let legacy_dir = gemini.join("antigravity");
            let ide_dir = gemini.join("antigravity-ide");
            let config_mcp = config_dir.join("mcp_config.json");
            let legacy_mcp = legacy_dir.join("mcp_config.json");
            let ide_mcp = ide_dir.join("mcp_config.json");
            let mcp_path = if !detection.override_path.is_empty()
                && config.file_name().is_some_and(|name| name == "mcp_config.json")
            {
                config.clone()
            } else if config_mcp.is_file() || config_dir.is_dir() {
                config_mcp
            } else if legacy_mcp.is_file() || legacy_dir.is_dir() {
                legacy_mcp
            } else if ide_mcp.is_file() || ide_dir.is_dir() {
                ide_mcp
            } else {
                config_mcp
            };
            let prompt = if config_dir.join("GEMINI.md").is_file() {
                config_dir.join("GEMINI.md")
            } else {
                gemini.join("GEMINI.md")
            };
            let skills = if !config_dir.is_dir() && legacy_dir.is_dir() {
                vec![legacy_dir.join("skills"), config_dir.join("skills")]
            } else {
                vec![config_dir.join("skills"), legacy_dir.join("skills")]
            };
            ResourcePaths {
                prompt: Some(prompt),
                skills,
                mcp: json_mcp(mcp_path, vec!["mcpServers"]),
                note: "管理 Antigravity 用户级全局规则（GEMINI.md）、Skill 与 mcp_config.json 中的 MCP；桌面端与 CLI 共用配置，工作区 .agents/ 规则优先级更高。",
            }
        }
        _ => ResourcePaths { prompt: None, skills: Vec::new(), mcp: None,
            note: "这个客户端的用户级资源路径与写入格式尚未完成核实，暂不修改；模型配置仍可正常管理。" },
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::agents::registry;

    #[test]
    fn every_registered_agent_has_skills_and_mcp_mapping() {
        for def in registry::CLIENTS {
            let detection = paths::Detection {
                path: PathBuf::from(match def.id {
                    "claude-desktop" => "/tmp/Claude/claude_desktop_config.json",
                    "cline" => "/tmp/.cline/data/settings/providers.json",
                    "zed" => "/tmp/zed/settings.json",
                    "crush" => "/tmp/crush/crush.json",
                    "qoder" => "/tmp/.qoder/settings.json",
                    "dsh" => "/tmp/.dsh/cordis.patch.yml",
                    "hermes" => "/tmp/.hermes/config.yaml",
                    _ => "/tmp/agent/config.json",
                }),
                override_path: String::new(),
                install_dir_override: String::new(),
                detected: true,
                evidence: Vec::new(),
                version: String::new(),
                unsupported: false,
                note: None,
                config_targets: Vec::new(),
                resource_path: (def.id == "dsh").then(|| PathBuf::from("/tmp/.dsh/cordis.patch.yml")),
            };
            let res = for_detection(def, &detection);
            assert!(!res.skills.is_empty(), "client {} missing skills root", def.id);
            assert!(res.mcp.is_some(), "client {} missing mcp config path", def.id);
        }
    }
}
