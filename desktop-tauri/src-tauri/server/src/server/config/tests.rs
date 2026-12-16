use serde_json::{Map, Value};

use super::load::build;
use super::parse::*;
use super::*;

#[cfg(test)]
mod auto_continue_tests {
    //! 自动续写两项在**本模块**这一层的形状：装配快照的默认值、raw 底稿的
    //! 不受污染、以及 `set_*` 必须同时写到底稿与解析字段。
    //!
    //! ── 为什么钉这三件事 ────────────────────────────────────
    //!   - **默认值**：网关第一次启动、库里什么都没有时，转发层拿到的必须是
    //!     「关 + 3 轮」。默认值写反不是「少一个功能」，而是替用户开始多打上游、
    //!     多花额度；
    //!   - **不许把默认种进 raw**：`raw` 是写盘底稿，默认值一旦写进去，
    //!     「用户从未配过」与「用户选了默认」再也分不开 —— 环境变量那一级
    //!     （语义是「配置里没有这一项时才看它」）随之永久失效；
    //!   - **两处一起写**：只改 `raw` 会让转发层继续读旧的解析字段（界面上改完、
    //!     行为不变，要等下次重启才对得上），只改解析字段则这一项根本落不了盘。
    //!     两种都是「看起来成功」的失败，只能靠读回来才看得见。
    //!
    //! ── 为什么用例不操纵进程环境 ────────────────────────────
    //! `std::env::set_var` 在同一进程里全局可见、并行用例互踩（同类取舍见
    //! `core::providers::trae::forward::forward_at` 的注释）。所以这里每条断言
    //! 都写成**与环境变量取值无关**的形式：要么给底稿显式的值（那一级本来就盖过
    //! 环境变量），要么用「与同一条兜底表达式同值」这种差分形式。
    //! 「文件值盖过环境变量」那一半在 `parse.rs` 的 `resolve_auto_continue` /
    //! `resolve_rounds` 用例里钉死。

    use super::*;
    use serde_json::json;

    /// 全局快照是进程级状态，而 `update()` 是「读整份 → 改 → 写整份」的**非原子**
    /// 读改写：两条用例并行时，一条的写可能被另一条「读走的旧底稿」整体盖掉。
    /// 本模块动全局的用例因此串行跑（与 `api::panel` 那把探针槽位锁同一手法）。
    static CONFIG_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn hold_config() -> std::sync::MutexGuard<'static, ()> {
        CONFIG_LOCK.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    /// 一份只含给定几项的原始底稿。
    fn raw_of(pairs: &[(&str, Value)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(key, value)| ((*key).to_string(), value.clone()))
            .collect()
    }

    /// 空底稿（全新安装）＝「文件里没这两项」，落点必须是环境变量那一级；
    /// 环境变量也没设时就是出厂的「关 + 3」，且**一个默认值都不许种进底稿**。
    ///
    /// 钉住的写歪：`unwrap_or(true)`（默认开）、上限回落成 0（开着开关却一轮都不续，
    /// 而面板上看着是「已开启」），以及装配时顺手把默认值写进 `raw`。
    #[test]
    fn an_empty_backup_means_off_and_three_rounds_without_seeding_defaults() {
        let fresh = build(Map::new());
        // 差分形式：空底稿 ≡ 「文件没给」，那一级只能由环境变量说话
        assert_eq!(fresh.auto_continue(), env_auto_continue(), "空底稿的开关落点必须只由环境变量决定");
        assert_eq!(
            fresh.auto_continue_max_rounds(),
            auto_continue_rounds_from(&Map::new()),
            "空底稿的上限落点必须只由环境变量与默认值决定"
        );
        if std::env::var_os("AGENT2API_AUTO_CONTINUE").is_none() {
            assert!(!fresh.auto_continue(), "文件与环境变量都没配 → 必须是关");
        }
        if std::env::var_os("AGENT2API_AUTO_CONTINUE_MAX").is_none() {
            assert_eq!(
                fresh.auto_continue_max_rounds(),
                DEFAULT_AUTO_CONTINUE_MAX_ROUNDS,
                "文件与环境变量都没配 → 必须是默认 3 轮"
            );
        }
        assert!(fresh.raw().is_empty(), "默认值只进解析字段，不许写进写盘底稿");
    }

    /// 底稿给了值就以它为准 —— 包括「写 `false` 关掉」与「写 1 / 8 这两个边界」。
    ///
    /// 钉住的写歪有三条，都是这条链上真会写出来的形状：
    ///   - `raw.get(key).is_some()` 当开启（或 `!= false` 当开启）：面板上的
    ///     「关掉」按钮就此失效，库里已经是 false 而行为照旧；
    ///   - 越界夹紧：写 99 的人看到设置页显示 8，只会以为 8 是系统硬值，
    ///     而「99 从未生效」这件事再也问不出来；
    ///   - 类型写坏当成 0 / false：那让「手改了个字符串」与「显式选了下限」分不开。
    #[test]
    fn a_value_in_the_backup_is_the_value_that_gets_used() {
        let on = build(raw_of(&[(KEY_AUTO_CONTINUE, json!(true))]));
        assert!(on.auto_continue(), "文件写了 true 就必须是开");
        assert_eq!(
            on.auto_continue_max_rounds(),
            auto_continue_rounds_from(&Map::new()),
            "只写开关没写上限 → 上限走自己那一级，不受开关影响"
        );

        let off = build(raw_of(&[(KEY_AUTO_CONTINUE, json!(false))]));
        assert!(!off.auto_continue(), "文件写了 false 就必须是关（关掉要能被表达）");

        for bound in [AUTO_CONTINUE_MIN_ROUNDS, AUTO_CONTINUE_MAX_ROUNDS] {
            let at_edge = build(raw_of(&[(KEY_AUTO_CONTINUE_MAX_ROUNDS, json!(bound))]));
            assert_eq!(at_edge.auto_continue_max_rounds(), bound, "边界值 {bound} 必须是可用值");
        }

        let too_many = build(raw_of(&[(KEY_AUTO_CONTINUE_MAX_ROUNDS, json!(99))]));
        assert_ne!(too_many.auto_continue_max_rounds(), 99, "越界的值不许原样生效");
        assert_ne!(
            too_many.auto_continue_max_rounds(),
            AUTO_CONTINUE_MAX_ROUNDS,
            "越界不许夹紧成上限，只能让位给下一级"
        );
        assert_eq!(
            too_many.auto_continue_max_rounds(),
            build(Map::new()).auto_continue_max_rounds(),
            "越界的落点必须与「文件没这项」逐字相同"
        );

        // 类型写坏 = 没配（与读侧全线同一口径），不是「按下限」
        let junk = build(raw_of(&[
            (KEY_AUTO_CONTINUE, json!("true")),
            (KEY_AUTO_CONTINUE_MAX_ROUNDS, json!("8")),
        ]));
        assert_eq!(junk.auto_continue(), build(Map::new()).auto_continue());
        assert_eq!(junk.auto_continue_max_rounds(), build(Map::new()).auto_continue_max_rounds());
    }

    /// `set_auto_continue` / `set_auto_continue_max_rounds` 必须同时落到底稿与
    /// 解析字段，且**不牵连兄弟项**。
    ///
    /// 钉住的写歪：
    ///   - 只写 `raw`：下一个请求仍读旧的解析字段（`set_scheduled_task` 里那句
    ///     「**不能**只改 raw —— 循环读的是 `scheduled_settings()` 里的解析结果」
    ///     讲的就是同一个坑，只是那条落在定时循环上、这条落在转发热路径上）；
    ///   - 写一项时把另一项按默认值补齐：用户「只想把预算收到 1 轮」，顺手把刚
    ///     打开的开关关掉了；
    ///   - 底稿里写成字符串（`Value::String("5")`）：本次运行看着对，
    ///     重启后读侧按「类型不符」回落默认 —— 用户会以为设置没保存住。
    #[test]
    fn the_setters_write_the_backup_and_the_snapshot_together() {
        crate::test_support::isolated(
            concat!(module_path!(), "::the_setters_write_the_backup_and_the_snapshot_together"),
            || {
                let _guard = hold_config();
                init(None);
                // 起点固定：先回到出厂态，免得别的用例留下的状态改变这里的判据
                let _ = set_auto_continue_patch(AutoContinuePatch {
                    enabled: Some(false),
                    max_rounds: Some(DEFAULT_AUTO_CONTINUE_MAX_ROUNDS),
                });

                let saved = set_auto_continue(true);
                assert_eq!(saved, db().is_some(), "返回值只该由「落库成不成功」决定（测试进程里没有库）");
                assert!(auto_continue(), "开关必须能被在线打开（轻量读取走的是解析字段）");
                assert_eq!(current().raw()[KEY_AUTO_CONTINUE], json!(true), "底稿里必须带上这一项，否则写盘写不出它");
                assert!(current().auto_continue(), "快照 getter 与轻量读取必须是同一个值");
                assert_eq!(
                    auto_continue_rounds_from(current().raw()),
                    DEFAULT_AUTO_CONTINUE_MAX_ROUNDS,
                    "只动开关不许把上限一并固化成默认之外的值"
                );

                set_auto_continue_max_rounds(AUTO_CONTINUE_MAX_ROUNDS);
                assert_eq!(auto_continue_max_rounds(), AUTO_CONTINUE_MAX_ROUNDS, "上限必须能被在线收到边界值");
                assert_eq!(current().raw()[KEY_AUTO_CONTINUE_MAX_ROUNDS], json!(8), "底稿里要落成一个 JSON 数字");
                assert!(auto_continue(), "改上限时开关必须保持原样（部分更新不是整份替换）");

                // 两项一起写（PUT 的形状）：一次 update 就该把两项都对齐
                set_auto_continue_patch(AutoContinuePatch {
                    enabled: Some(false),
                    max_rounds: Some(AUTO_CONTINUE_MIN_ROUNDS),
                });
                assert!(!auto_continue());
                assert_eq!(auto_continue_max_rounds(), AUTO_CONTINUE_MIN_ROUNDS);

                // 复位出厂态：别把「开着 + 1 轮」留给后面的用例（尤其留给续写那条链）
                let _ = set_auto_continue_patch(AutoContinuePatch {
                    enabled: Some(false),
                    max_rounds: Some(DEFAULT_AUTO_CONTINUE_MAX_ROUNDS),
                });
            },
        );
    }
}

#[cfg(test)]
mod retry_and_error_policy_tests {
    use super::*;
    use super::error_policy_types::{ErrorAction, ErrorKind, ErrorSettings, MAX_SWITCHES};
    use serde_json::json;

    #[test]
    fn defaults_keep_transient_resends_and_raise_switch_limit() {
        let retry = RetrySettings::default();
        assert_eq!(retry.count, 3);
        assert_eq!(retry.account_switch_count, 32);

        let settings = ErrorSettings::default();
        assert_eq!(settings.resends, 3);
        assert_eq!(settings.switches, 32);
        assert_eq!(
            settings.resolve(ErrorKind::Transient, 502, "", "*", "*").action,
            ErrorAction::RetryThenSwitch,
        );

        assert_eq!(MAX_SWITCHES, 100);
        let mut at_max = ErrorSettings::default();
        at_max.switches = MAX_SWITCHES;
        assert!(at_max.validate().is_ok());
        let mut over_max = at_max;
        over_max.switches = MAX_SWITCHES + 1;
        assert!(over_max.validate().is_err());
    }

    #[test]
    fn user_configured_switch_limit_is_preserved_and_bounded_to_100() {
        let empty = build(Map::new());
        assert_eq!(empty.retry.account_switch_count, 32);
        assert_eq!(empty.error_policy.settings.switches, 32);

        let mut custom = Map::new();
        custom.insert(KEY_RETRY_ACCOUNT_SWITCH_COUNT.to_string(), json!(5));
        let kept = build(custom);
        assert_eq!(kept.retry.account_switch_count, 5);
        assert_eq!(kept.error_policy.settings.switches, 5);

        let mut at_100 = Map::new();
        at_100.insert(KEY_RETRY_ACCOUNT_SWITCH_COUNT.to_string(), json!(100));
        let max_cfg = build(at_100);
        assert_eq!(max_cfg.retry.account_switch_count, 100);
        assert_eq!(max_cfg.error_policy.settings.switches, 100);

        let mut over_100 = Map::new();
        over_100.insert(KEY_RETRY_ACCOUNT_SWITCH_COUNT.to_string(), json!(101));
        let fallback_cfg = build(over_100);
        assert_eq!(fallback_cfg.retry.account_switch_count, 32);
        assert_eq!(fallback_cfg.error_policy.settings.switches, 32);
    }
}
