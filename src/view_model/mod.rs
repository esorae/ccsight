//! What a screen lists and where its rows fall, derived from `AppState`.
//! The draw (`ui`) and the input handlers (`handlers`) both read it, so a
//! count the keys scroll within is the count the screen shows.

pub(crate) mod daily;
pub(crate) mod dashboard;
pub(crate) mod live;
pub(crate) mod projects;
pub(crate) mod session;

use crate::aggregator::SessionInfo;

/// The first line to show so a cursor row (`top`, `height` lines) stays whole
/// in a `visible`-line view, moving `scroll` only when the row leaves it — a
/// list cursor's Vim `scrolloff`. With `at_head`, a first row that fits under
/// the content above it shows that content too.
pub(crate) fn follow_row(
    scroll: usize,
    top: usize,
    height: usize,
    visible: usize,
    at_head: bool,
) -> usize {
    let bottom = top + height;
    if at_head && bottom <= visible {
        0
    } else if top < scroll {
        top
    } else if bottom > scroll + visible {
        bottom.saturating_sub(visible)
    } else {
        scroll
    }
}

/// A session's displayed title: the shared `session_titles` cache (single
/// source, updated on rename) first, else the slice's own `display_title` for a
/// session not yet in the cache. Takes the map (not `&AppState`) so it borrows
/// one field and composes inside closures that also iterate the groups.
pub(crate) fn resolved_title<'a>(
    titles: &'a std::collections::HashMap<std::path::PathBuf, String>,
    s: &'a SessionInfo,
) -> Option<&'a str> {
    let cached = titles.get(&s.file_path).map(String::as_str);
    // A title the user set wins: on disk (`custom_title`), or a rename only the
    // cache holds so far (it then differs from the slice's own title).
    let user_named =
        s.custom_title.is_some() || cached.is_some_and(|t| Some(t) != s.display_title());
    // Otherwise ccsight's own generation calls keep their row but not their
    // prompt: the prompt text as a title reads like the user's work.
    if !user_named && let Some(label) = s.ccsight_generated() {
        return Some(label);
    }
    cached.or_else(|| s.display_title())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_rename_of_a_ccsight_generated_session_shows_the_new_name() {
        let mut s = crate::test_helpers::helpers::make_session("p", None, None);
        let (prompt, label) = crate::aggregator::GENERATED_PROMPTS[0];
        s.first_user_message = Some(format!("{prompt} …"));
        let own = s.display_title().map(str::to_string);
        let mut titles = std::collections::HashMap::new();
        if let Some(t) = &own {
            titles.insert(s.file_path.clone(), t.clone());
        }
        assert_eq!(
            resolved_title(&titles, &s),
            Some(label),
            "unrenamed keeps its label"
        );
        titles.insert(s.file_path.clone(), "my name".to_string());
        assert_eq!(
            resolved_title(&titles, &s),
            Some("my name"),
            "the rename was hidden"
        );
    }

    // The view moves only when the cursor row leaves it, and then just far
    // enough to show the row whole; a first row brings the content above it
    // back only when both fit.
    #[test]
    fn follow_row_moves_the_view_only_when_the_row_leaves_it() {
        assert_eq!(follow_row(5, 7, 1, 10, false), 5, "in view: stays");
        assert_eq!(follow_row(5, 3, 1, 10, false), 3, "above: row at the top");
        assert_eq!(
            follow_row(5, 15, 2, 10, false),
            7,
            "below: row at the bottom"
        );
        assert_eq!(follow_row(5, 14, 2, 10, false), 6, "half out: whole row in");
        assert_eq!(follow_row(5, 8, 2, 10, true), 0, "a first row that fits");
        assert_eq!(
            follow_row(0, 12, 2, 10, true),
            4,
            "a first row below the fold"
        );
    }

    #[test]
    fn resolved_title_prefers_cache_over_slice() {
        // Rename updates only the single-source cache, so it must win over the
        // slice's own title; a cache miss falls back to the slice for sessions
        // not yet aggregated into the map.
        let mut s = crate::test_helpers::helpers::make_session_with_tokens("p", 1, 1, "m");
        s.custom_title = Some("slice-old".to_string());
        let mut titles = std::collections::HashMap::new();
        assert_eq!(
            resolved_title(&titles, &s),
            Some("slice-old"),
            "miss -> slice"
        );
        titles.insert(s.file_path.clone(), "cache-new".to_string());
        assert_eq!(
            resolved_title(&titles, &s),
            Some("cache-new"),
            "hit -> cache"
        );
    }
}
