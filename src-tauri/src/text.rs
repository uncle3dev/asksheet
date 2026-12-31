//! Xử lý chữ tiếng Việt và tên cột an toàn.

use std::collections::HashSet;

use serde::Deserialize;
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

/// Ngôn ngữ của giao diện và của chữ do app sinh ra. Dữ liệu trong file thì giữ nguyên.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Language {
    #[default]
    Vi,
    En,
}

impl Language {
    pub fn pick<T>(self, vi: T, en: T) -> T {
        match self {
            Self::Vi => vi,
            Self::En => en,
        }
    }
}

/// "Tổng Đơn hàng" → "tong don hang".
pub fn fold(text: &str) -> String {
    text.nfd()
        .filter(|c| !is_combining_mark(*c))
        .map(|c| if matches!(c, 'đ' | 'Đ') { 'd' } else { c })
        .flat_map(char::to_lowercase)
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Câu hỏi có nhắc tới dòng hoặc ô để trống? Có dấu thì phân biệt được "trống" với "trong".
pub fn mentions_blanks(question: &str) -> bool {
    let lower = question.nfc().collect::<String>().to_lowercase();
    let folded = fold(question);
    let accented = folded != lower.split_whitespace().collect::<Vec<_>>().join(" ");
    let vietnamese = if accented {
        lower.contains("trống") || lower.contains("rỗng")
    } else {
        let words = format!(" {folded} ");
        ["dong trong", "o trong", "bo trong", "de trong", "bi trong", "rong"].iter().any(|w| words.contains(&format!(" {w} ")))
    };
    vietnamese || ["blank", "empty", "null", "missing"].iter().any(|w| folded.contains(w))
}

/// Câu hỏi có nhắc thời gian tương đối ("hôm nay", "tháng này", "tuần trước")?
pub fn mentions_relative_time(question: &str) -> bool {
    let folded = fold(question);
    let words: Vec<&str> = folded.split(|c: char| !c.is_alphanumeric()).collect();
    let single = ["nay", "truoc", "qua", "gan", "toi", "sau", "today", "yesterday", "tomorrow", "ago", "recent", "now"];
    let units = ["day", "week", "month", "quarter", "year"];
    // "last month", "past 7 days"; riêng "this file" thì không phải thời gian.
    words.iter().any(|w| single.contains(w))
        || words.iter().enumerate().any(|(i, w)| {
            matches!(*w, "this" | "last" | "next" | "past" | "previous" | "current")
                && words[i + 1..].iter().take(2).any(|w| units.contains(&w.trim_end_matches('s')))
        })
}

/// Tên dùng trong SQL: chỉ gồm a-z, 0-9, `_`; không trùng nhau và không trùng từ khoá.
pub fn alias(name: &str, fallback: &str, taken: &mut HashSet<String>, reserved: &HashSet<String>) -> String {
    let mut base = String::new();
    for c in fold(name).chars() {
        if c.is_ascii_alphanumeric() {
            base.push(c);
        } else if !base.is_empty() && !base.ends_with('_') {
            base.push('_');
        }
    }
    let base = base.trim_end_matches('_');
    let mut base = if base.is_empty() { fallback.to_string() } else { base.to_string() };
    if base.starts_with(|c: char| c.is_ascii_digit()) {
        base.insert_str(0, "c_");
    }
    if reserved.contains(&base) {
        base.push('_');
    }
    unique(base, "_", taken)
}

/// Thêm hậu tố 2, 3... cho tới khi không còn trùng (không phân biệt hoa thường).
pub fn unique(base: String, separator: &str, taken: &mut HashSet<String>) -> String {
    let mut candidate = base.clone();
    let mut n = 2;
    while !taken.insert(candidate.to_lowercase()) {
        candidate = format!("{base}{separator}{n}");
        n += 1;
    }
    candidate
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn folds_vietnamese_in_both_unicode_forms() {
        assert_eq!(fold("  Tổng  Đơn hàng "), "tong don hang");
        assert_eq!(fold(&"Đà Nẵng".nfd().collect::<String>()), "da nang");
    }

    #[test]
    fn detects_blanks() {
        assert!(mentions_blanks("doanh thu theo chi nhánh, lọc bỏ dòng trống"));
        assert!(mentions_blanks(&"bỏ ô trống".nfd().collect::<String>()));
        assert!(mentions_blanks("dem so dong theo chi nhanh, bo dong trong"));
        assert!(mentions_blanks("ignore blank rows"));
        assert!(!mentions_blanks("tổng các dòng trong tháng 12"));
        assert!(!mentions_blanks("doanh thu trong thang 12"));
    }

    #[test]
    fn detects_relative_time() {
        assert!(mentions_relative_time("Doanh thu tháng này"));
        assert!(mentions_relative_time("so voi tuan truoc"));
        assert!(mentions_relative_time("revenue in the last 7 days"));
        assert!(!mentions_relative_time("total of the last column in this file"));
        assert!(!mentions_relative_time("top 3 khách hàng mua nhiều tiền nhất tháng 12"));
    }

    #[test]
    fn aliases_are_safe_and_unique() {
        let reserved = HashSet::from(["order".to_string()]);
        let mut taken = HashSet::new();
        let mut make = |name: &str| alias(name, "cot_1", &mut taken, &reserved);
        assert_eq!(make("Doanh thu (VNĐ)"), "doanh_thu_vnd");
        assert_eq!(make("doanh thu - vnđ"), "doanh_thu_vnd_2");
        assert_eq!(make("Order"), "order_");
        assert_eq!(make("2026"), "c_2026");
        assert_eq!(make("???"), "cot_1");
    }
}
