//! File nhiều Sheet: cấu trúc quá dài để gửi hết cho AI, nên phải chọn trước vài Sheet cần cho câu hỏi.
//! AI xem danh mục (tên Sheet + tên cột) rồi chọn; Sheet được gọi tên trong câu hỏi thì luôn có mặt.

use std::{
    cmp::Reverse,
    collections::{HashMap, HashSet},
};

use unicode_normalization::UnicodeNormalization;

use crate::{
    analysis::contains_words,
    db::{Table, WorkbookDb},
    llm::Previous,
    text::fold,
};

const MAX_PICKED: usize = 3;
/// Số Sheet thêm vào theo từ trùng với câu hỏi, phòng khi AI chọn sót.
const MAX_MATCHED: usize = 2;
/// Khoảng 700 token.
const SHORT_SHEET_CHARS: usize = 2_000;
const MAX_HIDDEN_CHARS: usize = 1_500;
const MAX_NAME_CHARS: usize = 60;
/// Dòng danh mục ngắn hơn mức này thì không còn chỗ cho tên cột.
const MIN_LINE_CHARS: usize = 60;

/// Danh mục Sheet cho AI chọn, mỗi dòng: `số. tên (số dòng): cột, cột…`. Số là vị trí trong `tables`, tính từ 1.
/// Danh mục không đổi theo câu hỏi, để AI dùng lại phần đã đọc ở câu trước; cột được nhắc tới mà bị cắt mất
/// thì nằm trong phần thứ hai, đặt sau danh mục.
pub fn catalog(tables: &[Table], question: &str, max_chars: usize) -> (String, String) {
    let question = fold(question);
    let mut seen: HashMap<Vec<&str>, usize> = HashMap::new();
    let mut entries: Vec<(usize, Vec<&str>, String)> = tables
        .iter()
        .enumerate()
        .filter(|(_, table)| table.row_count > 0)
        .map(|(i, table)| {
            let columns: Vec<&str> = table.columns.iter().map(|c| c.name.as_str()).filter(|n| !is_unnamed(n)).collect();
            let asked = columns.iter().copied().filter(|name| is_asked(&question, name)).collect();
            let name: String = table.name.chars().take(MAX_NAME_CHARS).collect();
            // Các Sheet theo từng tháng thường giống hệt nhau, chỉ cần liệt kê cột một lần.
            let (asked, columns) = match seen.get(&columns) {
                Some(first) => (Vec::new(), format!("cột giống Sheet {}", first + 1)),
                None => {
                    let text = columns.join(", ");
                    seen.insert(columns, i);
                    (asked, text)
                }
            };
            (i, asked, format!("{}. {name} ({} dòng): {columns}", i + 1, table.row_count))
        })
        .collect();
    // Quá nhiều Sheet thì giữ những Sheet liên quan nhất.
    let most = (max_chars / MIN_LINE_CHARS).max(1);
    if entries.len() > most {
        entries.sort_by_key(|(i, asked, _)| {
            let named = contains_words(&question, &fold(&tables[*i].name));
            (Reverse((asked.len() + 10 * usize::from(named), tables[*i].row_count)), *i)
        });
        entries.truncate(most);
        entries.sort_by_key(|(i, ..)| *i);
    }
    let lengths: Vec<usize> = entries.iter().map(|(.., line)| line.chars().count() + 1).collect();
    let limit = line_limit(&lengths, max_chars).saturating_sub(1);
    let (mut catalog, mut hidden) = (String::new(), String::new());
    for (i, asked, line) in &entries {
        let shown = shorten(line, limit);
        // Bỏ tên cuối vì có thể đã bị cắt dở.
        let whole = if shown == *line { &shown } else { shown.rsplit_once(", ").map_or("", |(whole, _)| whole) };
        let cut: Vec<&str> = asked.iter().copied().filter(|name| !whole.contains(name)).collect();
        if !cut.is_empty() {
            let more = format!("Sheet {} còn có cột: {}\n", i + 1, cut.join(", "));
            if hidden.chars().count() + more.chars().count() <= MAX_HIDDEN_CHARS {
                hidden.push_str(&more);
            }
        }
        catalog.push_str(&shown);
        catalog.push('\n');
    }
    (catalog, hidden)
}

fn is_asked(question: &str, column: &str) -> bool {
    let column = fold(column);
    column.len() >= 2 && contains_words(question, &column)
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
/// Thêm vài Sheet trùng nhiều từ với câu hỏi, phòng khi AI chọn nhầm. Sheet dài chỉ được thêm khi trùng nhiều hơn
/// mọi Sheet đã chọn, vì mỗi Sheet như vậy bắt máy chậm đọc thêm cả chục giây.
pub fn choose<'a>(db: &'a WorkbookDb, question: &str, previous: &[Previous], reply: &str, most: usize) -> Vec<&'a Table> {
    let tables = &db.tables;
    let mut chosen: Vec<&Table> = named(tables, question);
    let has_named = !pointed(tables, question).is_empty();
    chosen.extend(numbers(reply, tables.len()).into_iter().take(most).map(|i| &tables[i]));
    chosen.extend(previous.last().map(|p| db.used_tables(&p.sql)).unwrap_or_default());
    // Người dùng đã nói rõ tên Sheet thì không cần đoán thêm.
    let matched = if has_named { Vec::new() } else { matched(tables, question) };
    let best = matched.iter().position(|table| chosen.iter().any(|c| c.alias == table.alias)).unwrap_or(matched.len());
    for (i, table) in matched.into_iter().enumerate().take(MAX_MATCHED) {
        if i < best || table.describe(false).chars().count() <= SHORT_SHEET_CHARS {
            chosen.push(table);
        }
    }
    let mut seen = HashSet::new();
    chosen.retain(|table| seen.insert(&table.alias));
    chosen
}

/// Các Sheet được gọi đích danh trong câu hỏi.
pub fn named<'a>(tables: &'a [Table], question: &str) -> Vec<&'a Table> {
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

/// Trong `named`, những Sheet người dùng thật sự chỉ vào: "trong sheet X", "từ X", hoặc viết y hệt tên in hoa như "DATA_TỒN".
/// "3 nhân viên bán nhiều xe nhất" chỉ nói về nhân viên, không bắt buộc lấy số từ Sheet "NHÂN VIÊN".
pub fn pointed<'a>(tables: &'a [Table], question: &str) -> Vec<&'a Table> {
    let plain = fold(question);
    let mut named = named(tables, question);
    named.retain(|table| {
        let name = fold(&table.name);
        let led = ["sheet ", "trong ", "bang ", "tab ", "tu ", "file ", "from ", "in "];
        let pointed = led.iter().any(|lead| {
            let phrase = format!("{lead}{name}");
            contains_words(&plain, &phrase)
        });
        let capitals = !table.name.chars().any(char::is_lowercase) && question.contains(table.name.trim());
        pointed || capitals
    });
    named
}

/// Một từ: bản bỏ dấu, và bản giữ dấu (không phân biệt "hoà" với "hòa").
type Word = (String, String);

fn words(text: &str) -> HashSet<Word> {
    let text: String = text.nfc().collect();
    let words = text.split(|c: char| !c.is_alphanumeric()).map(|word| {
        let mut marked: Vec<char> = word.to_lowercase().nfd().collect();
        marked.sort_unstable();
        (fold(word), marked.into_iter().collect())
    });
    words.filter(|(plain, _)| plain.len() >= 2).collect()
}

fn has_marks((plain, marked): &Word) -> bool {
    plain.chars().count() != marked.chars().count() || marked.contains('đ')
}

/// Xếp Sheet theo số từ của câu hỏi có trong tên Sheet và tên cột. Từ càng ít Sheet có thì càng nặng điểm:
/// "nhập" chỉ có ở Sheet nhập kho, còn "chi nhánh" thì Sheet nào cũng có.
/// Câu hỏi có dấu thì "tình hình" không trùng với "Tỉnh thành"; chỉ bỏ qua dấu khi một bên viết không dấu.
fn matched<'a>(tables: &'a [Table], question: &str) -> Vec<&'a Table> {
    let asked = words(question);
    let strict = asked.iter().any(has_marks);
    let has = |found: &HashSet<Word>, word: &Word| {
        found.contains(word) || found.iter().any(|other| other.0 == word.0 && !(strict && has_marks(other)))
    };
    let of_tables: Vec<(HashSet<Word>, HashSet<Word>)> = tables
        .iter()
        .map(|t| (words(&t.name), t.columns.iter().flat_map(|c| words(&c.name)).collect()))
        .collect();
    let weight: HashMap<&Word, f64> = asked
        .iter()
        .map(|word| {
            let count = of_tables.iter().filter(|(name, columns)| has(name, word) || has(columns, word)).count();
            (word, if count == 0 { 0.0 } else { (1.0 + tables.len() as f64 / count as f64).ln() })
        })
        .collect();
    let score = |i: usize| -> f64 {
        let (name, columns) = &of_tables[i];
        // Tên Sheet nói bảng về cái gì, nên nặng hơn: Sheet tồn kho cũng có cột "Ngày nhập".
        let once = |word: &Word| f64::from(2 * u8::from(has(name, word)) + u8::from(has(columns, word)));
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
        let ask = |question: &str, previous: &[Previous], reply: &str| names(&choose(&db, question, previous, reply, 3));
        assert_eq!(ask("doanh thu theo cnbh trong ban hang 2025", &[], "1")[..2], ["Bán hàng 2025", "Bán hàng"]);
        assert_eq!(ask("còn bao nhiêu xe", &[], "4, 3, 99"), ["Tồn kho", "CNBH"]);
        // AI chọn sót thì Sheet trùng từ hiếm vẫn được đưa vào.
        assert!(ask("tồn theo mã", &[], "1").contains(&"Tồn kho".to_string()));
        assert_eq!(ask("tổng số lượng", &[], "không biết")[0], "Tồn kho");
        let before = Previous { question: "x".into(), sql: "SELECT * FROM ton_kho".into() };
        assert_eq!(ask("thêm ngày", &[before], "1")[..2], ["Bán hàng", "Tồn kho"]);
    }

    #[test]
    fn a_common_word_is_not_a_sheet_reference() {
        let db = workbook(&[("NHÂN VIÊN", &["Họ tên", "Lương"]), ("BÁN XE", &["NV bán hàng", "Giá bán"])]);
        let ask = |question: &str| names(&pointed(&db.tables, question));
        assert!(ask("3 nhân viên bán được nhiều xe nhất").is_empty());
        assert_eq!(ask("lương trung bình trong nhan vien"), ["NHÂN VIÊN"]);
        assert_eq!(ask("NHÂN VIÊN có bao nhiêu dòng"), ["NHÂN VIÊN"]);
        // Sheet bán xe vẫn được đưa cho AI dù AI chỉ chọn Sheet nhân viên.
        assert_eq!(choose(&db, "3 nhân viên bán được nhiều xe nhất", &[], "1", 3).len(), 2);
    }

    #[test]
    fn adds_long_sheets_only_when_they_match_better() {
        let long: Vec<String> = (0..80).map(|i| format!("Chỉ tiêu báo cáo số {i}")).chain(["Nhóm xe".into()]).collect();
        let long: Vec<&str> = long.iter().map(String::as_str).collect();
        let db = workbook(&[
            ("KHO_TỒN", &["Nhóm xe", "Ngày nhập", "Số lượng", "Xe"]),
            ("KHO_Nhập", &["Nhóm xe", "Số lượng"]),
            ("Tổng hợp", &long),
        ]);
        let ask = |question: &str, reply: &str| names(&choose(&db, question, &[], reply, 3));
        // AI chọn nhầm Sheet tồn kho thì Sheet nhập, vốn ngắn, vẫn được đưa vào.
        assert_eq!(ask("số lượng xe nhập theo nhóm xe", "1"), ["KHO_TỒN", "KHO_Nhập"]);
        assert_eq!(ask("báo cáo nhóm xe nhập", "2")[..2], ["KHO_Nhập", "Tổng hợp"]);
        assert!(!ask("nhóm xe nhập", "2").contains(&"Tổng hợp".to_string()));
    }

    #[test]
    fn matching_respects_vietnamese_marks() {
        let db = workbook(&[
            ("Khách", &["Nhân viên", "Tỉnh thành", "Giữ chỗ"]),
            ("Báo cáo", &["Nhân viên", "Tỉnh thành"]),
            ("KHO_TỒN", &["Chi nhánh", "Số lượng"]),
            ("XUAT HOA DON", &["Mã"]),
        ]);
        let first = |question: &str| names(&matched(&db.tables, question)).first().cloned();
        assert_eq!(first("nhận xét tình hình tồn kho"), Some("KHO_TỒN".into()));
        assert_eq!(first("bao nhiêu xe tồn"), Some("KHO_TỒN".into()));
        // Một bên không dấu thì vẫn nhận ra nhau.
        assert_eq!(first("ton kho"), Some("KHO_TỒN".into()));
        assert_eq!(first("danh sách hóa đơn xuất"), Some("XUAT HOA DON".into()));
        assert_eq!(words("hoà"), words("hòa"));
    }

    #[test]
    fn catalog_and_description_fit_the_limit() {
        let headers: Vec<String> = (0..40).map(|i| format!("Cột dài số {i} của bảng")).chain(["Biển số xe".into()]).collect();
        let headers: Vec<&str> = headers.iter().map(String::as_str).collect();
        let named: Vec<String> = (0..60).map(|i| format!("Sheet {i}")).collect();
        let sheets: Vec<(&str, &[&str])> = named.iter().map(|n| (n.as_str(), headers.as_slice())).collect();
        let db = workbook(&sheets);
        for limit in [13_000, 6_000, 1_000] {
            let (text, hidden) = catalog(&db.tables, "biển số xe của sheet 47", limit);
            assert!(text.chars().count() <= limit, "{limit}");
            // Cột được hỏi nằm cuối nên bị cắt khỏi danh mục, nhưng vẫn phải tới được AI.
            assert!(text.contains("Biển số xe") || hidden == "Sheet 1 còn có cột: Biển số xe\n", "{text}{hidden}");
            // Đủ chỗ cho mọi Sheet thì câu hỏi khác vẫn ra đúng danh mục cũ.
            assert!(limit < 4_000 || text == catalog(&db.tables, "cột dài số 3 của bảng", limit).0);
            assert!(text.contains("48. Sheet 47 (1 dòng): "), "{text}");
        }
        let all: Vec<&Table> = db.tables.iter().collect();
        let (text, kept) = describe(&all, 5_000).unwrap();
        assert!(text.chars().count() <= 5_000 && kept.len() == 2 && kept[0].name == "Sheet 0", "{}", kept.len());
        assert!(describe(&all, 100).is_none());
    }
}
