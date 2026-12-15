//! 笔记窗口用到的纯格式化逻辑：标题截断、相对时间、错误码文案。
//!
//! 按项目规则，这里零 `gpui` 依赖——可单独测试，视图只消费结果。

use std::time::{SystemTime, UNIX_EPOCH};

use crossh_core::i18n::text;
use crossh_note::MAX_CONTENT_BYTES;

/// 笔记标题：取首行并按字符截断到 `max` 个字符，超长时补省略号。
///
/// 旧实现用 `.chars().take(30)` 硬砍，两条都叫「会议纪要第…」的笔记在列表里
/// 无法区分。`max` 按字符计（不是字节），故中文不会被砍成半个字。
pub fn note_title(content: &str, max: usize) -> String {
    let first_line = content.lines().next().unwrap_or("").trim();
    if first_line.is_empty() {
        return text("note.list.empty_note");
    }
    if first_line.chars().count() <= max {
        return first_line.to_string();
    }
    let kept: String = first_line.chars().take(max.saturating_sub(1)).collect();
    format!("{kept}…")
}

/// 搜索结果片段：命中的首行（过长时取命中附近的窗口）+ 命中区间在片段内的字节范围。
#[derive(Debug, PartialEq, Eq)]
pub struct SearchSnippet {
    pub text: String,
    /// 命中区间 `[start, end)`，是 `text` 的字节偏移（渲染侧据此高亮 span）。
    pub match_range: std::ops::Range<usize>,
}

/// 笔记正文里第一行包含查询词的行用作搜索结果片段；无命中/空查询返回 `None`。
///
/// 匹配大小写不敏感（与存储层一致）；超长行只保留命中附近约 60 字窗口并加省略号，
/// 否则整行渲染、命中又被列表宽度裁掉，结果行反而看不到要点。
pub fn search_snippet(content: &str, query: &str) -> Option<SearchSnippet> {
    let query = query.trim();
    if query.is_empty() {
        return None;
    }
    const SNIPPET_MAX_CHARS: usize = 60;
    for line in content.lines() {
        let Some((start, end)) = find_case_insensitive(line, query) else {
            continue;
        };
        // 先裁首尾空白，区间跟着平移（区间完全落在空白里不可能：查询非空且不含首尾空白，
        // 命中必然由非空白字符组成）。
        let trimmed = line.trim();
        let lead = line.len() - line.trim_start().len();
        let (start, end) = (start - lead, end - lead);
        let char_starts: Vec<usize> = trimmed.char_indices().map(|(i, _)| i).collect();
        let total = char_starts.len();
        if total <= SNIPPET_MAX_CHARS {
            return Some(SearchSnippet {
                text: trimmed.to_string(),
                match_range: start..end,
            });
        }
        let match_char = char_starts
            .iter()
            .position(|&i| i >= start)
            .unwrap_or(total - 1);
        let window_start = match_char
            .saturating_sub(20)
            .min(total.saturating_sub(SNIPPET_MAX_CHARS));
        let window_end = (window_start + SNIPPET_MAX_CHARS).min(total);
        let byte_at = |char_ix: usize| -> usize {
            char_starts.get(char_ix).copied().unwrap_or(trimmed.len())
        };
        let mut text = String::new();
        if window_start > 0 {
            text.push('…');
        }
        let prefix_len = text.len();
        text.push_str(&trimmed[byte_at(window_start)..byte_at(window_end)]);
        if window_end < total {
            text.push('…');
        }
        let match_start = prefix_len + (start - byte_at(window_start));
        return Some(SearchSnippet {
            match_range: match_start..match_start + (end - start),
            text,
        });
    }
    None
}

/// 大小写不敏感子串查找，返回字节区间。逐字符滑动比较（查询通常很短，
/// 且只对可见行调用），避免小写化后字节长变化导致的区间错位。
fn find_case_insensitive(haystack: &str, needle: &str) -> Option<(usize, usize)> {
    if needle.is_empty() || needle.len() > haystack.len() {
        return None;
    }
    let needle_chars: Vec<char> = needle.chars().collect();
    let starts: Vec<usize> = haystack.char_indices().map(|(i, _)| i).collect();
    let hay_chars: Vec<char> = haystack.chars().collect();
    'outer: for i in 0..=hay_chars.len().saturating_sub(needle_chars.len()) {
        for (j, &want) in needle_chars.iter().enumerate() {
            if !hay_chars[i + j].eq_ignore_ascii_case(&want) && hay_chars[i + j] != want {
                continue 'outer;
            }
        }
        let start = starts[i];
        let end = starts
            .get(i + needle_chars.len())
            .copied()
            .unwrap_or(haystack.len());
        return Some((start, end));
    }
    None
}

/// 存储层的错误码 -> 面向用户的原因（文案随 locale）。
/// 未知错误码原样透出（含 SQLite 原文），便于用户截图反馈时定位。
pub fn persist_error_message(code: &str) -> String {
    match code {
        // 超限的文案按 MiB 说（参数就是 `MAX_CONTENT_BYTES / (1024 * 1024)`）：
        // 存储层卡的是 1024*1024 字节，写成 MB 会与“写进 1,100,000 字节仍被拒”对不上。
        "content_too_large" => rust_i18n::t!(
            "note.error.too_large",
            mb = MAX_CONTENT_BYTES / (1024 * 1024)
        )
        .to_string(),
        "empty_content" => text("note.error.empty_content"),
        // 存储层对「目标行不存在或已软删」统一返回 `not_found`：另一个窗口/实例
        // 已经把这篇文章删了。直说原因，否则用户只看到「保存失败：not_found」。
        "not_found" => text("note.error.note_deleted"),
        other => rust_i18n::t!("note.error.save_failed", error = other).to_string(),
    }
}

/// 列表第二行的时间：近似相对时间，超 30 天回退为日期。
/// 只用 std（unix 秒时间戳），不引入新依赖；非法/未来时间戳显示「未知时间」。
pub fn format_note_time(updated_at: i64) -> String {
    if updated_at <= 0 {
        return text("note.time.unknown");
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    let diff = now - updated_at;
    if diff < 0 {
        return text("note.time.unknown");
    }
    if diff < 60 {
        text("note.time.just_now")
    } else if diff < 3600 {
        rust_i18n::t!("note.time.minutes_ago", count = diff / 60).to_string()
    } else if diff < 86400 {
        rust_i18n::t!("note.time.hours_ago", count = diff / 3600).to_string()
    } else if diff < 2 * 86400 {
        text("note.time.yesterday")
    } else if diff < 30 * 86400 {
        rust_i18n::t!("note.time.days_ago", count = diff / 86400).to_string()
    } else {
        format_note_datetime(updated_at)
    }
}

/// 超过 30 天的旧笔记显示 `yyyy-MM-dd HH:mm`（UTC）。
fn format_note_datetime(ts: i64) -> String {
    let days = ts.div_euclid(86400);
    let secs = ts.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        year,
        month,
        day,
        secs / 3600,
        (secs % 3600) / 60
    )
}

/// 天数转年月日（Howard Hinnant civil_from_days，1970-01-01 为第 0 天）。
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z.rem_euclid(146097);
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (if m <= 2 { y + 1 } else { y }, m as u32, d as u32)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::expected;

    #[test]
    fn note_title_truncates_by_char_with_ellipsis() {
        // 短标题原样返回。
        assert_eq!(note_title("hello", 30), "hello");
        // 恰好等于上限不加省略号。
        assert_eq!(note_title("abcde", 5), "abcde");
        // 超长补省略号，总长等于上限。
        let long = "a".repeat(50);
        let cut = note_title(&long, 30);
        assert_eq!(cut.chars().count(), 30);
        assert!(cut.ends_with('…'));
        // 多行只取首行。
        assert_eq!(note_title("first\nsecond", 30), "first");
        // 中文按字符计，不切坏 UTF-8。max=10 -> 保留 9 字 + 省略号。
        let cjk = "笔记".repeat(20);
        let cut = note_title(&cjk, 10);
        assert_eq!(cut.chars().count(), 10);
        assert_eq!(cut, "笔记笔记笔记笔记笔…");
        // 全空/首行空白回退到占位。
        assert_eq!(note_title("", 30), expected("note.list.empty_note"));
        assert_eq!(
            note_title("   \nreal", 30),
            expected("note.list.empty_note")
        );
        // 上限为 0 不 panic。
        assert_eq!(note_title("abc", 0), "…");
    }

    #[test]
    fn search_snippet_finds_first_matching_line_case_insensitively() {
        // 深正文命中：取第一行含查询词的行，区间指向原文命中处（保留原文大小写）。
        let snippet = search_snippet(
            "title line\nbody has Meeting notes here\nlater Meeting",
            "meeting",
        )
        .expect("snippet");
        assert_eq!(snippet.text, "body has Meeting notes here");
        assert_eq!(&snippet.text[snippet.match_range.clone()], "Meeting");
        // 查询带首尾空白按 trim 后匹配；空查询/无命中返回 None。
        assert!(search_snippet("abc", "  bc ").is_some());
        assert_eq!(search_snippet("abc", ""), None);
        assert_eq!(search_snippet("abc", "   "), None);
        assert_eq!(search_snippet("abc", "zzz"), None);
        assert_eq!(search_snippet("", "abc"), None);
        // 中文按字符命中，区间是字节偏移且落在字符边界上。
        let snippet = search_snippet("第一行\n买牛奶和面包", "牛奶").expect("snippet");
        assert_eq!(&snippet.text[snippet.match_range.clone()], "牛奶");
    }

    #[test]
    fn search_snippet_windows_long_lines_around_match() {
        let line = format!("{}needle{}", "a".repeat(100), "b".repeat(100));
        let snippet = search_snippet(&line, "NEEDLE").expect("snippet");
        assert!(
            snippet.text.starts_with('…'),
            "前截断应加省略号：{snippet:?}"
        );
        assert!(snippet.text.ends_with('…'), "后截断应加省略号：{snippet:?}");
        assert!(
            snippet.text.chars().count() <= 62,
            "窗口应收窄：{snippet:?}"
        );
        assert_eq!(&snippet.text[snippet.match_range.clone()], "needle");
    }

    #[test]
    fn persist_error_message_maps_known_codes() {
        assert_eq!(
            persist_error_message("empty_content"),
            expected("note.error.empty_content")
        );
        assert_eq!(
            persist_error_message("not_found"),
            expected("note.error.note_deleted")
        );
        // 超限必须说清楚“没存”，否则用户以为写丢了。
        assert_eq!(
            persist_error_message("content_too_large"),
            rust_i18n::t!(
                "note.error.too_large",
                mb = MAX_CONTENT_BYTES / (1024 * 1024)
            )
            .to_string()
        );
        // 未知错误码透出原文，便于截图反馈定位。
        assert_eq!(
            persist_error_message("database is locked"),
            rust_i18n::t!("note.error.save_failed", error = "database is locked").to_string()
        );
    }

    #[test]
    fn format_note_time_relative() {
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap();
        assert_eq!(format_note_time(0), expected("note.time.unknown"));
        assert_eq!(format_note_time(-1), expected("note.time.unknown"));
        assert_eq!(format_note_time(now + 3600), expected("note.time.unknown"));
        assert_eq!(format_note_time(now), expected("note.time.just_now"));
        assert_eq!(format_note_time(now - 30), expected("note.time.just_now"));
        assert_eq!(
            format_note_time(now - 90),
            rust_i18n::t!("note.time.minutes_ago", count = 1).to_string()
        );
        assert_eq!(
            format_note_time(now - 5 * 60),
            rust_i18n::t!("note.time.minutes_ago", count = 5).to_string()
        );
        assert_eq!(
            format_note_time(now - 3600),
            rust_i18n::t!("note.time.hours_ago", count = 1).to_string()
        );
        assert_eq!(
            format_note_time(now - 20 * 3600),
            rust_i18n::t!("note.time.hours_ago", count = 20).to_string()
        );
        assert_eq!(
            format_note_time(now - 30 * 3600),
            expected("note.time.yesterday")
        );
        assert_eq!(
            format_note_time(now - 5 * 86400),
            rust_i18n::t!("note.time.days_ago", count = 5).to_string()
        );
    }

    #[test]
    fn format_note_time_falls_back_to_date() {
        // 1970-01-01 / 2000-01-01 都是已知锚点（UTC）。
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!(format_note_datetime(0), "1970-01-01 00:00");
        assert_eq!(format_note_datetime(946684800), "2000-01-01 00:00");
        let now = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap();
        // 40 天前的旧笔记走日期分支，形如 yyyy-MM-dd HH:mm。
        let s = format_note_time(now - 40 * 86400);
        assert_eq!(s.len(), 16);
        assert_eq!(&s[4..5], "-");
        assert_eq!(&s[10..11], " ");
        assert_eq!(&s[13..14], ":");
    }
}
