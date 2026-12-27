//! 远端本机切号的后台执行器：向云端拉取 `CredentialPlan` 后，在本机执行
//! 原子加密备份、热切/关闭重启、凭证写入、重试启动与一键回滚。

use std::collections::{BTreeMap, HashMap};
use std::sync::{Arc, Mutex, OnceLock};

use futures::FutureExt;
use serde_json::{json, Value};
use tokio::sync::{Mutex as AsyncMutex, OwnedMutexGuard};

use agent2api_server::server::core::plugin_host::desktop_launch_local as local;

use super::{find, RemoteOperation};
use crate::remote::{store, transport};

fn operation_lock(id: &str) -> Arc<AsyncMutex<()>> {
    static LOCKS: OnceLock<Mutex<HashMap<String, Arc<AsyncMutex<()>>>>> = OnceLock::new();
    let mut locks = LOCKS
        .get_or_init(|| Mutex::new(HashMap::new()))
        .lock()
        .unwrap_or_else(|error| error.into_inner());
    locks.retain(|_, lock| Arc::strong_count(lock) > 1);
    locks.entry(id.into()).or_default().clone()
}

pub(super) async fn run(op: Arc<RemoteOperation>) {
    let result = std::panic::AssertUnwindSafe(execute(op.clone()))
        .catch_unwind()
        .await;
    match result {
        Ok(Ok(())) => {}
        Ok(Err(error)) => {
            let phase = op
                .state
                .lock()
                .map(|state| {
                    if state.started {
                        if op.hot_switch
                            || op.client.switch_only
                            || op.mode == local::LaunchMode::SwitchOnly
                        {
                            "switched"
                        } else {
                            "started"
                        }
                    } else if state.committed {
                        "committed"
                    } else if op.cancel.is_cancelled() {
                        "canceled"
                    } else {
                        "failed"
                    }
                })
                .unwrap_or("recovery_required");
            op.finish(phase, error, true);
        }
        Err(_) => op.finish(
            "recovery_required",
            "本机启动执行中断，请检查备份状态后恢复原凭证",
            true,
        ),
    }
}

async fn execute(op: Arc<RemoteOperation>) -> Result<(), String> {
    if op.mode == local::LaunchMode::RestartOnly {
        let runner = op.clone();
        return tokio::task::spawn_blocking(move || restart_only(runner))
            .await
            .map_err(|_| "客户端启动结果未确认")?;
    }
    if op.mode == local::LaunchMode::IsolatedInstance {
        return execute_isolated(op).await;
    }
    op.check()?;
    if op.mode != local::LaunchMode::SwitchOnly {
        let proxy_check = op.clone();
        tokio::task::spawn_blocking(move || proxy_check.check_proxy())
            .await
            .map_err(|_| "本机代理检查中断")??;
    }

    // 1. 先在本机采集各声明资源的原始快照与暴露给插件的既有字段视图
    let targets = op.targets.clone();
    let (observed_raw, existing_exposed) = tokio::task::spawn_blocking(move || {
        let mut raw = BTreeMap::new();
        let mut exposed = BTreeMap::new();
        for (id, target) in targets.iter() {
            let snap = local::Secret(target.snapshot()?);
            let view = target.exposed(&snap.0);
            raw.insert(id.clone(), snap);
            exposed.insert(id.clone(), view);
        }
        Ok::<_, String>((raw, exposed))
    })
    .await
    .map_err(|_| "本机凭证快照读取中断")??;

    op.check()?;

    // 2. 向云端请求对应插件生成 CredentialPlan（如令牌临期，云端自动续期并落盘到云端数据库）
    let existing_json = Value::Object(
        existing_exposed
            .into_iter()
            .collect::<serde_json::Map<String, Value>>(),
    );
    let response = local::Secret(
        transport::desktop_launch_call(
            &op.connection,
            "/api/plugins/desktop-launch/remote-prepare",
            &json!({
                "provider": op.provider,
                "account": op.account,
                "client": op.client.id,
                "existing": existing_json,
            }),
            120,
        )
        .await?,
    );
    if response.0["package"] != op.package {
        return Err("远端插件版本已变化，请重新发起切换".into());
    }
    let plan: local::CredentialPlan = serde_json::from_value(response.0["plan"].clone())
        .map_err(|_| "插件本机凭证准备格式无效")?;
    if plan.version != 1 || plan.client != op.client.id {
        return Err("插件准备了另一客户端的凭证，未写入".into());
    }
    op.check()?;

    // 3. 在阻塞线程池里持锁执行：校验未漂移 → 写加密备份 → 热切或关闭后写入并启动
    let runner = op.clone();
    tokio::task::spawn_blocking(move || commit(runner, plan, observed_raw))
        .await
        .map_err(|_| "本机切换结果未确认，请检查备份状态")?
}

fn restart_only(op: Arc<RemoteOperation>) -> Result<(), String> {
    let _lock = local::client_lock(&op.executable, &op.targets)?;
    op.check()?;
    op.check_proxy()?;
    let running = local::running(&op.executable, false)?;
    if running && !op.initial_running {
        return Err("客户端在准备后已启动，请重新确认".into());
    }
    if running && !op.restart {
        return Err("客户端在准备后已启动，请重新确认重启".into());
    }
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.client_running = running;
        state.phase = if running { "closing" } else { "starting" };
    }
    if running {
        local::close(&op.executable, false)?;
        op.state
            .lock()
            .map_err(|_| "本机启动状态不可用")?
            .client_running = false;
        op.check()?;
        if local::running(&op.executable, false)? {
            return Err("客户端尚未完全关闭，未重启客户端".into());
        }
    }
    op.check()?;
    op.check_proxy()?;
    op.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "starting";
    local::start(&op.executable, op.proxy.resolved.as_ref(), &op.launch_args)?;
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.started = true;
        state.client_running = true;
    }
    let message = match (running, op.proxy.resolved.is_some()) {
        (true, true) => "已使用本机代理重启客户端",
        (true, false) => "客户端已重启",
        (false, true) => "客户端已使用本机代理启动",
        (false, false) => "客户端已启动",
    };
    op.finish("started", message, false);
    Ok(())
}

async fn execute_isolated(op: Arc<RemoteOperation>) -> Result<(), String> {
    op.check()?;
    {
        let proxy_check = op.clone();
        tokio::task::spawn_blocking(move || proxy_check.check_proxy())
            .await
            .map_err(|_| "本机代理检查中断")??;
    }
    // 独立窗口不读取也不修改本机主窗口凭据，直接向远端请求插件生成最新凭证方案即可，无需更新远端服务端。
    let response = local::Secret(
        transport::desktop_launch_call(
            &op.connection,
            "/api/plugins/desktop-launch/remote-prepare",
            &json!({
                "provider": op.provider,
                "account": op.account,
                "client": op.client.id,
                "existing": {},
            }),
            120,
        )
        .await?,
    );
    if response.0["package"] != op.package {
        return Err("远端插件版本已变化，请重新发起切换".into());
    }
    let plan: local::CredentialPlan = serde_json::from_value(response.0["plan"].clone())
        .map_err(|_| "插件本机凭证准备格式无效")?;
    if plan.version != 1 || plan.client != op.client.id {
        return Err("插件准备了另一客户端的凭证，未写入".into());
    }
    op.check()?;
    let runner = op.clone();
    tokio::task::spawn_blocking(move || commit_isolated(runner, plan))
        .await
        .map_err(|_| "独立窗口启动结果未确认")?
}

fn commit_isolated(op: Arc<RemoteOperation>, plan: local::CredentialPlan) -> Result<(), String> {
    let profile = op.isolated.clone().ok_or("缺少独立窗口隔离配置")?;
    let _lock = local::isolated_lock(&profile.root)?;
    op.check()?;
    op.check_proxy()?;
    let running = local::running_isolated(&op.executable, &profile.user_data_dir)?;
    if running && !op.initial_running {
        return Err("该账号的独立窗口在准备后已启动，请重新确认".into());
    }
    if running && !op.restart {
        return Err("该账号的独立窗口在准备后已启动，请重新确认重启".into());
    }
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.client_running = running;
        state.phase = if running { "closing" } else { "writing" };
    }
    if running {
        local::close_isolated(&op.executable, &profile.user_data_dir)?;
        op.state
            .lock()
            .map_err(|_| "本机启动状态不可用")?
            .client_running = false;
        op.check()?;
        if local::running_isolated(&op.executable, &profile.user_data_dir)? {
            return Err("该账号的独立窗口尚未完全关闭，未写入凭证".into());
        }
    }
    op.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "writing";
    local::ensure_shared_config_junction(&profile)?;
    local::write_isolated_credentials(
        &profile,
        &plan,
        &op.provider,
        &op.client,
        &op.account,
        &op.executable,
    )?;
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.committed = true;
        state.phase = "starting";
    }
    op.check()?;
    op.check_proxy()?;
    let args = local::isolated_launch_args(&profile, &op.launch_args);
    let env = local::isolated_launch_env(&profile);
    local::start_isolated(
        &op.executable,
        &profile.user_data_dir,
        op.proxy.resolved.as_ref(),
        &args,
        &env,
    )?;
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.started = true;
        state.client_running = true;
    }
    let message = match (running, op.proxy.resolved.is_some()) {
        (true, true) => "已使用本机代理重启独立窗口",
        (true, false) => "已重启该账号的独立窗口",
        (false, true) => "已使用本机代理在新独立窗口中启动客户端",
        (false, false) => "已在新独立窗口中启动客户端",
    };
    op.finish("started", message, false);
    Ok(())
}

fn apply_edits(journal: &mut local::Journal) -> Result<(), String> {
    journal.phase = "writing".into();
    journal.save()?;
    for index in 0..journal.edits.len() {
        journal.attempted = index + 1;
        journal.save()?;
        let edit = &journal.edits[index];
        edit.target.write(&edit.before, &edit.after)?;
    }
    Ok(())
}

fn reassert_edits(edits: &[local::Edit]) -> Result<(), String> {
    for edit in edits {
        let current = local::Secret(edit.target.snapshot()?);
        if current.0 != edit.after {
            edit.target.write(&current.0, &edit.after)?;
        }
    }
    Ok(())
}

fn rollback_after_error(error: String, journal: &mut local::Journal, applied: bool) -> String {
    let rollback = if applied {
        local::rollback(&journal.edits[..journal.attempted])
    } else {
        Ok(())
    };
    journal.phase = if rollback.is_ok() {
        if applied { "rolled_back" } else { "not_applied" }
    } else {
        "recovery_required"
    }
    .into();
    let saved = journal.save();
    format!(
        "{error}{}{}",
        rollback
            .err()
            .map(|err| format!("；恢复原凭证失败：{err}"))
            .unwrap_or_default(),
        saved
            .err()
            .map(|err| format!("；备份状态保存失败：{err}"))
            .unwrap_or_default()
    )
}

fn save_committed(journal: &mut local::Journal) -> Result<(), String> {
    journal.phase = "committed".into();
    if let Err(error) = journal.save() {
        let rollback = local::rollback(&journal.edits[..journal.attempted]);
        journal.phase = if rollback.is_ok() {
            "rolled_back"
        } else {
            "recovery_required"
        }
        .into();
        let _ = journal.save();
        return Err(format!(
            "本机切换记录保存失败：{error}{}",
            rollback
                .err()
                .map(|err| format!("；恢复原凭证失败：{err}"))
                .unwrap_or_default()
        ));
    }
    Ok(())
}

fn commit(
    op: Arc<RemoteOperation>,
    plan: local::CredentialPlan,
    observed: BTreeMap<String, local::Secret>,
) -> Result<(), String> {
    let _lock = local::client_lock(&op.executable, &op.targets)?;
    op.check()?;
    if op.mode != local::LaunchMode::SwitchOnly {
        op.check_proxy()?;
    }
    if local::Journal::pending(&op.executable, &op.targets)?.is_some() {
        return Err("上次本机切换未完整结束，请先恢复原凭证".into());
    }
    let include_all_args = op.client.switch_only;
    let keep_client_untouched =
        !op.client.switch_only && op.mode == local::LaunchMode::SwitchOnly;
    let running = local::running(&op.executable, include_all_args)?;
    if !keep_client_untouched {
        if running && !op.initial_running {
            return Err("客户端在准备后已启动，请重新确认".into());
        }
        if running && !op.hot_switch && !op.restart {
            return Err("客户端在准备后已启动，请重新确认重启".into());
        }
    }
    let edits = local::edits(&plan, &op.targets)?;
    for edit in &edits {
        if observed
            .get(&edit.resource)
            .is_some_and(|before| before.0 != edit.before)
        {
            return Err("客户端凭证在准备期间已变化，请重新发起切换".into());
        }
    }
    let mut journal = local::Journal {
        version: 1,
        id: op.id.clone(),
        provider: op.provider.clone(),
        account: op.account.clone(),
        client: op.client.id.clone(),
        executable: op.executable.clone(),
        package: op.package.clone(),
        phase: "prepared".into(),
        was_running: running,
        edits,
        attempted: 0,
    };
    journal.save()?;
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.backup = Some(journal.id.clone());
        state.client_running = running;
        state.phase = if keep_client_untouched || (op.hot_switch && running) {
            "writing"
        } else {
            "closing"
        };
    }
    if !keep_client_untouched && op.hot_switch && running {
        return commit_hot(op, journal);
    }
    let prepared = (|| {
        op.check()?;
        if !keep_client_untouched {
            if running {
                local::close(&op.executable, include_all_args)?;
            }
            op.state
                .lock()
                .map_err(|_| "本机启动状态不可用")?
                .client_running = false;
            op.check()?;
            if local::running(&op.executable, include_all_args)? {
                return Err("客户端尚未完全关闭，未写入凭证".into());
            }
            let current = local::edits(&plan, &op.targets)?;
            for (before, after) in journal.edits.iter().zip(&current) {
                if before.before != after.before {
                    return Err("客户端在退出时更新了登录态，请重新发起切换；原凭证未被覆盖".into());
                }
            }
        }
        op.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "writing";
        apply_edits(&mut journal)?;
        Ok::<(), String>(())
    })();
    if let Err(error) = prepared {
        let applied = journal.phase == "writing";
        let message = rollback_after_error(error, &mut journal, applied);
        if matches!(journal.phase.as_str(), "not_applied" | "rolled_back") {
            if let Ok(mut state) = op.state.lock() {
                state.backup = None;
            }
        }
        if !keep_client_untouched
            && !op.client.switch_only
            && journal.phase == "rolled_back"
            && running
            && store::check(Some(&op.connection)).is_ok()
            && local::running(&op.executable, false) == Ok(false)
            && local::start(&op.executable, None, &op.launch_args).is_ok()
        {
            if let Ok(mut state) = op.state.lock() {
                state.client_running = true;
            }
        }
        return Err(message);
    }
    save_committed(&mut journal)?;
    if op.client.switch_only || keep_client_untouched {
        {
            let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
            state.committed = true;
            state.started = true;
            if !keep_client_untouched {
                state.client_running = false;
            }
        }
        journal.phase = "switched".into();
        let done_msg = if keep_client_untouched {
            "已更换凭证，未重启客户端"
        } else {
            "已切换凭证，重新打开客户端即可生效"
        };
        match journal.save() {
            Ok(()) => op.finish("switched", done_msg, false),
            Err(_) => op.finish("switched", "已切换凭证，但备份状态保存失败，备份已保留", true),
        }
        return Ok(());
    }
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.committed = true;
        state.phase = "starting";
    }
    if let Err(error) = op.check() {
        op.finish("committed", format!("凭证已切换；{error}"), false);
        return Ok(());
    }
    match op.check_proxy().and_then(|_| {
        local::start(&op.executable, op.proxy.resolved.as_ref(), &op.launch_args)
    }) {
        Ok(()) => {
            {
                let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
                state.started = true;
                state.client_running = true;
            }
            journal.phase = "started".into();
            let message = if op.proxy.resolved.is_some() {
                "已切换凭证并使用本机代理启动客户端"
            } else {
                "已切换凭证并启动客户端"
            };
            match journal.save() {
                Ok(()) => op.finish("started", message, false),
                Err(_) => op.finish("started", "客户端已启动，但备份状态保存失败，备份已保留", true),
            }
        }
        Err(error) => op.finish("committed", error, true),
    }
    Ok(())
}

fn commit_hot(op: Arc<RemoteOperation>, mut journal: local::Journal) -> Result<(), String> {
    let Some(hot_switch_decl) = op.client.hot_switch.as_ref() else {
        return Err(rollback_after_error(
            "插件没有声明在线切换配置".into(),
            &mut journal,
            false,
        ));
    };
    let hot_targets = match (|| {
        op.check()?;
        local::hot_switch_targets(&op.executable, Some(hot_switch_decl))?
            .ok_or_else(|| "未检测到可在线重载的后台服务，请保存内容后重启客户端重试".to_string())
    })() {
        Ok(targets) => targets,
        Err(error) => return Err(rollback_after_error(error, &mut journal, false)),
    };
    if let Err(error) = apply_edits(&mut journal) {
        let applied = journal.phase == "writing";
        return Err(rollback_after_error(error, &mut journal, applied));
    }
    op.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "reloading";
    let reloaded = (|| {
        local::stop_hot_services(&op.executable, &hot_targets)?;
        reassert_edits(&journal.edits)?;
        Ok::<(), String>(())
    })();
    save_committed(&mut journal)?;
    {
        let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        state.committed = true;
        state.client_running = local::running(&op.executable, false).unwrap_or(true);
    }
    if let Err(error) = reloaded {
        return Err(error);
    }
    if let Err(error) = op.check() {
        op.finish("committed", format!("凭证已切换；{error}"), false);
        return Ok(());
    }
    match local::wait_hot_services_respawn(&op.executable, hot_switch_decl, &hot_targets, &op.cancel)
    {
        Ok(local::HotSwitchRespawn::Ready) => {
            {
                let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
                state.started = true;
                state.client_running = true;
            }
            journal.phase = "started".into();
            match journal.save() {
                Ok(()) => op.finish("switched", "已在线切换凭证，客户端无需重启", false),
                Err(_) => op.finish(
                    "switched",
                    "已在线切换凭证，但备份状态保存失败，备份已保留",
                    true,
                ),
            }
        }
        Ok(local::HotSwitchRespawn::ClientClosed) => {
            op.state
                .lock()
                .map_err(|_| "本机启动状态不可用")?
                .client_running = false;
            op.finish("committed", "凭证已切换，客户端已被关闭", false);
        }
        Ok(local::HotSwitchRespawn::Canceled) => {
            op.finish("committed", "凭证已切换，已取消等待后台服务重载", true);
        }
        Ok(local::HotSwitchRespawn::TimedOut) => {
            op.finish(
                "committed",
                "凭证已切换，但后台服务未能自动重载；请保存未完成内容后重启客户端或恢复原凭证",
                true,
            );
        }
        Err(error) => {
            if let Ok(running) = local::running(&op.executable, false) {
                if let Ok(mut state) = op.state.lock() {
                    state.client_running = running;
                }
            }
            op.finish("committed", error, true);
        }
    }
    Ok(())
}

async fn enter(op: &Arc<RemoteOperation>, phase: &'static str) -> Result<OwnedMutexGuard<()>, String> {
    let lock = operation_lock(&op.id)
        .try_lock_owned()
        .map_err(|_| "本次客户端操作正在执行")?;
    let mut state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
    if state.worker {
        return Err("本次客户端操作正在执行".into());
    }
    state.worker = true;
    state.phase = phase;
    Ok(lock)
}

pub(super) async fn retry_start(
    conn: &str,
    intent: &str,
    restart_confirmed: bool,
) -> Result<Value, String> {
    let op = find(conn, intent)?;
    if op.client.switch_only {
        return Err("当前客户端无需自动启动".into());
    }
    {
        let state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        if state.worker {
            drop(state);
            return Ok(op.public());
        }
        if !state.committed || state.started || state.restored {
            return Err("本次操作没有待启动的客户端".into());
        }
    }
    let lock = enter(&op, "starting").await?;
    let runner = op.clone();
    agent2api_server::spawn_task(async move {
        let result = tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let _client = local::client_lock(&runner.executable, &runner.targets)?;
            store::check(Some(&runner.connection))?;
            if runner.cancel.is_cancelled() {
                return Err("本次启动已取消".into());
            }
            local::identity(&runner.client, &runner.executable)?;
            runner.check_proxy()?;
            let id = runner
                .state
                .lock()
                .map_err(|_| "本机启动状态不可用")?
                .backup
                .clone()
                .ok_or("缺少本次切换备份")?;
            let mut journal = local::Journal::read(&id)?;
            for edit in &journal.edits {
                let current = local::Secret(edit.target.snapshot()?);
                if current.0 != edit.after {
                    return Err("客户端凭证已改变，未用旧账号启动".into());
                }
            }
            let running = local::running(&runner.executable, false)?;
            if running {
                if !restart_confirmed {
                    return Err("客户端正在运行，请先保存未完成的内容并确认重启".into());
                }
                runner.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "closing";
                local::close(&runner.executable, false)?;
                runner
                    .state
                    .lock()
                    .map_err(|_| "本机启动状态不可用")?
                    .client_running = false;
                for edit in &journal.edits {
                    let current = local::Secret(edit.target.snapshot()?);
                    if current.0 != edit.after {
                        edit.target.write(&current.0, &edit.after)?;
                    }
                }
            }
            store::check(Some(&runner.connection))?;
            runner.check_proxy()?;
            runner.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "starting";
            local::start(&runner.executable, runner.proxy.resolved.as_ref(), &runner.launch_args)?;
            {
                let mut state = runner.state.lock().map_err(|_| "本机启动状态不可用")?;
                state.started = true;
                state.client_running = true;
            }
            journal.phase = "started".into();
            journal.save()?;
            Ok::<_, String>(())
        })
        .await;
        match result {
            Ok(Ok(())) => {
                let message = if op.proxy.resolved.is_some() {
                    "客户端已使用本机代理启动"
                } else {
                    "客户端已启动"
                };
                op.finish("started", message, false);
            }
            Ok(Err(error)) => {
                if let Ok(running) = local::running(&op.executable, false) {
                    if let Ok(mut state) = op.state.lock() {
                        state.client_running = running;
                    }
                }
                let phase = if op.state.lock().is_ok_and(|state| state.started) {
                    "started"
                } else {
                    "committed"
                };
                op.finish(phase, error, true);
            }
            Err(_) => op.finish("committed", "客户端启动结果未确认", true),
        }
    });
    Ok(find(conn, intent)?.public())
}

pub(super) async fn restore(conn: &str, intent: &str, confirmed: bool) -> Result<Value, String> {
    if !confirmed {
        return Err("恢复原凭证前请确认会关闭客户端".into());
    }
    let op = find(conn, intent)?;
    {
        let state = op.state.lock().map_err(|_| "本机启动状态不可用")?;
        if state.restored || state.worker {
            drop(state);
            return Ok(op.public());
        }
    }
    let id = op
        .state
        .lock()
        .map_err(|_| "本机启动状态不可用")?
        .backup
        .clone()
        .or_else(|| op.pending_backup.clone())
        .ok_or("没有可恢复的本机凭证备份")?;
    let lock = enter(&op, "closing").await?;
    let runner = op.clone();
    agent2api_server::spawn_task(async move {
        let result = tokio::task::spawn_blocking(move || {
            let _lock = lock;
            let _client = local::client_lock(&runner.executable, &runner.targets)?;
            store::check(Some(&runner.connection))?;
            if runner.recovery_only && runner.cancel.is_cancelled() {
                return Err("本次恢复已取消".into());
            }
            local::identity(&runner.client, &runner.executable)?;
            let mut journal = local::Journal::read(&id)?;
            if !local::same(&journal.executable, &runner.executable)
                || journal.provider != runner.provider
                || journal.client != runner.client.id
            {
                return Err("备份不属于当前客户端，未恢复".into());
            }
            for edit in &journal.edits[..journal.attempted] {
                let declared = runner
                    .targets
                    .get(&edit.resource)
                    .ok_or("当前插件不再声明备份中的凭证资源，未恢复")?;
                if serde_json::to_value(declared).map_err(|_| "凭证资源无法编码")?
                    != serde_json::to_value(&edit.target).map_err(|_| "备份资源无法编码")?
                {
                    return Err("当前凭证范围与备份不同，未扩大恢复权限".into());
                }
                let current = local::Secret(edit.target.snapshot()?);
                if current.0 != edit.before && current.0 != edit.after {
                    return Err("客户端登录态已被其他程序更新，未覆盖新凭证".into());
                }
            }
            runner.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "closing";
            let include_all_args = runner.client.switch_only;
            if local::running(&runner.executable, include_all_args)? {
                local::close(&runner.executable, include_all_args)?;
            }
            runner
                .state
                .lock()
                .map_err(|_| "本机启动状态不可用")?
                .client_running = false;
            store::check(Some(&runner.connection))?;
            journal.phase = "restoring".into();
            journal.save()?;
            runner.state.lock().map_err(|_| "本机启动状态不可用")?.phase = "writing";
            local::rollback(&journal.edits[..journal.attempted])?;
            {
                let mut state = runner.state.lock().map_err(|_| "本机启动状态不可用")?;
                state.restored = true;
                state.committed = false;
                state.started = false;
            }
            journal.phase = "restored".into();
            journal.save()?;
            Ok::<_, String>(())
        })
        .await;
        match result {
            Ok(Ok(())) => op.finish("restored", "原凭证已恢复，客户端保持关闭", false),
            Ok(Err(error)) => {
                let phase = if op.state.lock().is_ok_and(|state| state.restored) {
                    "restored"
                } else {
                    "recovery_required"
                };
                op.finish(phase, error, true);
            }
            Err(_) => op.finish("recovery_required", "恢复结果未确认，备份已保留", true),
        }
    });
    Ok(find(conn, intent)?.public())
}
