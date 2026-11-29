use serde_json::{json, Value};

pub(super) const BASE_FUEL: u64 = 2_000_000_000;
/// 入站消息最多能换到的计算额度。解析、校验并改写最大消息（128 MiB）所需的量级，
/// 与单条消息上限配套；16 MiB 的请求拿到的额度与过去相当。
pub(super) const MAX_INPUT_FUEL: u64 = 64_000_000_000;
/// 每字节入站消息追加的额度：取「上限减基础额度」除以最大消息字节数，额度随体积线性增长到上限。
pub(super) const INPUT_FUEL_PER_BYTE: u64 = 462;
pub(super) const YIELD_INTERVAL: u64 = 100_000;

pub(super) struct Budget {
    adaptive: bool,
    /// 验证码调用不随入站体积追加额度，只有固定的单次总额。
    fixed: bool,
    base: u64,
    granted: u64,
    window: u64,
}

impl Budget {
    pub(super) fn new(adaptive: bool, verification: bool) -> Self {
        let adaptive = adaptive && !verification;
        let base = if verification { super::verification::FUEL } else { BASE_FUEL };
        Self { adaptive, fixed: verification, base, granted: 0, window: base }
    }

    pub(super) fn is_adaptive(&self) -> bool {
        self.adaptive
    }

    pub(super) fn input(&mut self, bytes: usize) -> u64 {
        // 大消息的解析与改写开销与体积成正比，不按体积追加就会在中途耗尽额度；
        // 追加部分封顶于 MAX_INPUT_FUEL - base，非自适应调用的单次总额也同步抬高。
        let extra = if self.fixed { 0 } else {
            (bytes as u64).saturating_mul(INPUT_FUEL_PER_BYTE).min(MAX_INPUT_FUEL.saturating_sub(self.base))
        };
        self.granted = self.base.saturating_add(extra);
        self.window = self.granted;
        self.granted
    }

    // 只要上游读取产生真实有效的新进展，就刷新防空转窗口；不再限制单次长对话总步数。
    pub(super) fn replenish(&mut self, remaining: u64, upstream_bytes: u64) -> u64 {
        if !self.adaptive || upstream_bytes == 0 { return 0; }
        let grant = self.window.saturating_sub(remaining);
        self.granted = self.granted.saturating_add(grant);
        grant
    }

    pub(super) fn snapshot(&self, remaining: Option<u64>) -> Value {
        json!({ "adaptive": self.adaptive, "fuelGranted": self.granted,
            "fuelConsumed": remaining.map(|remaining| self.granted.saturating_sub(remaining)),
            "fuelRemaining": remaining, "fuelHardLimit": (!self.adaptive).then_some(self.window),
            "fuelWindowLimit": self.window })
    }

    pub(super) fn exhausted(&self) -> &'static str {
        if self.adaptive { "fuel_window" } else { "fuel_total" }
    }
}

pub(super) fn contract() -> Value {
    json!({ "owner": "host", "adaptiveClass": "conversation", "baseFuel": BASE_FUEL,
        "inputFuelPerByte": INPUT_FUEL_PER_BYTE, "maxInputFuel": MAX_INPUT_FUEL,
        "windowReplenish": "reset_on_progress", "maxTotalFuel": Value::Null,
        "maxAvailableFuel": MAX_INPUT_FUEL, "yieldInterval": YIELD_INTERVAL,
        "progress": "new_upstream_payload_once", "outputGrantsFuel": false,
        "heartbeatsGrantFuel": false, "verificationAdaptive": false })
}
