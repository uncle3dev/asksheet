//! File nhiều Sheet: cấu trúc quá dài để gửi hết cho AI, nên phải chọn trước vài Sheet cần cho câu hỏi.
//! AI xem danh mục (tên Sheet + tên cột) rồi chọn; Sheet được gọi tên trong câu hỏi thì luôn có mặt.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use crate::{
    analysis::contains_words,
    db::{Table, WorkbookDb},
    llm::Previous,
    text::fold,
};

pub const MAX_PICKED: usize = 3;
/// Số Sheet thêm vào theo từ trùng với câu hỏi, phòng khi AI chọn sót.
const MAX_MATCHED: usize = 2;
/// Danh mục càng dài thì máy không có GPU rời càng phải chờ lâu.
pub const MAX_CATALOG_CHARS: usize = 7_000;
const MAX_NAME_CHARS: usize = 60;
/// Dòng danh mục ngắn hơn mức này thì không còn chỗ cho tên cột.
const MIN_LINE_CHARS: usize = 60;

/// Danh mục Sheet cho AI chọn, mỗi dòng: `số. tên (số dòng): cột, cột…`. Số là vị trí trong `tables`, tính từ 1.
pub fn catalog(tables: &[Table], question: &str, max_chars: usize) -> String {
    let question = fold(question);
    let mut seen: HashMap<Vec<&str>, usize> = HashMap::new();
    let mut entries: Vec<(usize, usize, String)> = tables
        .iter()
        .enumerate()
        .filter(|(_, table)| table.row_count > 0)
        .map(|(i, table)| {
            // Cột được nhắc tới đứng trước để không bị cắt mất; cột không có tên thì bỏ qua.
            let (asked, others): (Vec<&str>, Vec<&str>) =
                table.columns.iter().map(|c| c.name.as_str()).filter(|name| !is_unnamed(name)).partition(|name| {
                    let name = fold(name);
                    name.len() >= 2 && contains_words(&question, &name)
                });
            let score = asked.len() + 10 * usize::from(contains_words(&question, &fold(&table.name)));
            let name: String = table.name.chars().take(MAX_NAME_CHARS).collect();
            let columns = [asked, others].concat();
            // Các Sheet theo từng tháng thường giống hệt nhau, chỉ cần liệt kê cột một lần.
            let columns = match seen.get(&columns) {
                Some(first) => format!("cột giống Sheet {}", first + 1),
                None => {
                    let text = columns.join(", ");
                    seen.insert(columns, i);
                    text
                }
            };
            (i, score, format!("{}. {name} ({} dòng): {columns}", i + 1, table.row_count))
        })
        .collect();
    // Quá nhiều Sheet thì giữ những Sheet liên quan nhất.
    let most = (max_chars / MIN_LINE_CHARS).max(1);
    if entries.len() > most {
        entries.sort_by_key(|(i, score, _)| (Reverse((*score, tables[*i].row_count)), *i));
        entries.truncate(most);
        entries.sort_by_key(|(i, ..)| *i);
    }
    let lengths: Vec<usize> = entries.iter().map(|(.., line)| line.chars().count() + 1).collect();
    let limit = line_limit(&lengths, max_chars);
    entries.iter().map(|(.., line)| shorten(line, limit.saturating_sub(1)) + "\n").collect()
}

/// Mức cắt lớn nhất để tổng độ dài các dòng không vượt `max`: Sheet ít cột nhường chỗ cho Sheet nhiều cột.
fn line_limit(lengths: &[usize], max: usize) -> usize {
    let mut sorted = lengths.to_vec();
    sorted.sort_unstable();
    let mut left = max;
    for (i, length) in sorted.iter().enumerate() {
        let share = left / (sorted.len() - i);
        if *length > share {
            return share;
        }
        left -= length;
    }
    usize::MAX
}

fn shorten(line: &str, limit: usize) -> String {
    if line.chars().count() <= limit {
        return line.to_string();
    }
    line.chars().take(limit.saturating_sub(1)).chain(['…']).collect()
}

/// "Cột 12": tên app tự đặt vì ô tiêu đề trống.
pub fn is_unnamed(name: &str) -> bool {
    let number = name.strip_prefix("Cột ").or_else(|| name.strip_prefix("Column "));
    number.is_some_and(|n| n.chars().all(|c| c.is_ascii_digit()))
}

/// Thứ tự ưu tiên: Sheet được gọi tên, Sheet AI chọn, rồi Sheet của câu hỏi trước (để hỏi nối tiếp).
/// Thêm vài Sheet trùng nhiều từ với câu hỏi, để AI còn đường sửa nếu chọn sót.
pub fn choose<'a>(db: &'a WorkbookDb, question: &str, previous: &[Previous], reply: &str) -> Vec<&'a Table> {
    let tables = &db.tables;
    let mut chosen: Vec<&Table> = named(tables, question);
    chosen.extend(numbers(reply, tables.len()).into_iter().take(MAX_PICKED).map(|i| &tables[i]));
    chosen.extend(previous.last().map(|p| db.used_tables(&p.sql)).unwrap_or_default());
    chosen.extend(matched(tables, question).into_iter().take(MAX_MATCHED));
    let mut seen = HashSet::new();
    chosen.retain(|table| seen.insert(&table.alias));
    chosen
}

fn named<'a>(tables: &'a [Table], question: &str) -> Vec<&'a Table> {
    let question = fold(question);
    let found: Vec<(&Table, String)> = tables
        .iter()
        .map(|table| (table, fold(&table.name)))
        .filter(|(_, name)| name.len() >= 3 && contains_words(&question, name))
        // "theo CNBH" là nói về cột CNBH, không phải Sheet cùng tên.
        .filter(|(_, name)| !tables.iter().flat_map(|t| &t.columns).any(|c| fold(&c.name) == *name))
        .collect();
    // Hỏi "Bán hàng 2025" thì không lấy thêm Sheet "Bán hàng".
    let longest = |name: &str| !found.iter().any(|(_, other)| other != name && contains_words(other, name));
    found.iter().filter(|(_, name)| longest(name)).map(|(table, _)| *table).take(MAX_PICKED).collect()
}

/// Xếp Sheet theo số từ của câu hỏi có trong tên Sheet và tên cột. Từ càng ít Sheet có thì càng nặng điểm:
/// "nhập" chỉ có ở Sheet nhập kho, còn "chi nhánh" thì Sheet nào cũng có.
fn matched<'a>(tables: &'a [Table], question: &str) -> Vec<&'a Table> {
    let words = |text: &str| -> HashSet<String> {
        fold(text).split(|c: char| !c.is_alphanumeric()).filter(|w| w.len() >= 2).map(String::from).collect()
    };
    let asked = words(question);
    let of_tables: Vec<(HashSet<String>, HashSet<String>)> = tables
        .iter()
        .map(|t| (words(&t.name), t.columns.iter().flat_map(|c| words(&c.name)).collect()))
        .collect();
    let weight: HashMap<&String, f64> = asked
        .iter()
        .map(|word| {
            let count = of_tables.iter().filter(|(name, columns)| name.contains(word) || columns.contains(word)).count();
            (word, if count == 0 { 0.0 } else { (1.0 + tables.len() as f64 / count as f64).ln() })
        })
        .collect();
    let score = |i: usize| -> f64 {
        let (name, columns) = &of_tables[i];
        let once = |word: &&String| f64::from(u8::from(name.contains(*word)) + u8::from(columns.contains(*word)));
        weight.iter().map(|(word, weight)| weight * once(word)).sum()
    };
    let mut scored: Vec<(f64, &Table)> = tables.iter().enumerate().map(|(i, table)| (score(i), table)).collect();
    scored.retain(|(score, table)| *score > 0.0 && table.row_count > 0);
    scored.sort_by(|(a, x), (b, y)| b.total_cmp(a).then(y.row_count.cmp(&x.row_count)));
    scored.into_iter().map(|(_, table)| table).collect()
}

/// "12, 3" → [11, 2]. Bỏ số không có trong danh mục.
fn numbers(reply: &str, count: usize) -> Vec<usize> {
    let reply = reply.lines().map(str::trim).find(|line| line.starts_with(|c: char| c.is_ascii_digit())).unwrap_or_default();
    let parsed = reply.split(|c: char| !c.is_ascii_digit()).filter_map(|n| n.parse::<usize>().ok());
    parsed.filter(|n| (1..=count).contains(n)).map(|n| n - 1).collect()
}

/// Mô tả các Sheet đã chọn, vừa trong `max_chars`: bỏ dòng mẫu trước, rồi mới bỏ Sheet ưu tiên thấp.
/// Trả về `None` nếu một Sheet cũng không vừa.
pub fn describe<'a>(chosen: &[&'a Table], max_chars: usize) -> Option<(String, Vec<&'a Table>)> {
    let with_samples: String = chosen.iter().map(|table| table.describe(true)).collect();
    if !chosen.is_empty() && with_samples.chars().count() <= max_chars {
        return Some((with_samples, chosen.to_vec()));
    }
    let (mut out, mut left, mut kept) = (String::new(), max_chars, Vec::new());
    for table in chosen {
        let text = table.describe(false);
        let length = text.chars().count();
        if length <= left {
            left -= length;
            out += &text;
            kept.push(*table);
        }
    }
    (!kept.is_empty()).then_some((out, kept))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::text::Language;
    use rust_xlsxwriter::Workbook;

    fn workbook(sheets: &[(&str, &[&str])]) -> WorkbookDb {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.xlsx");
        let mut book = Workbook::new();
        for (name, headers) in sheets {
            let sheet = book.add_worksheet().set_name(*name).unwrap();
            for (c, header) in headers.iter().enumerate() {
                sheet.write(0, c as u16, *header).unwrap();
                sheet.write(1, c as u16, 1).unwrap();
            }
        }
        book.save(&path).unwrap();
        WorkbookDb::load(&path, Language::Vi).unwrap()
    }

    fn names(tables: &[&Table]) -> Vec<String> {
        tables.iter().map(|t| t.name.clone()).collect()
    }

    #[test]
    fn chooses_named_then_picked_then_previous_sheets() {
        let db = workbook(&[
            ("Bán hàng", &["Ngày", "CNBH", "Doanh thu"]),
            ("Bán hàng 2025", &["Ngày", "CNBH", "Doanh thu"]),
            ("CNBH", &["Mã", "Địa chỉ"]),
            ("Tồn kho", &["Mã hàng", "Số lượng"]),
        ]);
        let ask = |question: &str, previous: &[Previous], reply: &str| names(&choose(&db, question, previous, reply));
        assert_eq!(ask("doanh thu theo cnbh trong ban hang 2025", &[], "1")[..2], ["Bán hàng 2025", "Bán hàng"]);
        assert_eq!(ask("còn bao nhiêu xe", &[], "4, 3, 99"), ["Tồn kho", "CNBH"]);
        // AI chọn sót thì Sheet trùng từ hiếm vẫn được đưa vào.
        assert!(ask("tồn theo mã", &[], "1").contains(&"Tồn kho".to_string()));
        assert_eq!(ask("tổng số lượng", &[], "không biết")[0], "Tồn kho");
        let before = Previous { question: "x".into(), sql: "SELECT * FROM ton_kho".into() };
        assert_eq!(ask("thêm ngày", &[before], "1")[..2], ["Bán hàng", "Tồn kho"]);
    }

    #[test]
    fn catalog_and_description_fit_the_limit() {
        let headers: Vec<String> = (0..40).map(|i| format!("Cột dài số {i} của bảng")).chain(["Biển số xe".into()]).collect();
        let headers: Vec<&str> = headers.iter().map(String::as_str).collect();
        let named: Vec<String> = (0..60).map(|i| format!("Sheet {i}")).collect();
        let sheets: Vec<(&str, &[&str])> = named.iter().map(|n| (n.as_str(), headers.as_slice())).collect();
        let db = workbook(&sheets);
        for limit in [13_000, 6_000, 1_000] {
            let text = catalog(&db.tables, "biển số xe của sheet 47", limit);
            assert!(text.chars().count() <= limit, "{limit}");
            assert!(text.contains("1. Sheet 0 (1 dòng): Biển số xe") || limit < 4_000, "{text}");
            assert!(text.contains("48. Sheet 47 (1 dòng): "), "{text}");
        }
        let all: Vec<&Table> = db.tables.iter().collect();
        let (text, kept) = describe(&all, 5_000).unwrap();
        assert!(text.chars().count() <= 5_000 && kept.len() == 2 && kept[0].name == "Sheet 0", "{}", kept.len());
        assert!(describe(&all, 100).is_none());
    }
}
