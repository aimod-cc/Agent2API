use std::cmp::Ordering;
use std::collections::BTreeSet;

use serde::Serialize;
use serde_json::Value;

use crate::server::config::BalanceSortDirection;
use super::usage_records;

#[derive(Clone, Debug, Default, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct AccountSortBalance {
    pub remaining: Option<f64>,
    pub unit: String,
    pub unlimited: bool,
}

impl AccountSortBalance {
    pub fn from_usage(usage: &Value) -> Self {
        let (remaining, unlimited) = usage_records::extract_remaining(usage);
        let raw_unit = usage_records::extract_unit(usage);
        let unit = if raw_unit.eq_ignore_ascii_case("credit") || raw_unit.eq_ignore_ascii_case("credits") {
            "积分".to_string()
        } else {
            raw_unit
        };
        Self { remaining, unlimited, unit }
    }

    pub fn comparable(&self) -> Option<f64> {
        if self.unlimited || self.unit.is_empty() || self.unit == "%" { return None; }
        self.remaining.filter(|value| value.is_finite())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub enum BalanceSortState { Ready, NoData, MixedUnits, Unsupported }

pub fn state<'a>(supported: bool, balances: impl Iterator<Item = &'a AccountSortBalance>) -> BalanceSortState {
    if !supported { return BalanceSortState::Unsupported; }
    let units: BTreeSet<&str> = balances.filter(|balance| balance.comparable().is_some())
        .map(|balance| balance.unit.as_str()).collect();
    match units.len() {
        0 => BalanceSortState::NoData,
        1 => BalanceSortState::Ready,
        _ => BalanceSortState::MixedUnits,
    }
}

pub fn compare(left: Option<f64>, right: Option<f64>, direction: BalanceSortDirection) -> Ordering {
    match (left, right) {
        (Some(left), Some(right)) => {
            let order = left.partial_cmp(&right).unwrap_or(Ordering::Equal);
            match direction { BalanceSortDirection::High => order.reverse(), BalanceSortDirection::Low => order }
        }
        (Some(_), None) => Ordering::Less,
        (None, Some(_)) => Ordering::Greater,
        (None, None) => Ordering::Equal,
    }
}
