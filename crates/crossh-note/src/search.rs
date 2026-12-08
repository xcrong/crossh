//! 笔记检索词与排序证据：纯字符串切词、命中证据与统一排序，零 gpui 依赖。
//!
//! FTS 候选与子串候选的并集排序共用同一证据口径（见 [`rank_notes`]），
//! 不直接依赖 FTS 分值，中文命中与英文命中同权。

use super::{Note, note_cmp};

/// 把查询按空白切成检索词；纯空白返回空列表（= 不检索）。
/// 词数上限 32：粘贴几千词会撞 SQLITE_LIMIT_VARIABLE_NUMBER（LIKE 每词一个 ?），
/// 超出的词直接丢掉——多搜少搜都只是少命中几条，不值得让整条查询报错。
pub(crate) fn search_terms(query: &str) -> Vec<String> {
    let mut terms: Vec<String> = query.split_whitespace().map(str::to_string).collect();
    terms.truncate(32);
    terms
}

/// LIKE 通配符按字面匹配（反斜杠先转义，否则 `ESCAPE '\\'` 会被查询里的 `\` 破坏）。
pub(crate) fn escape_like(term: &str) -> String {
    term.replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// 一条正文在本次查询上的命中证据：命中次数与首次命中位置（字节下标）。
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct MatchEvidence {
    pub(crate) hits: usize,
    pub(crate) first_index: Option<usize>,
}

/// 只用正文能算出的证据。大小写折叠限定 ASCII，与 SQLite `LIKE` 和 FTS tokenizer
/// 的范围一致；用 `to_lowercase()` 做全 Unicode 折叠会出现「证据说有命中、SQL 说没有」的
/// 隐形偏差，排序结果就会取决于哪条路径先把笔记送进候选集。
pub(crate) fn match_evidence(content: &str, terms: &[String]) -> MatchEvidence {
    let haystack = content.to_ascii_lowercase();
    let mut evidence = MatchEvidence::default();
    for term in terms {
        let needle = term.to_ascii_lowercase();
        if needle.is_empty() {
            continue;
        }
        for (index, _) in haystack.match_indices(&needle) {
            evidence.hits += 1;
            evidence.first_index = Some(match evidence.first_index {
                Some(first) => first.min(index),
                None => index,
            });
        }
    }
    evidence
}

/// 统一排序：置顶 → 命中次数 → 首次命中位置 → [`super::note_cmp`]（最近更新 → id）。
///
/// 只用两条检索路径都能算出的证据：FTS 的 `bm25` 只在 FTS 命中的行上有分值，
/// 拿它排序会让中文命中永久排在后面。
pub(crate) fn rank_notes(notes: Vec<Note>, terms: &[String]) -> Vec<Note> {
    let mut ranked = notes
        .into_iter()
        .map(|note| (match_evidence(&note.content, terms), note))
        .collect::<Vec<_>>();
    ranked.sort_by(|(left_evidence, left), (right_evidence, right)| {
        // ponytail: 置顶比较与 tiebreak 的置顶重复是有意的——tiebreak 复用 `note_cmp`
        // 单一口径，首轮 pinned 保证命中排序前仍置顶优先。
        right
            .pinned
            .cmp(&left.pinned)
            .then_with(|| right_evidence.hits.cmp(&left_evidence.hits))
            .then_with(|| {
                left_evidence
                    .first_index
                    .unwrap_or(usize::MAX)
                    .cmp(&right_evidence.first_index.unwrap_or(usize::MAX))
            })
            .then_with(|| note_cmp(left, right))
    });
    ranked.into_iter().map(|(_, note)| note).collect()
}
