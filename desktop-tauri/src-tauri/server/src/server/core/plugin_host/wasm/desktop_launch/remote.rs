//! 远端桌面端本机切号的服务端协作入口：
//! 云端仅负责读取受管账号并调用已安装的 WASM 插件生成 `CredentialPlan`，
//! 绝不在云端触碰任何桌面客户端文件；本机校验、备份、写入与进程重载均由调用方的 Windows 桌面壳执行。

use std::collections::BTreeMap;

use serde_json::{json, Value};

use super::{
    binding::{Binding, Call},
    declaration::{self, CredentialPlan},
    Secret,
};
use crate::server::core::account_store::AccountStore;

fn valid_id(value: &str) -> bool {
    declaration::identifier(value)
}

fn valid_account(value: &str) -> bool {
    declaration::text(value, 512)
}

/// 返回插件对指定客户端的完整声明与包摘要（不含账号凭据）。
pub async fn spec(provider: &str, client: &str) -> Result<Value, String> {
    if !valid_id(provider) || !valid_id(client) {
        return Err("本机启动选择无效".into());
    }
    let (client_decl, package) = Binding::remote_declaration(provider, client)?;
    Ok(json!({
        "client": client_decl,
        "package": package,
    }))
}

/// 校验远端账号的本机切号资格，并返回客户端声明与包摘要。
pub async fn check(
    store: AccountStore,
    provider: &str,
    account: &str,
    client: &str,
) -> Result<Value, String> {
    if !valid_id(provider) || !valid_id(client) || !valid_account(account) {
        return Err("本机启动选择无效".into());
    }
    let binding = Binding::remote_capture(&store, provider, account, client)?;
    let check = binding
        .invoke(Call::new_remote_check(&binding), declaration::CHECK)
        .await?;
    binding.current()?;
    if check.as_object().is_none_or(|fields| fields.len() != 2)
        || !check["available"].is_boolean()
        || check["reason"]
            .as_str()
            .is_none_or(|reason| reason.len() > 2048)
    {
        return Err("插件返回的本机启动资格格式无效".into());
    }
    let origin = binding.origin()?;
    origin.check(origin.initial())?;
    let available = check["available"] == true;
    let warnings = if available {
        super::super::antigravity_acp::check_launch_warnings(
            &binding.provider,
            &binding.client.id,
            &binding.account,
            &origin.initial()["secret"],
            origin.initial_proxy(),
        )
        .await
    } else {
        Vec::new()
    };
    let reason = if available {
        String::new()
    } else {
        binding.failure(
            check["reason"]
                .as_str()
                .filter(|value| !value.is_empty())
                .unwrap_or("该账号没有可切换的完整凭证")
                .to_string(),
        )
    };
    Ok(json!({
        "available": available,
        "reason": reason,
        "warnings": warnings,
        "client": binding.client,
        "package": binding.package,
    }))
}

/// 由云端插件根据账号凭证与本机既有字段快照生成切换方案；
/// 若插件需要刷新临期令牌，刷新结果直接写回云端数据库，且不向网络返回原始账号 `expect`。
pub async fn prepare(
    store: AccountStore,
    provider: &str,
    account: &str,
    client: &str,
    existing: BTreeMap<String, Value>,
) -> Result<Value, String> {
    if !valid_id(provider) || !valid_id(client) || !valid_account(account) {
        return Err("本机启动选择无效".into());
    }
    let binding = Binding::remote_capture(&store, provider, account, client)?;
    let declared_ids: std::collections::HashSet<&str> = binding
        .client
        .resources
        .iter()
        .map(|resource| resource.id.as_str())
        .collect();
    if existing.len() > 16
        || existing
            .keys()
            .any(|key| !declared_ids.contains(key.as_str()))
    {
        return Err("客户端现有资源快照包含未声明的键".into());
    }
    let mut preloaded = BTreeMap::new();
    for resource in &binding.client.resources {
        let value = existing
            .get(&resource.id)
            .cloned()
            .unwrap_or(Value::Null);
        preloaded.insert(resource.id.clone(), Secret(value));
    }
    let origin = binding.origin()?;
    origin.check(origin.initial())?;

    let call = Call::new_remote_prepare(&binding, preloaded);
    let result = Secret(binding.invoke(call, declaration::PREPARE).await?);
    let plan: CredentialPlan =
        serde_json::from_value(result.0.clone()).map_err(|_| "插件本机凭证准备格式无效")?;
    if plan.version != 1 || plan.client != binding.client.id {
        return Err("插件准备了另一客户端的凭证，未返回".into());
    }
    binding.current()?;
    let _accepted = binding.origin()?.accept(&plan.expect)?;
    // 响应中仅包含客户端写入所需的 changes，不回传原始云端账号密文 expect
    let wire_plan = json!({
        "version": plan.version,
        "client": plan.client,
        "expect": Value::Null,
        "changes": plan.changes,
    });
    Ok(json!({
        "plan": wire_plan,
        "package": binding.package,
    }))
}
