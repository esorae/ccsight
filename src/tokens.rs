//! Token counts of one request or many, and the fold that sums them.

use crate::domain::Usage;

/// Speeds with a rate; any other marks its aggregate's cost unknown.
pub(super) const RATED_SPEEDS: &[&str] = &["standard", "fast"];

pub(crate) fn is_unrated_speed(speed: Option<&str>) -> bool {
    speed.is_some_and(|s| !RATED_SPEEDS.contains(&s))
}

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct TokenStats {
    pub input_tokens: u64,
    pub output_tokens: u64,
    /// Sum of 5m + 1h cache writes. Kept as a single field so existing UI /
    /// MCP / aggregation code that reads "cache creation tokens" stays
    /// correct. Cost math uses the per-TTL split below.
    pub cache_creation_tokens: u64,
    pub cache_read_tokens: u64,
    /// 5-minute TTL portion of `cache_creation_tokens`. Billed at 1.25x
    /// base input. Default 0 lets old cache files deserialize cleanly.
    #[serde(default)]
    pub cache_creation_5m_tokens: u64,
    /// 1-hour TTL portion of `cache_creation_tokens`. Billed at 2x base
    /// input. Claude subscription users (Pro/Max/Team) get this TTL by
    /// default, so on real data this is typically the larger half.
    #[serde(default)]
    pub cache_creation_1h_tokens: u64,

    /// Sticky across the fold: one flagged message makes the whole
    /// aggregate's cost unknown.
    #[serde(default)]
    pub non_standard_speed: bool,
}

impl TokenStats {
    pub fn work_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens
    }

    pub fn all_tokens(&self) -> u64 {
        self.input_tokens + self.output_tokens + self.cache_creation_tokens + self.cache_read_tokens
    }

    /// Share of input served from cache, the one definition every surface
    /// shows: reads over all input — reads, writes and uncached alike, as
    /// Claude Code's own prompt-cache hit ratio counts it. `None` with no input.
    pub fn cache_hit_pct(&self) -> Option<f64> {
        let input = self.input_tokens + self.cache_read_tokens + self.cache_creation_tokens;
        (input > 0).then(|| self.cache_read_tokens as f64 / input as f64 * 100.0)
    }

    pub fn add(&mut self, usage: &Usage) {
        self.non_standard_speed |= is_unrated_speed(usage.speed.as_deref());
        self.input_tokens += usage.input_tokens;
        self.output_tokens += usage.output_tokens;
        self.cache_read_tokens += usage.cache_read_input_tokens;
        // The column sums the same split the cost prices: a flat field that
        // disagrees with the breakdown would show tokens the cost never saw.
        // No breakdown, or an empty one, leaves the flat aggregate as 5m TTL
        // (the Anthropic API default).
        let (m5, h1) = usage
            .cache_creation
            .as_ref()
            .map(|cc| (cc.ephemeral_5m_input_tokens, cc.ephemeral_1h_input_tokens))
            .filter(|&(m5, h1)| m5 + h1 > 0)
            .unwrap_or((usage.cache_creation_input_tokens, 0));
        self.cache_creation_5m_tokens += m5;
        self.cache_creation_1h_tokens += h1;
        self.cache_creation_tokens += m5 + h1;
    }

    /// Fold another already-aggregated `TokenStats` into this one. The single
    /// home for combining two token counts — a new token field is added here
    /// only, instead of in every per-field fold site.
    pub fn merge(&mut self, other: &TokenStats) {
        self.non_standard_speed |= other.non_standard_speed;
        self.input_tokens += other.input_tokens;
        self.output_tokens += other.output_tokens;
        self.cache_creation_tokens += other.cache_creation_tokens;
        self.cache_read_tokens += other.cache_read_tokens;
        self.cache_creation_5m_tokens += other.cache_creation_5m_tokens;
        self.cache_creation_1h_tokens += other.cache_creation_1h_tokens;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn test_token_stats_add_from_usage() {
        let mut stats = TokenStats::default();
        let usage = Usage {
            input_tokens: 100,
            output_tokens: 50,
            cache_creation_input_tokens: 20,
            cache_read_input_tokens: 30,
            service_tier: None,
            cache_creation: None,
            speed: None,
            iterations: Vec::new(),
        };
        stats.add(&usage);

        assert_eq!(stats.input_tokens, 100);
        assert_eq!(stats.output_tokens, 50);
        assert_eq!(stats.cache_creation_tokens, 20);
        assert_eq!(stats.cache_read_tokens, 30);
        assert_eq!(stats.all_tokens(), 200);
    }

    // The cache-write column and the cost read the same split, so a usage
    // whose flat field disagrees with its breakdown cannot price tokens the
    // column does not show.
    #[test]
    fn the_cache_write_column_counts_what_the_cost_prices() {
        let usage = |flat: u64, split: Option<(u64, u64)>| Usage {
            input_tokens: 0,
            output_tokens: 0,
            cache_creation_input_tokens: flat,
            cache_read_input_tokens: 0,
            service_tier: None,
            cache_creation: split.map(|(m5, h1)| crate::domain::CacheCreationBreakdown {
                ephemeral_5m_input_tokens: m5,
                ephemeral_1h_input_tokens: h1,
            }),
            speed: None,
            iterations: Vec::new(),
        };
        for (flat, split, want) in [
            (0, Some((0, 900)), (900, 0, 900)),
            (100, Some((60, 60)), (120, 60, 60)),
            (100, Some((100, 0)), (100, 100, 0)),
            (100, Some((0, 0)), (100, 100, 0)),
            (100, None, (100, 100, 0)),
        ] {
            let mut t = TokenStats::default();
            t.add(&usage(flat, split));
            let got = (
                t.cache_creation_tokens,
                t.cache_creation_5m_tokens,
                t.cache_creation_1h_tokens,
            );
            assert_eq!(got, want, "flat {flat}, split {split:?}");
        }
    }

    #[test]
    fn test_token_stats_add_accumulates() {
        let mut stats = TokenStats::default();
        let usage1 = Usage {
            input_tokens: 100,
            output_tokens: 50,
            cache_creation_input_tokens: 20,
            cache_read_input_tokens: 30,
            service_tier: None,
            cache_creation: None,
            speed: None,
            iterations: Vec::new(),
        };
        let usage2 = Usage {
            input_tokens: 200,
            output_tokens: 100,
            cache_creation_input_tokens: 40,
            cache_read_input_tokens: 60,
            service_tier: None,
            cache_creation: None,
            speed: None,
            iterations: Vec::new(),
        };
        stats.add(&usage1);
        stats.add(&usage2);

        assert_eq!(stats.all_tokens(), 600);
    }

    // ─── Adoption / tool_sessions counters ───────────────────────────────────
}
