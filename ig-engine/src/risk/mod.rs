pub mod position_sizer;

use chrono::{DateTime, Datelike, Timelike, Utc};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use tracing::{debug, info, warn};

use crate::engine::state::get_instrument_name;
pub use position_sizer::calculate_position_size;

/// Instrument specification for position sizing
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InstrumentSpec {
    pub epic: String,
    pub min_deal_size: f64,
    pub max_deal_size: f64,
    pub pip_value: f64,
    pub pip_scale: f64, // 0.0001 for normal, 0.01 for JPY
    pub contract_size: f64,
    pub margin_requirement_pct: f64,
    pub size_decimals: usize,          // 2 for standard indices/FX
    pub min_guaranteed_stop_pips: f64, // Used to guard against IG API rejections
}

impl InstrumentSpec {
    /// Get instrument spec from IG Markets epic code (hardcoded fallbacks)
    pub fn from_epic_fallback(epic: &str) -> Option<Self> {
        match epic {
            "CS.D.CFIGOLD.CFI.IP"
            | "CS.D.CFDGOLD.CMG.IP"
            | "CS.D.GOLDUSD.CSD.IP"
            | "CS.D.GOLDUSD.CFD" => Some(Self {
                epic: epic.to_string(),
                min_deal_size: 3.0,
                max_deal_size: 100.0,
                pip_value: 1.0,
                pip_scale: 1.0,
                contract_size: 1.0,
                margin_requirement_pct: 20.0,
                size_decimals: 2,
                min_guaranteed_stop_pips: 2.0,
            }),
            "CS.D.EURUSD.CSD.IP" | "CS.D.EURUSD.CFD" => Some(Self {
                epic: epic.to_string(),
                min_deal_size: 0.5,
                max_deal_size: 100.0,
                pip_value: 12.70, // 1 std lot = 100k units = $10 USD/pip × ~1.27 USD/SGD
                pip_scale: 0.0001,
                contract_size: 1.0,
                margin_requirement_pct: 5.0,
                size_decimals: 2,
                min_guaranteed_stop_pips: 5.0,
            }),
            "CS.D.GBPUSD.CSD.IP" | "CS.D.GBPUSD.CFD" => Some(Self {
                epic: epic.to_string(),
                min_deal_size: 0.5,
                max_deal_size: 100.0,
                pip_value: 12.70, // 1 std lot = 100k units = $10 USD/pip × ~1.27 USD/SGD
                pip_scale: 0.0001,
                contract_size: 1.0,
                margin_requirement_pct: 5.0,
                size_decimals: 2,
                min_guaranteed_stop_pips: 8.0,
            }),
            "CS.D.USDJPY.CSD.IP" | "CS.D.USDJPY.CFD" | "CS.D.EURJPY.CSD.IP" | "CS.D.EURJPY.CFD" => {
                Some(Self {
                    epic: epic.to_string(),
                    min_deal_size: 0.2,
                    max_deal_size: 100.0,
                    pip_value: 8.01, // 1 std lot = 100k units = 1000 JPY/pip × ~0.00801 JPY/SGD
                    pip_scale: 0.01,
                    contract_size: 1.0,
                    margin_requirement_pct: 5.0,
                    size_decimals: 2,
                    min_guaranteed_stop_pips: 7.0,
                })
            }
            "CS.D.AUDUSD.CSD.IP" | "CS.D.AUDUSD.CFD" => Some(Self {
                epic: epic.to_string(),
                min_deal_size: 0.5,
                max_deal_size: 100.0,
                pip_value: 12.70, // 1 std lot = 100k units = $10 USD/pip × ~1.27 USD/SGD
                pip_scale: 0.0001,
                contract_size: 1.0,
                margin_requirement_pct: 5.0,
                size_decimals: 2,
                min_guaranteed_stop_pips: 6.0,
            }),
            _ => None,
        }
    }
}
#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Default)]
#[serde(rename_all = "snake_case")]
pub enum SizingMethod {
    #[default]
    Fixed,
    FixedFractional,
    HalfKelly,
    QuarterKelly,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CircuitBreakerConfig {
    pub consecutive_losses_reduce: u32,
    pub consecutive_losses_pause: u32,
    pub pause_duration_mins: u64,
    pub daily_loss_warning_pct: f64,
}

/// A scheduled macro event with an optional per-event blackout window.
///
/// Events are checked in UTC. If `blackout_mins` is `None` the global
/// `news_blackout_mins` default is used.
///
/// ```toml
/// [[risk.macro_events]]
/// hour = 13
/// minute = 30
/// label = "NFP / CPI / Core PCE"
/// blackout_mins = 30
/// ```
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MacroEvent {
    pub hour: u32,
    pub minute: u32,
    pub label: String,
    /// Override the global `news_blackout_mins` for this specific event (optional).
    #[serde(default)]
    pub blackout_mins: Option<u32>,
}

fn default_volatile_be_trigger() -> f64 {
    0.3
}

fn default_max_positions_per_instrument() -> usize {
    3
}

fn default_max_same_direction_per_instrument() -> usize {
    2
}

fn default_max_net_usd_direction_legs() -> usize {
    3
}

/// Risk management configuration
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct RiskConfig {
    pub max_risk_per_trade: f64, // Maximum % of account to risk per trade
    pub max_daily_loss_pct: f64, // Maximum daily loss % before stopping
    pub max_weekly_drawdown_pct: f64, // Maximum weekly drawdown % before pausing
    pub max_daily_trades: u32,   // Maximum trades per day
    pub max_open_positions: usize, // Maximum concurrent open positions
    /// Maximum concurrent positions per instrument. Position size is divided by this value
    /// so total risk per epic stays the same. E.g. max_positions_per_instrument=3 means
    /// each trade is 1/3 normal size, allowing up to 3 entries on the same epic.
    #[serde(default = "default_max_positions_per_instrument")]
    pub max_positions_per_instrument: usize,
    /// Correlated-exposure cap A (Phase 18, 2026-07-07): maximum concurrent
    /// SAME-DIRECTION positions per instrument. Five live cascades between
    /// 2026-06-24 and 2026-07-06 came from 3-leg same-direction pyramids
    /// stopping out together on one reversal; this caps the stack at 2.
    /// Opposite-direction legs are NOT counted (max_positions_per_instrument
    /// still governs the overall per-epic total). 0 disables the check.
    #[serde(default = "default_max_same_direction_per_instrument")]
    pub max_same_direction_per_instrument: usize,
    /// Correlated-exposure cap B (Phase 18, 2026-07-07): maximum NET
    /// USD-direction legs across the FX majors (USDJPY/EURUSD/GBPUSD/AUDUSD).
    /// Buying USDJPY and selling EURUSD are the SAME USD-long bet — on
    /// 2026-07-03 five such legs stopped together for -939. Trades that
    /// would push |net legs| beyond this cap are rejected; exposure-REDUCING
    /// trades are always allowed. 0 disables the check.
    #[serde(default = "default_max_net_usd_direction_legs")]
    pub max_net_usd_direction_legs: usize,
    pub max_correlated_positions: usize,
    pub max_margin_usage_pct: f64,
    pub min_risk_reward: f64, // Minimum risk:reward ratio
    pub sizing_method: SizingMethod,
    pub instrument_specs: HashMap<String, InstrumentSpec>,
    pub circuit_breaker: CircuitBreakerConfig,
    pub trading_hours_utc: Option<(u32, u32)>, // (start_hour, end_hour) in UTC, None = 24/7
    pub limited_risk_account: bool,
    pub min_guaranteed_stop_distance: Option<f64>,
    pub use_trailing_stop: bool,
    pub trailing_stop_min_pips: f64,
    /// Fraction of initial SL distance at which a VOLATILE-birth trade snaps to break-even.
    /// Default 0.3 = trigger when 30% of SL distance is in profit.
    /// Example: SL=237 pips → snap to BE at 71 pips profit (instead of waiting for 237).
    /// This prevents profitable trades from reversing into losses.
    #[serde(default = "default_volatile_be_trigger")]
    pub volatile_breakeven_trigger: f64,
    pub allowed_sessions: Vec<crate::engine::state::Session>,
    /// News blackout windows: list of (hour, minute) UTC times to block ±`news_blackout_mins` around
    /// Kept for backward compatibility — superseded by `macro_events` when non-empty.
    pub news_blackout_windows_utc: Vec<(u32, u32)>,
    /// Global fallback blackout minutes (used when a MacroEvent has no per-event override).
    pub news_blackout_mins: u32,
    /// Structured macro event calendar (Phase 8.5).
    /// When non-empty, replaces `news_blackout_windows_utc` with per-event durations.
    #[serde(default)]
    pub macro_events: Vec<MacroEvent>,
    /// Allow trading on weekends. Default false — regular spot markets are closed.
    /// Set true only when weekend-specific epics (e.g. IG weekend gold) are in use.
    #[serde(default)]
    pub allow_weekend_trading: bool,
    /// Epics whose NEW entries are suspended (Phase 19, 2026-07-18, user-approved
    /// GOLD-only forward test). Existing positions on these epics are unaffected —
    /// feeds stay subscribed and open legs are managed/closed normally; only fresh
    /// entries are rejected at the risk gate. Six weeks of data: GOLD PF 1.19 vs
    /// EURUSD 0.58 / USDJPY 0.56 (the FX pairs lost ~10.3k combined). Empty = none.
    #[serde(default)]
    pub entry_disabled_epics: Vec<String>,
}

impl Default for RiskConfig {
    fn default() -> Self {
        Self {
            max_risk_per_trade: 0.5,
            max_daily_loss_pct: 2.0,
            max_weekly_drawdown_pct: 5.0,
            max_daily_trades: 20,
            max_open_positions: 9,
            max_positions_per_instrument: 3,
            max_same_direction_per_instrument: 2,
            max_net_usd_direction_legs: 3,
            max_correlated_positions: 1,
            max_margin_usage_pct: 20.0,
            min_risk_reward: 2.0,
            sizing_method: SizingMethod::QuarterKelly,
            instrument_specs: HashMap::new(),
            circuit_breaker: CircuitBreakerConfig {
                consecutive_losses_reduce: 2,
                consecutive_losses_pause: 3,
                pause_duration_mins: 120,
                daily_loss_warning_pct: 60.0,
            },
            trading_hours_utc: Some((0, 16)), // 00:00-16:00 UTC (08:00-00:00 SGT)
            limited_risk_account: true,
            min_guaranteed_stop_distance: None,
            use_trailing_stop: false,
            trailing_stop_min_pips: 7.5,
            volatile_breakeven_trigger: 0.7,
            allowed_sessions: vec![
                crate::engine::state::Session::Asia,
                crate::engine::state::Session::London,
                crate::engine::state::Session::UsOverlap,
            ],
            // Legacy fields — kept for backward compat with old configs that omit macro_events.
            news_blackout_windows_utc: vec![],
            news_blackout_mins: 30,
            // Static fallback macro calendar — only used when data/economic_calendar.json
            // is missing or stale (> 26h old). Keep only events that are high-impact on
            // EVERY occurrence: NFP/CPI always at 13:30 UTC, FOMC always at 19:00 UTC.
            // Daily London Open / ECB / EU data blocks removed — they fired every day and
            // blocked the best trading session (15:00–17:45 SGT) with zero news on most days.
            macro_events: vec![
                MacroEvent {
                    hour: 13,
                    minute: 30,
                    label: "NFP / CPI / Core PCE / Retail Sales".into(),
                    blackout_mins: Some(30),
                },
                MacroEvent {
                    hour: 19,
                    minute: 0,
                    label: "FOMC Rate Decision / Fed Statement".into(),
                    blackout_mins: Some(60),
                },
                MacroEvent {
                    hour: 19,
                    minute: 30,
                    label: "FOMC Press Conference".into(),
                    blackout_mins: Some(45),
                },
            ],
            allow_weekend_trading: false, // weekday spot only — enable when weekend epics are active
            entry_disabled_epics: Vec::new(),
        }
    }
}

/// Risk verdict for trade approval
#[derive(Debug, Clone, Serialize, Deserialize)]
pub enum RiskVerdict {
    Approved(AdjustedTrade),
    Rejected(String),
}

/// Adjusted trade parameters after risk checks
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AdjustedTrade {
    pub epic: String,
    pub direction: String,
    pub size: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
    pub trailing_stop_distance: Option<f64>,
    pub strategy: String,
    pub warning: Option<String>,
    /// Order type override. `None` → "MARKET". Set to `"LIMIT"` by the VOLATILE regime gate (12.4).
    pub order_type: Option<String>,
    /// Entry level for LIMIT orders. Required when `order_type == Some("LIMIT")`.
    pub entry_level: Option<f64>,
}

/// Open position information
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct OpenPosition {
    pub epic: String,
    pub direction: String,
    pub size: f64,
    pub entry_price: f64,
    pub stop_loss: f64,
    pub take_profit: f64,
}

/// Account information for risk checks
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AccountInfo {
    pub balance: f64,
    pub equity: f64,
    pub available_margin: f64,
}

/// Risk statistics snapshot
#[derive(Debug, Clone, Serialize, Deserialize)]
#[allow(dead_code)]
pub struct RiskStats {
    pub daily_pnl: f64,
    pub daily_trades: u32,
    pub consecutive_losses: u32,
    pub consecutive_wins: u32,
    pub high_watermark: f64,
    pub is_paused: bool,
    pub paused_until: Option<DateTime<Utc>>,
    pub circuit_breaker_active: bool,
    pub position_size_multiplier: f64,
}

/// Main risk manager for the trading engine
pub struct RiskManager {
    pub config: RiskConfig,
    daily_pnl: f64,
    weekly_pnl: f64,
    week_start: DateTime<Utc>,
    daily_trades: u32,
    consecutive_losses: u32,
    consecutive_wins: u32,
    high_watermark: f64,
    is_paused: bool,
    paused_until: Option<DateTime<Utc>>,
    circuit_breaker_active: bool,
    position_size_multiplier: f64,
    last_reset: DateTime<Utc>,
}

impl RiskManager {
    /// Create a new RiskManager with configuration
    pub fn new(config: RiskConfig) -> Self {
        Self {
            config,
            daily_pnl: 0.0,
            weekly_pnl: 0.0,
            week_start: Utc::now(),
            daily_trades: 0,
            consecutive_losses: 0,
            consecutive_wins: 0,
            high_watermark: 0.0,
            is_paused: false,
            paused_until: None,
            circuit_breaker_active: false,
            position_size_multiplier: 1.0,
            last_reset: Utc::now(),
        }
    }

    /// Check if trade passes all risk checks and return verdict
    #[allow(clippy::too_many_arguments)]
    // TODO: bundle args into a TradeCheckRequest struct to reduce parameter count
    pub fn check_trade(
        &mut self,
        epic: &str,
        direction: &str,
        entry_price: f64,
        stop_loss: f64,
        take_profit: f64,
        trailing_stop_distance: Option<f64>,
        account_info: &AccountInfo,
        open_positions: &[OpenPosition],
        strategy: &str,
    ) -> RiskVerdict {
        debug!("Starting risk check for {} {}", epic, direction);

        // Layer 0: Permanent SUNGOLD block — 2026-03-15 SUNGOLD BUY hit -72,000
        // due to missing InstrumentSpec (pip_value fallback bug). This hard-coded
        // block guarantees no SUNGOLD order can ever execute regardless of config.
        if epic.contains("SUNGOLD") {
            let reason = format!(
                "PERMANENT BLOCK: {} rejected — SUNGOLD disabled after 2026-03-15 sizing catastrophe",
                epic
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 0b: Config-suspended epics (Phase 19, 2026-07-18). NEW entries
        // only — existing positions keep their feeds and close normally. Used
        // for the user-approved GOLD-only forward test (EURUSD/USDJPY suspended:
        // six-week PF 0.58/0.56 vs GOLD 1.19). Reversible in default.toml.
        if self.config.entry_disabled_epics.iter().any(|e| e == epic) {
            let reason = format!(
                "Entry-disabled epic: {} rejected — suspended via risk.entry_disabled_epics (GOLD-only forward test)",
                epic
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 1: Kill Switch - Check if trading is paused
        if self.is_paused {
            if let Some(paused_until) = self.paused_until {
                if Utc::now() < paused_until {
                    let reason = format!("Trading paused until {:?}", paused_until);
                    warn!("{}", reason);
                    return RiskVerdict::Rejected(reason);
                }
            } else {
                let reason = "Trading paused indefinitely".to_string();
                warn!("{}", reason);
                return RiskVerdict::Rejected(reason);
            }
        }

        // Layer 1b: Check circuit breaker
        if self.circuit_breaker_active {
            let reason = "Circuit breaker is active - position sizing reduced".to_string();
            debug!("{}", reason);
        }

        // Layer 1.5: Global Session Filter
        let current_hour = Utc::now().hour();
        let current_session = crate::engine::state::Session::from_utc_hour(current_hour);
        if !self.config.allowed_sessions.contains(&current_session) {
            let reason = format!("Trading not allowed in session: {:?}", current_session);
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 1.6: Weekday Guard
        // Regular spot epics are closed Saturday 06:00 SGT (22:00 UTC Fri) to
        // Sunday 23:00 UTC. Weekend-specific epics (e.g. weekend gold) bypass
        // this check via the config flag `weekend_epic = true`.
        {
            use chrono::Weekday;
            let now = Utc::now();
            let weekday = now.weekday();
            let hour = now.hour();

            let is_weekend_closed = weekday == Weekday::Sat                           // all day Saturday
                || (weekday == Weekday::Fri && hour >= 22)       // Fri 22:00+ UTC = Sat 06:00 SGT
                || (weekday == Weekday::Sun && hour < 23); // Sun before 23:00 UTC = Mon 07:00 SGT

            if is_weekend_closed && !self.config.allow_weekend_trading {
                let reason = format!(
                    "Weekend market closed. UTC: {} {:02}:00. Regular spot markets reopen Mon 23:00 UTC.",
                    weekday, hour
                );
                warn!("{}", reason);
                return RiskVerdict::Rejected(reason);
            }
        }

        // Layer 2: Trading Hours
        if let Some((start_hour, end_hour)) = self.config.trading_hours_utc {
            let now = Utc::now();
            let current_hour = now.hour();
            if current_hour < start_hour || current_hour >= end_hour {
                let reason = format!(
                    "Outside trading hours. Current UTC hour: {}. Allowed: {} - {}",
                    current_hour, start_hour, end_hour
                );
                warn!("{}", reason);
                return RiskVerdict::Rejected(reason);
            }
        }

        // Layer 2b: Macro Event Blackout Windows
        // Priority: live calendar (data/economic_calendar.json) → static macro_events fallback
        {
            let now = Utc::now();
            let now_secs = now.timestamp();

            if let Some(blocked_by) = check_live_calendar(now_secs) {
                // Live calendar file is fresh — use it exclusively
                warn!("{}", blocked_by);
                return RiskVerdict::Rejected(blocked_by);
            } else {
                // No fresh live calendar — fall back to static macro_events in config
                let now_mins = now.hour() * 60 + now.minute();

                if !self.config.macro_events.is_empty() {
                    for event in &self.config.macro_events {
                        let window_mins = event.hour * 60 + event.minute;
                        let blackout = event
                            .blackout_mins
                            .unwrap_or(self.config.news_blackout_mins);
                        let start = window_mins.saturating_sub(blackout);
                        let end = window_mins + blackout;
                        if now_mins >= start && now_mins < end {
                            let reason = format!(
                                "Macro event blackout (static): {} at {:02}:{:02} UTC ±{}min (now {:02}:{:02} UTC)",
                                event.label, event.hour, event.minute, blackout,
                                now.hour(), now.minute()
                            );
                            warn!("{}", reason);
                            return RiskVerdict::Rejected(reason);
                        }
                    }
                } else if !self.config.news_blackout_windows_utc.is_empty() {
                    for (h, m) in &self.config.news_blackout_windows_utc {
                        let window_mins = h * 60 + m;
                        let blackout = self.config.news_blackout_mins;
                        let start = window_mins.saturating_sub(blackout);
                        let end = window_mins + blackout;
                        if now_mins >= start && now_mins < end {
                            let reason = format!(
                                "News blackout window (static): {:02}:{:02} UTC ±{}min (now {:02}:{:02} UTC)",
                                h, m, blackout,
                                now.hour(), now.minute()
                            );
                            warn!("{}", reason);
                            return RiskVerdict::Rejected(reason);
                        }
                    }
                }
            }
        }

        // Layer 3: Daily Limits - Check daily trade count and loss limit
        if self.daily_trades >= self.config.max_daily_trades {
            let reason = format!(
                "Daily trade limit reached: {} / {}",
                self.daily_trades, self.config.max_daily_trades
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        let max_daily_loss = -(account_info.balance * self.config.max_daily_loss_pct / 100.0);
        if self.daily_pnl < max_daily_loss {
            let reason = format!(
                "Daily loss limit exceeded: {:.2} / {:.2}",
                self.daily_pnl, max_daily_loss
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 3b: Weekly Drawdown Circuit Breaker
        self.check_weekly_reset();
        let max_weekly_loss = -(account_info.balance * self.config.max_weekly_drawdown_pct / 100.0);
        if self.weekly_pnl < max_weekly_loss {
            let reason = format!(
                "Weekly drawdown limit exceeded: {:.2} / {:.2}",
                self.weekly_pnl, max_weekly_loss
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 4: Position Limits
        if open_positions.len() >= self.config.max_open_positions {
            let reason = format!(
                "Maximum open positions reached: {} / {}",
                open_positions.len(),
                self.config.max_open_positions
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Check per-instrument position limit
        let epic_position_count = open_positions.iter().filter(|pos| pos.epic == epic).count();
        if epic_position_count >= self.config.max_positions_per_instrument {
            let reason = format!(
                "Max positions per instrument reached for {}: {} / {}",
                get_instrument_name(epic),
                epic_position_count,
                self.config.max_positions_per_instrument
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Check correlated pairs
        if let Err(e) = self.check_correlated_pairs(epic, open_positions) {
            return RiskVerdict::Rejected(e);
        }

        // Layer 4b: Correlated-exposure caps (Phase 18, 2026-07-07).
        // Every major loss episode 2026-06-24 → 2026-07-06 (USDJPY -716, GOLD
        // -736, USDJPY -911, USD-short -939, GOLD -879) was ONE directional
        // bet entered 3-5x that stopped out as a single cascade. The pair map
        // above never covered USDJPY↔EURUSD and ignores direction; this layer
        // caps same-direction stacking per instrument AND net USD-direction
        // exposure across the FX majors.
        if let Err(e) = self.check_correlated_exposure(epic, direction, open_positions) {
            warn!("{}", e);
            return RiskVerdict::Rejected(e);
        }

        // Layer 5: Trade Validation
        // Stop loss must be set and valid
        if stop_loss <= 0.0 {
            let reason = "Stop loss must be set and greater than 0".to_string();
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Validate stop loss is on correct side of entry price
        if direction.to_lowercase() == "buy" && stop_loss >= entry_price {
            let reason = format!(
                "Invalid stop loss for BUY: stop_loss ({}) must be < entry_price ({})",
                stop_loss, entry_price
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        if direction.to_lowercase() == "sell" && stop_loss <= entry_price {
            let reason = format!(
                "Invalid stop loss for SELL: stop_loss ({}) must be > entry_price ({})",
                stop_loss, entry_price
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 5b: Guaranteed Stop Distance Check (Limited Risk Account)
        let mut adjusted_stop_loss = stop_loss;
        let mut warning_note: Option<String> = None;

        // Check IG minimum distances for guaranteed stops so we don't get rejected by API.
        // If we're operating a limited risk account, this check is mandatory.
        let instrument_spec = self.get_instrument_spec(epic);

        let req_min_stop_distance_pips = self
            .config
            .min_guaranteed_stop_distance
            .unwrap_or(instrument_spec.min_guaranteed_stop_pips);
        let req_min_stop_distance_points = req_min_stop_distance_pips * instrument_spec.pip_scale;
        let current_stop_distance = (entry_price - adjusted_stop_loss).abs();

        if self.config.limited_risk_account && current_stop_distance < req_min_stop_distance_points
        {
            let old_stop = adjusted_stop_loss;
            // Widen the stop to just slightly over the guaranteed limit
            let safe_distance = req_min_stop_distance_points * 1.05; // 5% buffer

            if direction.to_lowercase() == "buy" {
                adjusted_stop_loss = entry_price - safe_distance;
            } else {
                adjusted_stop_loss = entry_price + safe_distance;
            }

            warning_note = Some(format!(
            "Guaranteed stop widened for {}: raw distance {:.5} < min allowed {:.5}. Shifted stop from {:.5} to {:.5}.",
            epic, current_stop_distance, req_min_stop_distance_points, old_stop, adjusted_stop_loss
        ));
            if let Some(ref note) = warning_note {
                info!("{}", note);
            }
        }

        // Validate take profit
        if take_profit <= 0.0 {
            let reason = "Take profit must be set and greater than 0".to_string();
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Check risk:reward ratio using adjusted stop
        let risk_distance = (entry_price - adjusted_stop_loss).abs();
        let reward_distance = (take_profit - entry_price).abs();

        if reward_distance == 0.0 {
            let reason = "Take profit must differ from entry price".to_string();
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }
        let risk_reward_ratio = reward_distance / risk_distance;
        if risk_reward_ratio < self.config.min_risk_reward {
            let reason = format!(
                "Risk:reward ratio ({:.2}) below minimum ({:.2})",
                risk_reward_ratio, self.config.min_risk_reward
            );
            warn!("{}", reason);
            return RiskVerdict::Rejected(reason);
        }

        // Layer 6: Position Sizing
        let instrument_spec = self.get_instrument_spec(epic);

        let _risk_amount = account_info.balance * self.config.max_risk_per_trade / 100.0;
        let _stop_distance_in_pips = (entry_price - stop_loss).abs() / instrument_spec.pip_scale;

        let raw_size = calculate_position_size(
            account_info.balance,
            self.config.max_risk_per_trade,
            entry_price,
            stop_loss,
            epic,
            &self.config.instrument_specs,
        );

        // Apply circuit breaker position size reduction
        let adjusted_size = raw_size * self.position_size_multiplier;

        // Scale down for concurrent positions: divide by max_positions_per_instrument
        // so total risk across all positions on this epic stays the same.
        let per_instrument_max = self.config.max_positions_per_instrument.max(1) as f64;
        let scaled_size = adjusted_size / per_instrument_max;

        // Clamp to instrument limits
        let final_size = scaled_size
            .max(instrument_spec.min_deal_size)
            .min(instrument_spec.max_deal_size);

        debug!(
            "Position sizing: raw={:.2}, multiplier={:.2}, per_instr_scale=1/{}, final={:.2}",
            raw_size, self.position_size_multiplier, per_instrument_max, final_size
        );

        // Final trailing stop distance logic:
        // 1. If strategy provided a specific distance, use it.
        // 2. Otherwise fall back to the initial stop-loss distance if trailing stops are globally enabled.
        let final_trailing_stop = if self.config.use_trailing_stop {
            Some(trailing_stop_distance.unwrap_or_else(|| (entry_price - adjusted_stop_loss).abs()))
        } else {
            None
        };

        let adjusted_trade = AdjustedTrade {
            epic: epic.to_string(),
            direction: direction.to_string(),
            size: final_size,
            stop_loss: adjusted_stop_loss,
            take_profit,
            trailing_stop_distance: final_trailing_stop,
            strategy: strategy.to_string(),
            warning: warning_note,
            order_type: None, // defaulted to MARKET; overridden to LIMIT in VOLATILE regime
            entry_level: None,
        };

        // Increment daily trade counter at approval time (before IG execution).
        // Conservative: counts against the daily limit even if the subsequent
        // network call to IG fails, preventing retry-storm behaviour.
        self.daily_trades += 1;

        info!(
            "Trade approved: {} {} @ {} (size={:.2}) [daily trades: {}/{}]",
            epic,
            direction,
            entry_price,
            final_size,
            self.daily_trades,
            self.config.max_daily_trades
        );

        RiskVerdict::Approved(adjusted_trade)
    }

    /// Check for correlated pairs that shouldn't be traded simultaneously
    fn check_correlated_pairs(
        &self,
        epic: &str,
        open_positions: &[OpenPosition],
    ) -> Result<(), String> {
        let correlations = self.get_correlations();

        if let Some(correlated) = correlations.get(epic) {
            for pos in open_positions {
                if correlated.contains(&pos.epic.as_str()) {
                    return Err(format!(
                        "Correlated pair already open: {} correlates with {}",
                        epic, pos.epic
                    ));
                }
            }
        }

        Ok(())
    }

    /// USD sign for the FX majors: +1 when a BUY of the pair is USD-long
    /// (USD is the base currency, e.g. USDJPY), -1 when a BUY is USD-short
    /// (USD is the quote currency, e.g. EURUSD). None for non-FX epics.
    /// Must stay in sync with FX_USD_SIGN in scripts/exposure_watchdog.sh.
    fn usd_sign(epic: &str) -> Option<i32> {
        match epic {
            "CS.D.USDJPY.CSD.IP" => Some(1),
            "CS.D.EURUSD.CSD.IP" | "CS.D.GBPUSD.CSD.IP" | "CS.D.AUDUSD.CSD.IP" => Some(-1),
            _ => None,
        }
    }

    /// Correlated-exposure caps (Phase 18, 2026-07-07). See RiskConfig docs.
    /// Cap A: max same-direction legs per instrument (default 2).
    /// Cap B: max net USD-direction legs across FX majors (default 3);
    /// exposure-reducing trades are always allowed.
    fn check_correlated_exposure(
        &self,
        epic: &str,
        direction: &str,
        open_positions: &[OpenPosition],
    ) -> Result<(), String> {
        // Cap A: same-instrument, same-direction stacking
        let max_same = self.config.max_same_direction_per_instrument;
        if max_same > 0 {
            let same_dir = open_positions
                .iter()
                .filter(|p| p.epic == epic && p.direction.eq_ignore_ascii_case(direction))
                .count();
            if same_dir >= max_same {
                return Err(format!(
                    "Correlated-exposure cap: {} already has {}/{} same-direction ({}) legs — pyramid rejected",
                    get_instrument_name(epic),
                    same_dir,
                    max_same,
                    direction
                ));
            }
        }

        // Cap B: net USD-direction exposure across the FX majors
        let max_net = self.config.max_net_usd_direction_legs as i32;
        if max_net > 0 {
            if let Some(cand_pair_sign) = Self::usd_sign(epic) {
                let dir_sign = |d: &str| if d.eq_ignore_ascii_case("buy") { 1 } else { -1 };
                let net: i32 = open_positions
                    .iter()
                    .filter_map(|p| Self::usd_sign(&p.epic).map(|s| s * dir_sign(&p.direction)))
                    .sum();
                let new_net = net + cand_pair_sign * dir_sign(direction);
                // Reject only trades that INCREASE net exposure beyond the cap.
                if new_net.abs() > max_net && new_net.abs() > net.abs() {
                    let dir_label = if new_net > 0 { "USD-long" } else { "USD-short" };
                    return Err(format!(
                        "Correlated-exposure cap: net {} across FX majors would reach {} legs (max {})",
                        dir_label,
                        new_net.abs(),
                        max_net
                    ));
                }
            }
        }

        Ok(())
    }

    /// Get map of epic to correlated pairs
    /// NOTE: These must match the actual epic codes in config/default.toml
    fn get_correlations(&self) -> HashMap<&'static str, Vec<&'static str>> {
        let mut correlations = HashMap::new();
        // Major USD pairs are correlated (EUR/USD ↔ GBP/USD move similarly)
        correlations.insert("CS.D.EURUSD.CSD.IP", vec!["CS.D.GBPUSD.CSD.IP"]);
        correlations.insert("CS.D.GBPUSD.CSD.IP", vec!["CS.D.EURUSD.CSD.IP"]);
        // JPY pairs
        correlations.insert("CS.D.USDJPY.CSD.IP", vec!["CS.D.EURJPY.CSD.IP"]);
        correlations.insert("CS.D.EURJPY.CSD.IP", vec!["CS.D.USDJPY.CSD.IP"]);
        // Metals (Gold ↔ Silver are heavily correlated)
        correlations.insert("CS.D.CFIGOLD.CFI.IP", vec!["CS.D.SILVUSD.CSD.IP"]);
        correlations.insert("CS.D.SILVUSD.CSD.IP", vec!["CS.D.CFIGOLD.CFI.IP"]);
        correlations
    }

    #[allow(dead_code)]
    pub fn record_trade_result(&mut self, pnl: f64) {
        self.daily_pnl += pnl;
        self.weekly_pnl += pnl;

        if pnl < 0.0 {
            self.consecutive_losses += 1;
            self.consecutive_wins = 0;
        } else if pnl > 0.0 {
            self.consecutive_wins += 1;
            self.consecutive_losses = 0;
        }

        // Update high watermark
        if self.daily_pnl > self.high_watermark {
            self.high_watermark = self.daily_pnl;
        }

        debug!(
            "Trade result recorded: PnL={:.2}, Daily PnL={:.2}, Consecutive losses={}",
            pnl, self.daily_pnl, self.consecutive_losses
        );

        // Check circuit breaker thresholds
        self.check_circuit_breaker();
    }

    #[allow(dead_code)]
    pub fn check_circuit_breaker(&mut self) {
        // If consecutive losses >= reduction threshold, halve position size
        if self.consecutive_losses >= self.config.circuit_breaker.consecutive_losses_reduce
            && !self.circuit_breaker_active
        {
            self.position_size_multiplier = 0.5;
            self.circuit_breaker_active = true;
            warn!("Circuit breaker REDUCE activated. Position size multiplier set to 0.5");
        }

        // If consecutive losses >= stop threshold, pause trading
        if self.consecutive_losses >= self.config.circuit_breaker.consecutive_losses_pause {
            self.is_paused = true;
            self.paused_until = Some(
                Utc::now()
                    + chrono::Duration::minutes(
                        self.config.circuit_breaker.pause_duration_mins as i64,
                    ),
            );
            warn!(
                "Circuit breaker STOP activated. Trading paused for {} minutes after {} consecutive losses",
                self.config.circuit_breaker.pause_duration_mins,
                self.consecutive_losses
            );
        }
    }

    #[allow(dead_code)]
    pub fn reset_daily(&mut self) {
        info!(
            "Resetting daily stats. Previous daily PnL: {:.2}, trades: {}",
            self.daily_pnl, self.daily_trades
        );

        self.daily_pnl = 0.0;
        self.daily_trades = 0;
        self.consecutive_losses = 0;
        self.consecutive_wins = 0;
        self.high_watermark = 0.0;
        self.circuit_breaker_active = false;
        self.position_size_multiplier = 1.0;
        self.is_paused = false;
        self.paused_until = None;
        self.last_reset = Utc::now();

        // Also check for weekly reset
        self.check_weekly_reset();

        info!("Daily stats reset");
    }

    /// Check if a new ISO week has started and reset weekly PnL
    fn check_weekly_reset(&mut self) {
        let now = Utc::now();
        if now.iso_week() != self.week_start.iso_week() || now.year() != self.week_start.year() {
            info!(
                "Weekly reset triggered. Previous weekly PnL: {:.2}",
                self.weekly_pnl
            );
            self.weekly_pnl = 0.0;
            self.week_start = now;
        }
    }

    #[allow(dead_code)]
    pub fn get_stats(&self) -> RiskStats {
        RiskStats {
            daily_pnl: self.daily_pnl,
            daily_trades: self.daily_trades,
            consecutive_losses: self.consecutive_losses,
            consecutive_wins: self.consecutive_wins,
            high_watermark: self.high_watermark,
            is_paused: self.is_paused,
            paused_until: self.paused_until,
            circuit_breaker_active: self.circuit_breaker_active,
            position_size_multiplier: self.position_size_multiplier,
        }
    }

    #[allow(dead_code)]
    pub fn pause_trading(&mut self, until: Option<DateTime<Utc>>) {
        self.is_paused = true;
        self.paused_until = until;
        info!("Trading paused until {:?}", until);
    }

    #[allow(dead_code)]
    pub fn resume_trading(&mut self) {
        self.is_paused = false;
        self.paused_until = None;
        info!("Trading resumed");
    }

    #[allow(dead_code)]
    pub fn config(&self) -> &RiskConfig {
        &self.config
    }

    /// M15 trade risk check — delegates to `check_trade()` which already applies
    /// the per-instrument scaling (1/max_positions_per_instrument). No extra halving
    /// since concurrent position scaling already manages per-trade risk.
    #[allow(clippy::too_many_arguments)]
    pub fn check_trade_m15(
        &mut self,
        epic: &str,
        direction: &str,
        entry_price: f64,
        stop_loss: f64,
        take_profit: f64,
        trailing_stop_distance: Option<f64>,
        account_info: &AccountInfo,
        open_positions: &[OpenPosition],
        strategy: &str,
    ) -> RiskVerdict {
        match self.check_trade(
            epic,
            direction,
            entry_price,
            stop_loss,
            take_profit,
            trailing_stop_distance,
            account_info,
            open_positions,
            strategy,
        ) {
            RiskVerdict::Approved(adjusted) => {
                info!(
                    "M15 trade approved: {} {} size={:.2}",
                    epic, direction, adjusted.size
                );
                RiskVerdict::Approved(adjusted)
            }
            rejected => rejected,
        }
    }

    pub fn get_instrument_spec(&self, epic: &str) -> InstrumentSpec {
        self.config
            .instrument_specs
            .get(epic)
            .cloned()
            .or_else(|| InstrumentSpec::from_epic_fallback(epic))
            .unwrap_or_else(|| InstrumentSpec {
                epic: epic.to_string(),
                min_deal_size: 0.1,
                max_deal_size: 100.0,
                pip_value: 10.0,
                pip_scale: 0.0001,
                contract_size: 1.0,
                margin_requirement_pct: 2.0,
                size_decimals: 2,
                min_guaranteed_stop_pips: 10.0,
            })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_risk_manager_creation() {
        let config = RiskConfig::default();
        let rm = RiskManager::new(config);
        assert_eq!(rm.daily_pnl, 0.0);
        assert_eq!(rm.daily_trades, 0);
    }

    #[test]
    fn test_trade_with_invalid_stop_loss() {
        let config = RiskConfig::default();
        let mut rm = RiskManager::new(config);
        let account = AccountInfo {
            balance: 10000.0,
            equity: 10000.0,
            available_margin: 5000.0,
        };

        let verdict = rm.check_trade(
            "CS.D.EURUSD.CFD",
            "buy",
            1.1000,
            0.0, // Invalid stop loss
            1.1100,
            None,
            &account,
            &[],
            "test",
        );

        match verdict {
            RiskVerdict::Rejected(_) => assert!(true),
            _ => panic!("Should have rejected trade"),
        }
    }

    #[test]
    fn test_circuit_breaker_activation() {
        let mut config = RiskConfig::default();
        config.circuit_breaker.consecutive_losses_reduce = 3;
        let mut rm = RiskManager::new(config);

        // Simulate 3 consecutive losses
        for _ in 0..3 {
            rm.record_trade_result(-100.0);
        }

        assert!(rm.is_paused);
        assert!(rm.paused_until.is_some());
    }

    #[test]
    fn test_daily_reset() {
        let config = RiskConfig::default();
        let mut rm = RiskManager::new(config);

        rm.daily_pnl = 500.0;
        rm.daily_trades = 5;
        rm.reset_daily();

        assert_eq!(rm.daily_pnl, 0.0);
        assert_eq!(rm.daily_trades, 0);
    }

    fn pos(epic: &str, direction: &str) -> OpenPosition {
        OpenPosition {
            epic: epic.to_string(),
            direction: direction.to_string(),
            size: 1.0,
            entry_price: 1.0,
            stop_loss: 0.9,
            take_profit: 1.2,
        }
    }

    #[test]
    fn test_same_direction_cap_blocks_third_leg() {
        let rm = RiskManager::new(RiskConfig::default()); // cap A default = 2
        let open = vec![
            pos("CS.D.EURUSD.CSD.IP", "buy"),
            pos("CS.D.EURUSD.CSD.IP", "BUY"), // case-insensitive match
        ];
        // 3rd same-direction leg on the same epic → rejected
        let err = rm
            .check_correlated_exposure("CS.D.EURUSD.CSD.IP", "BUY", &open)
            .unwrap_err();
        assert!(err.contains("same-direction"), "unexpected reason: {err}");
        // Opposite direction on the same epic is NOT capped by cap A
        // (net-USD cap: 2x EURUSD buy = net USD-short 2; a sell reduces → allowed)
        assert!(rm
            .check_correlated_exposure("CS.D.EURUSD.CSD.IP", "SELL", &open)
            .is_ok());
        // Second leg (only 1 open) is allowed
        assert!(rm
            .check_correlated_exposure("CS.D.EURUSD.CSD.IP", "BUY", &open[..1])
            .is_ok());
    }

    #[test]
    fn test_net_usd_cap_blocks_fourth_correlated_leg() {
        let rm = RiskManager::new(RiskConfig::default()); // cap B default = 3
                                                          // Friday 2026-07-03 book shape: USDJPY sell x2 + EURUSD buy x1 = net USD-short 3
        let open = vec![
            pos("CS.D.USDJPY.CSD.IP", "sell"),
            pos("CS.D.USDJPY.CSD.IP", "sell"),
            pos("CS.D.EURUSD.CSD.IP", "buy"),
        ];
        // Another USD-short leg (EURUSD buy → net 4) → rejected
        let err = rm
            .check_correlated_exposure("CS.D.EURUSD.CSD.IP", "BUY", &open)
            .unwrap_err();
        assert!(err.contains("net USD-short"), "unexpected reason: {err}");
        // GBPUSD buy is also USD-short → rejected too (cross-pair, not in old map)
        assert!(rm
            .check_correlated_exposure("CS.D.GBPUSD.CSD.IP", "BUY", &open)
            .is_err());
        // Exposure-REDUCING trade (EURUSD sell = USD-long) is always allowed
        assert!(rm
            .check_correlated_exposure("CS.D.EURUSD.CSD.IP", "SELL", &open)
            .is_ok());
        // Non-FX epic (GOLD) is not counted by cap B
        assert!(rm
            .check_correlated_exposure("CS.D.CFIGOLD.CFI.IP", "SELL", &open)
            .is_ok());
    }

    #[test]
    fn test_entry_disabled_epics_block_new_entries() {
        let mut config = RiskConfig::default();
        config.entry_disabled_epics = vec![
            "CS.D.EURUSD.CSD.IP".to_string(),
            "CS.D.USDJPY.CSD.IP".to_string(),
        ];
        let mut rm = RiskManager::new(config);
        let account = AccountInfo {
            balance: 10000.0,
            equity: 10000.0,
            available_margin: 5000.0,
        };
        // Suspended epic → rejected with the entry-disabled reason
        let verdict = rm.check_trade(
            "CS.D.EURUSD.CSD.IP",
            "buy",
            1.1000,
            1.0900,
            1.1300,
            None,
            &account,
            &[],
            "test",
        );
        match verdict {
            RiskVerdict::Rejected(reason) => {
                assert!(
                    reason.contains("Entry-disabled epic"),
                    "wrong reason: {reason}"
                )
            }
            _ => panic!("suspended epic should be rejected"),
        }
        // Non-listed epic must NOT hit the entry-disabled layer (may fail later
        // layers, but never with the entry-disabled reason)
        let verdict = rm.check_trade(
            "CS.D.CFIGOLD.CFI.IP",
            "buy",
            4000.0,
            3980.0,
            4060.0,
            None,
            &account,
            &[],
            "test",
        );
        if let RiskVerdict::Rejected(reason) = &verdict {
            assert!(
                !reason.contains("Entry-disabled epic"),
                "GOLD must not be entry-disabled: {reason}"
            );
        }
    }

    #[test]
    fn test_exposure_caps_disabled_when_zero() {
        let mut config = RiskConfig::default();
        config.max_same_direction_per_instrument = 0;
        config.max_net_usd_direction_legs = 0;
        let rm = RiskManager::new(config);
        let open = vec![
            pos("CS.D.USDJPY.CSD.IP", "sell"),
            pos("CS.D.USDJPY.CSD.IP", "sell"),
            pos("CS.D.USDJPY.CSD.IP", "sell"),
            pos("CS.D.EURUSD.CSD.IP", "buy"),
        ];
        assert!(rm
            .check_correlated_exposure("CS.D.USDJPY.CSD.IP", "SELL", &open)
            .is_ok());
    }
}

// ---------------------------------------------------------------------------
// Live economic calendar check
// ---------------------------------------------------------------------------

/// Read `data/economic_calendar.json` written by `scripts/fetch_calendar.py`.
///
/// Returns `Some(reason)` if the current UTC time falls within the blackout
/// window of any scheduled high-impact event. Returns `None` when:
///   - The calendar file does not exist (→ fall back to static macro_events)
///   - The `fetched_at` timestamp is more than 26 hours old (stale)
///   - No event overlaps the current time
///
/// The 26-hour stale threshold gives a full day of buffer even if the daily
/// cron job is delayed by up to 2 hours.
fn check_live_calendar(now_secs: i64) -> Option<String> {
    let raw = std::fs::read_to_string("data/economic_calendar.json").ok()?;
    let json: serde_json::Value = serde_json::from_str(&raw).ok()?;

    // Stale check: reject if fetched more than 26 hours ago
    let fetched_at = json["fetched_at"].as_str()?;
    let fetched_ts = chrono::DateTime::parse_from_rfc3339(fetched_at)
        .ok()?
        .timestamp();
    if now_secs - fetched_ts > 26 * 3600 {
        debug!(
            "Economic calendar is stale ({:.1}h old) — falling back to static blackouts",
            (now_secs - fetched_ts) as f64 / 3600.0
        );
        return None;
    }

    let events = json["events"].as_array()?;

    for event in events {
        let dt_str = event["datetime_utc"].as_str()?;
        let event_ts = chrono::DateTime::parse_from_rfc3339(dt_str)
            .ok()?
            .timestamp();
        let blackout_mins = event["blackout_mins"].as_u64().unwrap_or(30) as i64;
        let blackout_secs = blackout_mins * 60;

        let start = event_ts - blackout_secs;
        let end = event_ts + blackout_secs;

        if now_secs >= start && now_secs < end {
            let title = event["title"].as_str().unwrap_or("unknown");
            let country = event["country"].as_str().unwrap_or("?");
            let now_utc = chrono::Utc::now();
            return Some(format!(
                "Live calendar blackout: [{country}] {title} at {dt_str} ±{blackout_mins}min (now {:02}:{:02} UTC)",
                now_utc.hour(), now_utc.minute(),
            ));
        }
    }

    None
}
