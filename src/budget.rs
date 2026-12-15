use crate::tokens::{PricingTable, estimate_cost_usd_detailed};

#[derive(Debug, Clone, PartialEq)]
pub enum AlertLevel {
    None,
    SoftThresholdCrossed { pct: f64, spent: f64, budget: f64 },
    BudgetExceeded { spent: f64, budget: f64 },
}

/// Per-turn usage detail. `input_tokens` is the non-cached input count;
/// cached tokens are tracked separately so cost can be estimated honestly.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TurnUsage {
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_creation_tokens: u64,
    pub output_tokens: u64,
}

/// Tracks single-session tokens, bloat savings, and soft USD spend alerts.
#[derive(Debug, Clone)]
pub struct SpendTracker {
    pub budget_usd: f64,
    pub warn_ratio: f64,
    pub pricing: PricingTable,
    pub total_input_tokens: u64,
    pub total_cache_read_tokens: u64,
    pub total_cache_creation_tokens: u64,
    pub total_output_tokens: u64,
    pub total_bloat_tokens: u64,
    pub total_saved_tokens: u64,
    pub total_usd: f64,
    pub turns: usize,
    warned_soft: bool,
}

impl SpendTracker {
    pub fn new(budget_usd: f64, warn_ratio: f64, pricing: PricingTable) -> Self {
        Self {
            budget_usd: budget_usd.max(0.0),
            warn_ratio: warn_ratio.clamp(0.1, 1.0),
            pricing,
            total_input_tokens: 0,
            total_cache_read_tokens: 0,
            total_cache_creation_tokens: 0,
            total_output_tokens: 0,
            total_bloat_tokens: 0,
            total_saved_tokens: 0,
            total_usd: 0.0,
            turns: 0,
            warned_soft: false,
        }
    }

    pub fn total_tokens(&self) -> u64 {
        self.total_input_tokens
            + self.total_cache_read_tokens
            + self.total_cache_creation_tokens
            + self.total_output_tokens
    }

    pub fn record_turn(
        &mut self,
        model: &str,
        usage: TurnUsage,
        bloat_tokens: u64,
        saved_tokens: u64,
    ) -> (f64, AlertLevel) {
        let turn_usd = estimate_cost_usd_detailed(
            &self.pricing,
            model,
            usage.input_tokens,
            usage.cache_read_tokens,
            usage.cache_creation_tokens,
            usage.output_tokens,
        );
        self.total_input_tokens += usage.input_tokens;
        self.total_cache_read_tokens += usage.cache_read_tokens;
        self.total_cache_creation_tokens += usage.cache_creation_tokens;
        self.total_output_tokens += usage.output_tokens;
        self.total_bloat_tokens += bloat_tokens;
        self.total_saved_tokens += saved_tokens;
        self.total_usd += turn_usd;
        self.turns += 1;

        let alert = if self.budget_usd > 0.0 && self.total_usd >= self.budget_usd {
            self.warned_soft = true;
            AlertLevel::BudgetExceeded {
                spent: self.total_usd,
                budget: self.budget_usd,
            }
        } else if self.budget_usd > 0.0
            && !self.warned_soft
            && (self.total_usd / self.budget_usd) >= self.warn_ratio
        {
            self.warned_soft = true;
            AlertLevel::SoftThresholdCrossed {
                pct: (self.total_usd / self.budget_usd) * 100.0,
                spent: self.total_usd,
                budget: self.budget_usd,
            }
        } else {
            AlertLevel::None
        };

        (turn_usd, alert)
    }

    /// Plain-text status bar (`Tokens: 797 · Saved: 142 · Budget: ~$0.0024/$0.50`).
    /// All USD values are estimates, not invoice data.
    pub fn format_status_bar(&self) -> String {
        let pct = if self.budget_usd > 0.0 {
            (self.total_usd / self.budget_usd) * 100.0
        } else {
            0.0
        };
        format!(
            "Turn {} · Tokens: {} (in {} / out {}) · Bloat: {} · Saved: {} · Budget: ~${:.4}/${:.2} ({:.1}%)",
            self.turns,
            self.total_tokens(),
            self.total_input_tokens
                + self.total_cache_read_tokens
                + self.total_cache_creation_tokens,
            self.total_output_tokens,
            self.total_bloat_tokens,
            self.total_saved_tokens,
            self.total_usd,
            self.budget_usd,
            pct
        )
    }

    /// ANSI-styled live terminal status bar + optional soft spend warning banner.
    /// All USD values are estimates, not invoice data.
    pub fn format_terminal_update(&self, alert: &AlertLevel) -> String {
        let bar = self.format_status_bar();
        let color = if self.budget_usd > 0.0 && self.total_usd >= self.budget_usd {
            "\x1b[1;31m" // bold crimson
        } else if self.budget_usd > 0.0 && (self.total_usd / self.budget_usd) >= self.warn_ratio {
            "\x1b[1;33m" // bold amber
        } else {
            "\x1b[36m" // cyan
        };

        let mut out = format!("{color}▎ {bar}\x1b[0m");
        match alert {
            AlertLevel::SoftThresholdCrossed { pct, spent, budget } => {
                out.push_str(&format!(
                    "\n\x1b[1;33m⚠ SOFT SPEND ALERT: Session reached {pct:.1}% of budget (~${spent:.4} / ${budget:.2}, estimate). Consider starting a fresh thread or enabling --compress only when context is wasteful.\x1b[0m"
                ));
            }
            AlertLevel::BudgetExceeded { spent, budget } => {
                out.push_str(&format!(
                    "\n\x1b[1;31m🚨 BUDGET THRESHOLD EXCEEDED: Spent ~${spent:.4} vs soft cap ~${budget:.2} (soft alert only — estimate, request was not blocked).\x1b[0m"
                ));
            }
            AlertLevel::None => {}
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tokens::PricingTable;

    #[test]
    fn fires_soft_alert_at_threshold_and_exceeded_at_cap() {
        let mut tracker = SpendTracker::new(0.50, 0.80, PricingTable::builtin());

        // ~0.30 USD (100k input on sonnet @ $3/M) -> below 80%
        let (c1, a1) = tracker.record_turn(
            "claude-sonnet-4-6",
            TurnUsage {
                input_tokens: 100_000,
                ..TurnUsage::default()
            },
            12_000,
            8_000,
        );
        assert!((c1 - 0.30).abs() < 1e-6);
        assert_eq!(a1, AlertLevel::None);

        // +0.15 USD -> total $0.45 (90% of $0.50) -> SoftThresholdCrossed
        let (_c2, a2) = tracker.record_turn(
            "claude-sonnet-4-6",
            TurnUsage {
                input_tokens: 50_000,
                ..TurnUsage::default()
            },
            5_000,
            3_000,
        );
        assert!(matches!(a2, AlertLevel::SoftThresholdCrossed { .. }));

        // +0.10 USD -> total $0.55 (>= $0.50) -> BudgetExceeded
        let (_c3, a3) = tracker.record_turn(
            "claude-sonnet-4-6",
            TurnUsage {
                output_tokens: 6_667,
                ..TurnUsage::default()
            },
            0,
            0,
        );
        assert!(matches!(a3, AlertLevel::BudgetExceeded { .. }));

        let bar = tracker.format_status_bar();
        assert!(bar.contains("Tokens:"));
        assert!(bar.contains("Budget:"));
    }

    #[test]
    fn spend_hitting_exactly_100_percent_of_budget_fires_budget_exceeded() {
        // Sonnet input is $3/M, so 500k input tokens cost exactly $1.50;
        // two such turns land on exactly $3.00 (100% of budget), with no
        // floating-point drift past the cap.
        let mut tracker = SpendTracker::new(3.00, 0.80, PricingTable::builtin());

        let (c1, a1) = tracker.record_turn(
            "claude-sonnet-4-6",
            TurnUsage {
                input_tokens: 500_000,
                ..TurnUsage::default()
            },
            0,
            0,
        );
        assert!((c1 - 1.50).abs() < 1e-9);
        assert_eq!(a1, AlertLevel::None);
        assert!((tracker.total_usd - 1.50).abs() < 1e-9);

        let (c2, a2) = tracker.record_turn(
            "claude-sonnet-4-6",
            TurnUsage {
                input_tokens: 500_000,
                ..TurnUsage::default()
            },
            0,
            0,
        );
        assert!((c2 - 1.50).abs() < 1e-9);
        assert_eq!(tracker.total_usd, tracker.budget_usd);
        assert_eq!(
            a2,
            AlertLevel::BudgetExceeded {
                spent: 3.00,
                budget: 3.00,
            }
        );

        let bar = tracker.format_status_bar();
        assert!(bar.contains("(100.0%)"), "status bar: {bar}");
        assert!(
            tracker
                .format_terminal_update(&a2)
                .contains("BUDGET THRESHOLD EXCEEDED")
        );
    }

    #[test]
    fn cache_tokens_are_priced_separately() {
        let mut tracker = SpendTracker::new(1.00, 0.80, PricingTable::builtin());
        let (turn_usd, _a) = tracker.record_turn(
            "claude-sonnet-4-6",
            TurnUsage {
                input_tokens: 1_000_000,
                cache_read_tokens: 500_000,
                ..TurnUsage::default()
            },
            0,
            0,
        );
        // 3.00 (input) + 0.15 (cached read @ 0.3/M) = 3.15
        assert!((turn_usd - 3.15).abs() < 1e-6);
    }
}
