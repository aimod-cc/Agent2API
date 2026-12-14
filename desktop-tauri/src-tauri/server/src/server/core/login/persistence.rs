//! 托管登录的保存事实独立于任务终态；保存入场后异常不能改成确定未写或重新发送。

use std::panic::{catch_unwind, AssertUnwindSafe};

use agent2api_provider_protocol::NormalizedAccount;
use serde_json::{json, Value};

use super::{managed, mark_adapter_login_done, mark_task_error, LoginTaskHandle, LoginTaskState};
use crate::server::{core::providers::adapter::ProviderAdapter, errors::GatewayError};

const UNKNOWN: &str = "账号保存未确认，请查询本次状态；不会再次保存。";

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum SaveState {
    #[default]
    NotEntered,
    Unconfirmed,
    Confirmed,
}

pub(super) fn wait_response(task: &LoginTaskState) -> Value {
    let saved = match task.persistence {
        SaveState::NotEntered => json!(false),
        SaveState::Unconfirmed => Value::Null,
        SaveState::Confirmed => json!(true),
    };
    let phase = match task.persistence {
        SaveState::Confirmed => "saved",
        SaveState::Unconfirmed if task.done => "unconfirmed",
        SaveState::Unconfirmed => "saving",
        SaveState::NotEntered if task.canceled => "canceled",
        SaveState::NotEntered if task.done => "failed",
        SaveState::NotEntered => "waiting",
    };
    let mut result = json!({
        "managedLogin": true, "provider": task.provider, "flow": task.state,
        "methodIndex": task.method_index, "phase": phase, "saved": saved,
    });
    if !task.done {
        result["pending"] = json!(true);
        if let Some(text) = &task.instructions { result["instructions"] = json!(text); }
        if let Some(text) = &task.hint { result["hint"] = json!(text); }
    } else {
        result["done"] = json!(true);
        if task.persistence == SaveState::Confirmed {
            result["session"] = task.session.clone().unwrap_or(Value::Null);
        } else {
            result["error"] = json!(if task.persistence == SaveState::Unconfirmed {
                UNKNOWN
            } else {
                task.error.as_deref().unwrap_or("托管登录未确认保存账号")
            });
        }
    }
    result
}

pub(super) fn persist(
    handle: &LoginTaskHandle, adapter: &dyn ProviderAdapter, account: &NormalizedAccount,
) -> Result<Option<String>, GatewayError> {
    let mut task = handle.lock();
    if task.canceled { return Ok(None); }
    if task.done {
        return match &task.error {
            Some(error) => Err(GatewayError::bad_request(error)),
            None => Ok(None),
        };
    }
    if handle.adapter().is_some_and(|owner| !std::ptr::eq(owner.as_ref(), adapter)) {
        return Err(GatewayError::with_status(500, "登录流程执行体不匹配，已拒绝保存账号"));
    }
    let proxy = handle.context.as_ref().and_then(|context| context.proxy.as_ref());
    if task.managed && task.persistence != SaveState::NotEntered {
        return Err(GatewayError::with_status(409, UNKNOWN));
    }
    managed::admit_persist(handle, &mut task)?;
    let attempt = catch_unwind(AssertUnwindSafe(|| {
        adapter.persist_login_account_with_proxy(account, proxy.map(|proxy| &proxy.config))
    }));
    let mut deferred = None;
    let outcome = match attempt {
        Ok(Ok(id)) if valid_id(&id) => {
            if task.managed { task.persistence = SaveState::Confirmed; }
            mark_adapter_login_done(&mut task, &id, proxy.is_some());
            Ok(id)
        }
        Ok(Ok(_)) => {
            mark_task_error(&mut task, UNKNOWN);
            Err(GatewayError::with_status(503, UNKNOWN))
        }
        Ok(Err(error)) => {
            if task.managed {
                mark_task_error(&mut task, UNKNOWN);
                Err(GatewayError::with_status(503, UNKNOWN))
            } else {
                mark_task_error(&mut task, &error.message);
                Err(error)
            }
        }
        Err(payload) => {
            deferred = Some(payload);
            mark_task_error(&mut task, UNKNOWN);
            Err(GatewayError::with_status(503, UNKNOWN))
        }
    };
    drop(task);
    // 自定义异常载荷不能在任务、账号或数据库外层锁内析构。
    drop(deferred);
    let id = outcome?;
    if let Some(store) = crate::server::core::account_store::plugin_accounts::shared() {
        crate::server::core::providers::subscriptions::refresh_after_account_saved(store, adapter.provider_id(), &id);
    }
    Ok(Some(id))
}

/// Batch persist: store the primary account, then each account in `extra`.
///
/// ── Why a separate function ──────────────────────────────────────
/// `persist` treats this save as the whole truth, and callers derive the task
/// end-state from it. Batch needs a different contract: the first account
/// succeeding is enough to declare the login complete, while the rest are
/// best-effort. Primary failure = overall failure (same as single account);
/// `extra` failure only logs, because the user already got a success and the
/// first account — rewriting the task to failed would be a lie.
///
/// Returns the primary account id plus the ids saved from `extra`.
pub(super) fn persist_batch(
    handle: &LoginTaskHandle,
    adapter: &dyn ProviderAdapter,
    account: &NormalizedAccount,
    extra: &[NormalizedAccount],
) -> Result<(Option<String>, Vec<String>), GatewayError> {
    let primary = persist(handle, adapter, account)?;
    if extra.is_empty() || primary.is_none() {
        return Ok((primary, Vec::new()));
    }
    let proxy = handle.context.as_ref().and_then(|context| context.proxy.as_ref());
    let mut saved = Vec::new();
    for item in extra {
        // `extra` deliberately bypasses the task state machine: these accounts
        // are not "the saved fact of this login", and a failure must not flip
        // an already-successful login into an error.
        let attempt = catch_unwind(AssertUnwindSafe(|| {
            adapter.persist_login_account_with_proxy(item, proxy.map(|proxy| &proxy.config))
        }));
        match attempt {
            Ok(Ok(id)) if valid_id(&id) => {
                crate::server::logging::log(
                    "[Login]",
                    &format!("{} batch login: additional account saved {}", adapter.label(), id),
                );
                saved.push(id);
            }
            Ok(Ok(_)) => crate::server::logging::log(
                "[Login]",
                &format!("{} batch login: additional account returned invalid id, skipped", adapter.label()),
            ),
            Ok(Err(error)) => crate::server::logging::log(
                "[Login]",
                &format!(
                    "{} batch login: additional account failed (login already succeeded): {}",
                    adapter.label(),
                    error.message
                ),
            ),
            Err(_) => crate::server::logging::log(
                "[Login]",
                &format!("{} batch login: additional account panicked, skipped", adapter.label()),
            ),
        }
    }
    Ok((primary, saved))
}

fn valid_id(value: &str) -> bool {
    !value.is_empty() && value.len() <= 512 && value.trim() == value && !value.chars().any(char::is_control)
}
