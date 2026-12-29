//! 「Agent2API插件制作」内置本地 Agent Skill 包。
//!
//! 纯规范与模板型 Skill：直接写入目标客户端的 skills 目录（`<root>/agent2api-plugin-builder/`），
//! 无需网关 API Key、无需外部运行时脚本，也不暴露任何运行时 HTTP/MCP 端点。

use serde_json::json;

use super::skill_package::SkillFile;

pub const PLUGIN_BUILDER_SERVICE_ID: &str = "plugin-builder";
pub const PLUGIN_BUILDER_SKILL_NAME: &str = "agent2api-plugin-builder";
pub const PLUGIN_BUILDER_SKILL_VERSION: &str = "1.0.16";
pub const PLUGIN_BUILDER_DOCS_URL: &str = "https://agent2api.dev/plugin-docs";

const SKILL_MD: &str = include_str!("plugin_builder_assets/SKILL.md");
const PROVIDER_REF_MD: &str = include_str!("plugin_builder_assets/provider-plugin.md");
const TASK_REF_MD: &str = include_str!("plugin_builder_assets/task-plugin.md");
const COLLECTOR_REF_MD: &str = include_str!("plugin_builder_assets/collector-plugin.md");

pub const PLUGIN_BUILDER_SKILL_FILES: [&str; 5] = [
    "SKILL.md",
    "skill.json",
    "references/provider-plugin.md",
    "references/task-plugin.md",
    "references/collector-plugin.md",
];

pub fn skill_markdown() -> &'static str {
    SKILL_MD
}

pub fn build_plugin_builder_skill_files() -> Vec<SkillFile> {
    let skill_json = json!({
        "name": PLUGIN_BUILDER_SKILL_NAME,
        "version": PLUGIN_BUILDER_SKILL_VERSION,
        "format": "agent-skill",
        "standalone": true,
        "requires_api_key": false,
        "docs_url": PLUGIN_BUILDER_DOCS_URL,
        "files": PLUGIN_BUILDER_SKILL_FILES,
    });
    vec![
        SkillFile {
            path: "SKILL.md",
            content: SKILL_MD.to_string(),
        },
        SkillFile {
            path: "skill.json",
            content: format!(
                "{}\n",
                serde_json::to_string_pretty(&skill_json).unwrap_or_default()
            ),
        },
        SkillFile {
            path: "references/provider-plugin.md",
            content: PROVIDER_REF_MD.to_string(),
        },
        SkillFile {
            path: "references/task-plugin.md",
            content: TASK_REF_MD.to_string(),
        },
        SkillFile {
            path: "references/collector-plugin.md",
            content: COLLECTOR_REF_MD.to_string(),
        },
    ]
}

#[cfg(test)]
mod tests {
    use super::*;

    fn extract_frontmatter(markdown: &str) -> String {
        let mut lines = markdown.lines();
        assert_eq!(lines.next().map(str::trim), Some("---"));
        let mut yaml_lines = Vec::new();
        let mut closed = false;
        for line in lines {
            if line.trim() == "---" {
                closed = true;
                break;
            }
            yaml_lines.push(line);
        }
        assert!(closed, "SKILL.md frontmatter must be closed with ---");
        yaml_lines.join("\n")
    }

    #[test]
    fn builds_complete_standalone_skill_pack() {
        let files = build_plugin_builder_skill_files();
        assert_eq!(files.len(), PLUGIN_BUILDER_SKILL_FILES.len());
        let paths: Vec<&str> = files.iter().map(|f| f.path).collect();
        assert_eq!(paths, PLUGIN_BUILDER_SKILL_FILES);
        assert!(files[0].content.contains("name: agent2api-plugin-builder"));
        assert!(files[1].content.contains("\"standalone\": true"));
        assert!(files[2].content.contains("wasm32-unknown-unknown"));
        assert!(files[3].content.contains("@agent2api-task-plugin"));
        assert!(files[4].content.contains("local_collector"));
    }

    #[test]
    fn builtin_skills_have_valid_yaml_frontmatter() {
        let plugin_builder_yaml = extract_frontmatter(skill_markdown());
        let doc: serde_yaml::Value = serde_yaml::from_str(&plugin_builder_yaml)
            .expect("agent2api-plugin-builder SKILL.md frontmatter must be valid YAML");
        assert_eq!(doc["name"].as_str(), Some(PLUGIN_BUILDER_SKILL_NAME));
        let desc = doc["description"]
            .as_str()
            .expect("description must be a YAML string");
        assert!(desc.contains("plugin types: Provider Plugins"));
        assert_eq!(doc["metadata"]["author"].as_str(), Some("Agent2API"));
        assert_eq!(
            doc["metadata"]["version"].as_str(),
            Some(PLUGIN_BUILDER_SKILL_VERSION)
        );

        let web_search_files =
            super::super::skill_package::build_skill_files("http://127.0.0.1:3065", "node");
        let web_search_yaml = extract_frontmatter(&web_search_files[0].content);
        let web_search_doc: serde_yaml::Value = serde_yaml::from_str(&web_search_yaml)
            .expect("web-search SKILL.md frontmatter must be valid YAML");
        assert!(web_search_doc["name"].as_str().is_some_and(|v| !v.is_empty()));
        assert!(web_search_doc["description"]
            .as_str()
            .is_some_and(|v| !v.is_empty()));
    }
}
