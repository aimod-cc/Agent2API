//! 限制器周期时段判定：按星期 + 若干 `HH:MM–HH:MM` 区间（支持跨零点）计算当前是否命中与下次切换时刻。

use chrono::{Datelike, FixedOffset, Local, TimeZone, Timelike};

use super::types::{TimeSchedule, TimeScheduleMode};

const MINUTES_PER_DAY: usize = 24 * 60;
const MINUTES_PER_WEEK: usize = 7 * MINUTES_PER_DAY;
const MAX_RANGES: usize = 12;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ScheduleEval {
    pub hit: bool,
    pub next_transition_ms: i64,
    pub reason: String,
}

/// 解析 `HH:MM`（`allow_24` 为真时允许 `24:00` 表示当日末尾）。
pub fn parse_hhmm(raw: &str, allow_24: bool) -> Option<u16> {
    let trimmed = raw.trim();
    let (h_str, m_str) = trimmed.split_once(':')?;
    if h_str.len() != 2 || m_str.len() != 2 {
        return None;
    }
    let h: u16 = h_str.parse().ok()?;
    let m: u16 = m_str.parse().ok()?;
    if h == 24 && m == 0 && allow_24 {
        return Some(MINUTES_PER_DAY as u16);
    }
    if h < 24 && m < 60 {
        Some(h * 60 + m)
    } else {
        None
    }
}

fn format_hhmm(minutes: u16) -> String {
    format!("{:02}:{:02}", minutes / 60, minutes % 60)
}

/// 校验并规范化周期时段配置。
pub fn validate_schedule(schedule: &mut TimeSchedule) -> Result<(), String> {
    if schedule.days.iter().any(|&day| !(1..=7).contains(&day)) {
        return Err("星期选择必须是周一至周日（1~7）".to_string());
    }
    schedule.days.sort_unstable();
    schedule.days.dedup();

    if schedule.ranges.is_empty() || schedule.ranges.len() > MAX_RANGES {
        return Err(format!("每个时段条件需设置 1~{MAX_RANGES} 个时间区间"));
    }
    for range in &mut schedule.ranges {
        let Some(start) = parse_hhmm(&range.start, false) else {
            return Err("开始时间格式无效，请使用 HH:MM（00:00~23:59）".to_string());
        };
        let Some(end) = parse_hhmm(&range.end, true) else {
            return Err("结束时间格式无效，请使用 HH:MM（00:00~24:00）".to_string());
        };
        if start == end {
            return Err("时间区间的开始与结束时刻不能相同".to_string());
        }
        range.start = format_hhmm(start);
        range.end = format_hhmm(end);
    }
    if schedule.utc_offset_minutes.is_some_and(|offset| !(-720..=840).contains(&offset)) {
        return Err("时段时区偏移无效".to_string());
    }
    Ok(())
}

/// 构建一周 10080 分钟的限制位图：`true` 表示该分钟处于「触发限制」状态。
fn restricted_bitmap(schedule: &TimeSchedule) -> Option<[bool; MINUTES_PER_WEEK]> {
    if schedule.ranges.is_empty() {
        return None;
    }
    let mut selected = [false; MINUTES_PER_WEEK];
    let days: Vec<usize> = if schedule.days.is_empty() {
        (0..7).collect()
    } else {
        schedule
            .days
            .iter()
            .filter_map(|&d| (1..=7).contains(&d).then_some((d - 1) as usize))
            .collect()
    };
    if days.is_empty() {
        return None;
    }
    let mut parsed_any = false;
    for range in &schedule.ranges {
        let (Some(start), Some(end)) = (parse_hhmm(&range.start, false), parse_hhmm(&range.end, true)) else {
            continue;
        };
        if start == end {
            continue;
        }
        parsed_any = true;
        let start = start as usize;
        let end = end as usize;
        for &day in &days {
            let base = day * MINUTES_PER_DAY;
            if start < end {
                for m in start..end {
                    selected[base + m] = true;
                }
            } else {
                // 跨零点（如 22:00–06:00）：当天 start..1440 与次日 0..end
                for m in start..MINUTES_PER_DAY {
                    selected[base + m] = true;
                }
                let next_base = ((day + 1) % 7) * MINUTES_PER_DAY;
                for m in 0..end {
                    selected[next_base + m] = true;
                }
            }
        }
    }
    if !parsed_any {
        return None;
    }
    match schedule.mode {
        TimeScheduleMode::Exclude => Some(selected),
        TimeScheduleMode::Allow => {
            let mut restricted = [false; MINUTES_PER_WEEK];
            for (dst, &src) in restricted.iter_mut().zip(selected.iter()) {
                *dst = !src;
            }
            Some(restricted)
        }
    }
}

fn local_week_minute(dt: chrono::DateTime<impl TimeZone>) -> usize {
    let day = dt.weekday().num_days_from_monday() as usize;
    day * MINUTES_PER_DAY + (dt.hour() as usize) * 60 + (dt.minute() as usize)
}

fn week_minute_at(now_ms: i64, utc_offset_minutes: Option<i32>) -> Option<usize> {
    let secs = now_ms.div_euclid(1000);
    let nanos = (now_ms.rem_euclid(1000) * 1_000_000) as u32;
    if let Some(offset_min) = utc_offset_minutes {
        let offset = FixedOffset::east_opt(offset_min * 60)?;
        let dt = offset.timestamp_opt(secs, nanos).single()?;
        Some(local_week_minute(dt))
    } else {
        // 秋季夏令时回拨重影小时内 `single()` 会返回 None；取首个命中时刻避免规则静默失效。
        let dt = match Local.timestamp_opt(secs, nanos) {
            chrono::LocalResult::Single(dt) => dt,
            chrono::LocalResult::Ambiguous(earliest, _) => earliest,
            chrono::LocalResult::None => return None,
        };
        Some(local_week_minute(dt))
    }
}

fn weekday_cn(days_from_monday: u32) -> &'static str {
    match days_from_monday {
        0 => "周一",
        1 => "周二",
        2 => "周三",
        3 => "周四",
        4 => "周五",
        5 => "周六",
        _ => "周日",
    }
}

pub fn format_transition_clock(target_ms: i64, now_ms: i64, utc_offset_minutes: Option<i32>) -> String {
    if target_ms <= 0 {
        return String::new();
    }
    let target_secs = target_ms.div_euclid(1000);
    let now_secs = now_ms.div_euclid(1000);
    let (target_date, now_date, target_wday, hour, minute) = if let Some(offset_min) = utc_offset_minutes {
        let Some(offset) = FixedOffset::east_opt(offset_min * 60) else { return String::new() };
        let (Some(t_dt), Some(n_dt)) = (
            offset.timestamp_opt(target_secs, 0).single(),
            offset.timestamp_opt(now_secs, 0).single(),
        ) else {
            return String::new();
        };
        (t_dt.date_naive(), n_dt.date_naive(), t_dt.weekday().num_days_from_monday(), t_dt.hour(), t_dt.minute())
    } else {
        let resolve = |secs: i64| match Local.timestamp_opt(secs, 0) {
            chrono::LocalResult::Single(dt) => Some(dt),
            chrono::LocalResult::Ambiguous(earliest, _) => Some(earliest),
            chrono::LocalResult::None => None,
        };
        let (Some(t_dt), Some(n_dt)) = (resolve(target_secs), resolve(now_secs)) else {
            return String::new();
        };
        (t_dt.date_naive(), n_dt.date_naive(), t_dt.weekday().num_days_from_monday(), t_dt.hour(), t_dt.minute())
    };
    let day_diff = (target_date - now_date).num_days();
    let clock = format!("{hour:02}:{minute:02}");
    match day_diff {
        0 => clock,
        1 => format!("明天 {clock}"),
        _ => format!("{} {clock}", weekday_cn(target_wday)),
    }
}

fn find_next_transition_ms(
    bitmap: &[bool; MINUTES_PER_WEEK],
    now_ms: i64,
    hit: bool,
    utc_offset_minutes: Option<i32>,
) -> Option<i64> {
    let floor_min_ms = now_ms - now_ms.rem_euclid(60_000);
    if utc_offset_minutes.is_some() {
        let cur = week_minute_at(now_ms, utc_offset_minutes)?;
        return (1..=MINUTES_PER_WEEK)
            .find(|&delta| bitmap[(cur + delta) % MINUTES_PER_WEEK] != hit)
            .map(|delta| floor_min_ms + (delta as i64) * 60_000);
    }
    // 服务器本地时区可能存在夏令时跳变/回拨：按真实 UTC 分钟步进查找，最多覆盖 8 天以容忍回拨。
    let max_minutes = (MINUTES_PER_WEEK + MINUTES_PER_DAY) as i64;
    let mut step = 1i64;
    while step <= max_minutes {
        let probe_end = (step + 59).min(max_minutes);
        let probe_ms = floor_min_ms + probe_end * 60_000;
        let changed = week_minute_at(probe_ms, None).is_some_and(|idx| bitmap[idx] != hit);
        if changed {
            for delta in step..=probe_end {
                let ts = floor_min_ms + delta * 60_000;
                if week_minute_at(ts, None).is_some_and(|idx| bitmap[idx] != hit) {
                    return Some(ts);
                }
            }
        }
        step = probe_end + 1;
    }
    None
}

/// 仅计算下一次状态切换时间戳（毫秒）；若全周恒定则返回 `None`。
pub fn next_transition_ms(schedule: &TimeSchedule, now_ms: i64) -> Option<i64> {
    let bitmap = restricted_bitmap(schedule)?;
    let cur = week_minute_at(now_ms, schedule.utc_offset_minutes)?;
    let hit = bitmap[cur];
    find_next_transition_ms(&bitmap, now_ms, hit, schedule.utc_offset_minutes)
}

/// 评估周期时段在 `now_ms` 时刻是否命中限制，并给出下次切换时间与可读说明。
pub fn evaluate(schedule: &TimeSchedule, now_ms: i64) -> Option<ScheduleEval> {
    let bitmap = restricted_bitmap(schedule)?;
    let cur = week_minute_at(now_ms, schedule.utc_offset_minutes)?;
    let hit = bitmap[cur];
    let next_ms = find_next_transition_ms(&bitmap, now_ms, hit, schedule.utc_offset_minutes).unwrap_or(0);
    let clock = format_transition_clock(next_ms, now_ms, schedule.utc_offset_minutes);
    let reason = if hit {
        if !clock.is_empty() {
            format!("当前处于限制时段（{clock} 恢复）")
        } else {
            "当前处于全时段限制".to_string()
        }
    } else if !clock.is_empty() {
        format!("当前处于可用时段（下次切换 {clock}）")
    } else {
        "当前全时段可用".to_string()
    };
    Some(ScheduleEval {
        hit,
        next_transition_ms: next_ms,
        reason,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::core::limiter::types::TimeRange;

    fn utc_ms(year: i32, month: u32, day: u32, hour: u32, min: u32) -> i64 {
        FixedOffset::east_opt(8 * 3600)
            .unwrap()
            .with_ymd_and_hms(year, month, day, hour, min, 0)
            .single()
            .unwrap()
            .timestamp_millis()
    }

    #[test]
    fn weekday_peak_exclude_hits_and_recovers_at_exact_boundary() {
        // 2026-12-14 is Monday
        let schedule = TimeSchedule {
            mode: TimeScheduleMode::Exclude,
            days: vec![1, 2, 3, 4, 5],
            ranges: vec![
                TimeRange { start: "09:00".into(), end: "12:00".into() },
                TimeRange { start: "14:00".into(), end: "18:00".into() },
            ],
            utc_offset_minutes: Some(480),
        };
        // Monday 10:30 -> hit, recovers at 12:00
        let mon_1030 = utc_ms(2026, 12, 14, 10, 30);
        let res = evaluate(&schedule, mon_1030).unwrap();
        assert!(res.hit);
        assert_eq!(res.next_transition_ms, utc_ms(2026, 12, 14, 12, 0));
        assert!(res.reason.contains("12:00 恢复"));

        // Monday 12:00 -> available, next switch at 14:00
        let mon_1200 = utc_ms(2026, 12, 14, 12, 0);
        let res2 = evaluate(&schedule, mon_1200).unwrap();
        assert!(!res2.hit);
        assert_eq!(res2.next_transition_ms, utc_ms(2026, 12, 14, 14, 0));

        // Saturday 10:30 -> available, next switch Monday 09:00
        let sat_1030 = utc_ms(2026, 12, 19, 10, 30);
        let res3 = evaluate(&schedule, sat_1030).unwrap();
        assert!(!res3.hit);
        assert_eq!(res3.next_transition_ms, utc_ms(2026, 12, 21, 9, 0));
        assert!(res3.reason.contains("周一 09:00"));
    }

    #[test]
    fn cross_midnight_allow_mode_handles_wraparound() {
        // Only available 22:00-06:00 every day
        let schedule = TimeSchedule {
            mode: TimeScheduleMode::Allow,
            days: vec![],
            ranges: vec![TimeRange { start: "22:00".into(), end: "06:00".into() }],
            utc_offset_minutes: Some(480),
        };
        // 23:30 -> available (not hit), next switch tomorrow 06:00
        let night = utc_ms(2026, 12, 14, 23, 30);
        let res = evaluate(&schedule, night).unwrap();
        assert!(!res.hit);
        assert_eq!(res.next_transition_ms, utc_ms(2026, 12, 15, 6, 0));

        // 03:15 -> still available (wrapped from previous day)
        let early = utc_ms(2026, 12, 15, 3, 15);
        let res2 = evaluate(&schedule, early).unwrap();
        assert!(!res2.hit);
        assert_eq!(res2.next_transition_ms, utc_ms(2026, 12, 15, 6, 0));

        // 15:00 -> restricted (hit), recovers at 22:00
        let afternoon = utc_ms(2026, 12, 15, 15, 0);
        let res3 = evaluate(&schedule, afternoon).unwrap();
        assert!(res3.hit);
        assert_eq!(res3.next_transition_ms, utc_ms(2026, 12, 15, 22, 0));
    }

    #[test]
    fn validation_rejects_invalid_ranges_and_normalizes_days() {
        let mut s = TimeSchedule {
            mode: TimeScheduleMode::Exclude,
            days: vec![5, 1, 5, 3],
            ranges: vec![TimeRange { start: "09:00".into(), end: "12:00".into() }],
            utc_offset_minutes: Some(480),
        };
        assert!(validate_schedule(&mut s).is_ok());
        assert_eq!(s.days, vec![1, 3, 5]);

        let mut bad_same = TimeSchedule {
            mode: TimeScheduleMode::Exclude,
            days: vec![1],
            ranges: vec![TimeRange { start: "09:00".into(), end: "09:00".into() }],
            utc_offset_minutes: None,
        };
        assert!(validate_schedule(&mut bad_same).is_err());

        let mut bad_day = TimeSchedule {
            mode: TimeScheduleMode::Exclude,
            days: vec![8],
            ranges: vec![TimeRange { start: "09:00".into(), end: "12:00".into() }],
            utc_offset_minutes: None,
        };
        assert!(validate_schedule(&mut bad_day).is_err());
    }
}
