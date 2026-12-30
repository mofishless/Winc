//! 显示策略不改变 ACP 标识或取值。排序后的下标仅用于绘制。
use crate::acp::{Choice, ConfigOption};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ConfigSemantic {
    Model,
    Effort,
    ContextSize,
    PermissionMode,
    Approval,
    Other,
}

fn key(s: &str) -> String {
    s.chars()
        .filter(char::is_ascii_alphanumeric)
        .map(|c| c.to_ascii_lowercase())
        .collect()
}

impl ConfigOption {
    pub(crate) fn semantic(&self) -> ConfigSemantic {
        use ConfigSemantic::*;
        for name in [
            self.category.as_deref().unwrap_or_default(),
            &self.id,
            &self.name,
        ] {
            return match key(name).as_str() {
                "model" => Model,
                "effort" | "reasoning" | "reasoningeffort" | "thoughtlevel" => Effort,
                "contextsize" | "contextwindow" => ContextSize,
                "mode" | "permissions" | "permissionmode" | "sandbox" => PermissionMode,
                "approval" | "approvalpolicy" | "skipapproval" | "approvals" => Approval,
                _ => continue,
            };
        }
        Other
    }
}

pub(crate) struct AgentUiProfile<'a>(pub &'a str);
pub(crate) struct Mode {
    pub name: String,
    pub icon: &'static str,
    pub danger: bool,
    pub detail: String,
    pub order: u8,
}

impl AgentUiProfile<'_> {
    pub fn mode(&self, choice: &Choice, zh: bool) -> Mode {
        let raw = key(&choice.value);
        let label = key(&choice.name);
        let tr = |a: &'static str, b: &'static str| if zh { a } else { b };
        let known = |value: &str| match (self.0, value) {
            ("claude", "default") => Some((
                0,
                "winc:lock",
                "默认",
                "Default",
                "修改前询问",
                "Ask before changes",
            )),
            ("claude", "acceptedits") => Some((
                1,
                "winc:edit",
                "接受编辑",
                "Accept edits",
                "自动批准文件编辑",
                "Approve file edits automatically",
            )),
            ("claude", "plan") | ("opencode", "plan") => Some((
                2,
                "winc:list",
                "计划",
                "Plan",
                "先探索并制定计划",
                "Explore and plan changes",
            )),
            ("claude", "auto") => Some((
                3,
                "winc:generate",
                "自动",
                "Auto",
                "由 Claude 决定是否批准",
                "Claude handles permissions",
            )),
            ("claude", "bypasspermissions") => Some((
                4,
                "winc:warning",
                "🔓 绕过权限",
                "🔓 Bypass permissions",
                "高风险，允许所有操作",
                "High risk. Allows all actions",
            )),
            ("codex", "readonly") => Some((
                0,
                "winc:lock",
                "只读",
                "Read-only",
                "编辑和联网前询问",
                "Ask before edits and network access",
            )),
            ("codex", "ask") => Some((
                1,
                "winc:lock",
                "询问",
                "Ask",
                "操作前请求批准",
                "Ask before actions",
            )),
            ("codex", "workspacewrite" | "workspaceaccess") => Some((
                2,
                "winc:edit",
                "工作区访问",
                "Workspace access",
                "工作区外写入或联网前询问",
                "Ask before external writes or network access",
            )),
            ("codex", "autoreview") => Some((
                3,
                "winc:generate",
                "自动审查",
                "Auto review",
                "沿用工作区访问边界，由审查智能体处理越界请求",
                "Keeps Workspace access boundaries. A reviewer agent handles requests beyond them.",
            )),
            ("codex", "agentfullaccess" | "fullaccess") => Some((
                4,
                "winc:warning",
                "完全访问",
                "Full access",
                "高风险，可访问所有文件和网络",
                "High risk. Unrestricted file and network access",
            )),
            ("opencode", "build") => Some((
                0,
                "winc:build",
                "构建",
                "Build",
                "按配置的权限调用工具",
                "Run tools under configured permissions",
            )),
            _ => None,
        };
        let (order, icon, name, hint) =
            if let Some((n, i, z, e, hz, he)) = known(&raw).or_else(|| known(&label)) {
                (n, i, tr(z, e), tr(hz, he))
            } else {
                (
                    255,
                    "winc:lock",
                    if choice.name.is_empty() {
                        choice.value.as_str()
                    } else {
                        choice.name.as_str()
                    },
                    "",
                )
            };
        let mut detail = choice.description.clone().unwrap_or_default();
        if !hint.is_empty() && (zh || order == 4 || name == "Auto review" || detail.is_empty()) {
            detail = format!("{hint} {detail}").trim().to_owned();
        }
        Mode {
            name: name.into(),
            icon,
            danger: order == 4,
            detail,
            order,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::acp;
    use winc_config::Json;
    #[test]
    fn captured_handshakes() {
        for (id, fixture, n) in [
            ("claude", include_str!("../tests/fixtures/claude.json"), 5),
            ("codex", include_str!("../tests/fixtures/codex.json"), 4),
            (
                "opencode",
                include_str!("../tests/fixtures/opencode.json"),
                2,
            ),
        ] {
            let data = Json::parse(fixture).unwrap();
            let caps = acp::negotiated(data.get("initialize").unwrap())
                .unwrap()
                .capabilities;
            assert!(caps.steering && caps.images && caps.fork);
            assert!(!caps.usage && !caps.rollback && !caps.background_tasks);
            assert_eq!(caps, acp::Capabilities::decode(&caps.save()));
            let (_, options) = acp::session(data.get("new").unwrap()).unwrap();
            for role in [ConfigSemantic::Model, ConfigSemantic::Effort] {
                assert!(options.iter().any(|o| o.semantic() == role));
            }
            assert!(
                !options
                    .iter()
                    .any(|o| o.semantic() == ConfigSemantic::Approval)
            );
            let modes = options
                .iter()
                .find(|o| o.semantic() == ConfigSemantic::PermissionMode)
                .unwrap();
            let rows: Vec<_> = modes
                .values
                .iter()
                .map(|v| AgentUiProfile(id).mode(v, false))
                .collect();
            assert_eq!(rows.len(), n);
            assert!(rows.windows(2).all(|w| w[0].order < w[1].order));
            assert_eq!(rows.last().unwrap().danger, id != "opencode");
            if id == "codex" {
                assert!(rows[2].detail.contains("reviewer agent"));
            }
            assert_eq!(
                AgentUiProfile("unknown").mode(&modes.values[0], false).name,
                modes.values[0].name
            );
        }
    }
}
