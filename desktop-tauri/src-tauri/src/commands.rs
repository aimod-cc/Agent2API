//! 暴露给渲染层的命令。
//!
//! 设计取向：命令层只做「HTTP 转发 + 输入整形」，不做业务校验 ——
//! 与原 Electron 版一致（校验统一在后端 HTTP 层，避免同一套规则两处维护）。
//! 前端把各功能映射成 pi_request(method, path, body) 调用，
//! 路径与入参整形集中在 bridge.js 里，便于对照排查。

mod data_transfer;
mod desktop;
mod gateway;
mod login;

pub use data_transfer::*;
pub use desktop::*;
pub use gateway::*;
pub use login::*;
