//! Chart glyphs shared by every view: block ramps, sparklines, hourly bars.

/// Block characters used by every header sparkline so trend rows across
/// popups share the same visual vocabulary. Index 0 (`·`) is the dedicated
/// "no activity" glyph — visually distinct from the `▁..█` non-zero ramp so
/// zero days never get mistaken for the lowest non-zero bucket.
pub(crate) const SPARK_CHARS: [char; 9] = ['·', '▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];

/// The non-zero ramp alone, lowest to full, for bars and graphs whose zero
/// cell is a blank.
pub(crate) const BLOCK_RAMP: &[char] = SPARK_CHARS.split_at(1).1;

/// Render a trailing-N-day sparkline of `value_for_date(d)` ending at `today`.
/// The bucket is normalised against the window's max so visual scale is
/// independent of the absolute magnitude. Days with zero value render as `SPARK_CHARS[0]`.
pub(crate) fn render_spark_line<F>(
    today: chrono::NaiveDate,
    days: usize,
    mut value_for: F,
) -> String
where
    F: FnMut(chrono::NaiveDate) -> f64,
{
    let values: Vec<f64> = (0..days)
        .rev()
        .map(|offset| {
            let date = today - chrono::Duration::days(offset as i64);
            value_for(date).max(0.0)
        })
        .collect();
    let max = values.iter().copied().fold(0.0f64, f64::max).max(1e-9);
    values
        .iter()
        .map(|v| {
            if *v <= 0.0 {
                SPARK_CHARS[0]
            } else {
                let ratio = v / max;
                let idx = ((ratio * (SPARK_CHARS.len() - 1) as f64).round() as usize)
                    .clamp(1, SPARK_CHARS.len() - 1);
                SPARK_CHARS[idx]
            }
        })
        .collect()
}

/// Row `row` (0 = bottom) of a 24-column vertical bar chart `height` rows
/// tall. The top cell of each bar takes an eighth-block so heights between
/// rows still read.
pub(crate) fn hourly_bar_row(
    hourly: &std::collections::HashMap<u8, u64>,
    max: u64,
    row: usize,
    height: usize,
) -> String {
    let step = 1.0 / height as f64;
    let threshold = (row as f64 + 0.5) * step;
    (0..24u8)
        .map(|hour| {
            let ratio = hourly.get(&hour).copied().unwrap_or(0) as f64 / max.max(1) as f64;
            if ratio >= threshold {
                BLOCK_RAMP[BLOCK_RAMP.len() - 1]
            } else if ratio >= threshold - step && ratio > 0.0 {
                let sub_level = ((ratio - (threshold - step)) * height as f64 * 8.0) as usize;
                BLOCK_RAMP[sub_level.min(BLOCK_RAMP.len() - 1)]
            } else {
                ' '
            }
        })
        .collect()
}

#[cfg(test)]
mod tests {
    #[test]
    fn spark_line_renders_zero_as_empty_bucket() {
        use chrono::NaiveDate;
        let today = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        let line = super::render_spark_line(today, 5, |_| 0.0);
        // All five days should be the empty-bucket glyph.
        assert_eq!(line, "·····");
    }

    #[test]
    fn spark_line_normalises_to_window_max() {
        use chrono::NaiveDate;
        let today = NaiveDate::from_ymd_opt(2026, 1, 10).unwrap(); // lint-ok: date-literal
        // Two days: one with the peak value, one with half. The peak must
        // render as `█` and the half-value strictly below it.
        let _half = today - chrono::Duration::days(1);
        let line = super::render_spark_line(today, 2, |d| if d == today { 100.0 } else { 50.0 });
        let chars: Vec<char> = line.chars().collect();
        assert_eq!(chars.len(), 2);
        assert_eq!(chars[1], '█', "peak day renders as full block");
        assert!(chars[0] < chars[1], "half-value renders strictly shorter");
    }
}
