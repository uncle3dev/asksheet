//! Chặn trường hợp AI lấy một cột khác rồi đặt tên như thể đó là thứ người dùng hỏi,
//! vd: file không có chi phí mà trả về SUM(doanh_thu) AS "Tổng chi phí".
//! Số ra sai mà nhìn vẫn hợp lý, nên không thể chỉ trông vào lời dặn trong prompt.

use crate::{
    db::Table,
    delivery::summarizes,
    text::{fold, Language},
};

/// Tên hiển thị tiếng Việt, tiếng Anh, phép tính tạo ra được chỉ tiêu đó từ cột khác, và các từ cùng nghĩa.
/// Vd lợi nhuận = thu - chi, thuế = doanh thu * 10%; còn chi phí thì không suy ra được từ doanh thu.
const CONCEPTS: [(&str, &str, &str, &[&str]); 7] = [
    (PROFIT, "profit", "-", &["loi nhuan", "lai gop", "lai rong", "tien lai", "profit", "margin", "earnings"]),
    ("chi phí", "cost", "", &["chi phi", "gia von", "phi", "cost", "costs", "expense", "expenses", "cogs"]),
    ("thuế", "tax", "*", &["thue", "vat", "tax", "taxes"]),
    ("chiết khấu", "discount", "*-", &["chiet khau", "giam gia", "khuyen mai", "discount", "discounts"]),
    ("công nợ", "debt", "-", &["cong no", "con no", "phai thu", "debt", "receivable", "receivables"]),
    ("tồn kho", "stock", "-", &["ton kho", "ton cuoi", "ton dau", "ton", "stock", "inventory"]),
    ("lương", "salary", "", &["tien luong", "luong thang", "salary", "salaries", "wage", "wages"]),
];

const PROFIT: &str = "lợi nhuận";
/// Tên cột có thể đem trừ khỏi doanh thu để ra lợi nhuận. Không có "chi" đứng một mình vì trùng "Chi nhánh".
const SPENDING: [&str; 17] = [
    "chi phi", "phi", "gia von", "von", "gia nhap", "tien nhap", "gia mua", "tong chi", "tien chi", "khoan chi", "da chi",
    "cost", "costs", "expense", "expenses", "cogs", "spending",
];

/// Thứ mà câu SQL tự nhận là có, trong khi không cột nào trong file nói tới.
pub fn missing_concept(sql: &str, question: &str, tables: &[&Table], language: Language) -> Option<&'static str> {
    if gives_formula(question) {
        return None;
    }
    let titles: Vec<String> =
        tables.iter().flat_map(|t| t.columns.iter().map(|c| &c.name).chain([&t.name])).map(|name| fold(name)).collect();
    // Giá bán trừ tiền vay không phải lợi nhuận: phải có cột chi phí hay giá vốn trong câu SQL.
    let sql_words: Vec<&str> = sql.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
    let spends = tables.iter().flat_map(|t| &t.columns).any(|column| {
        let name = fold(&column.name);
        let spending = name == "chi" || SPENDING.iter().any(|word| has_words(&name, word));
        spending && sql_words.iter().any(|word| word.eq_ignore_ascii_case(&column.alias))
    });
    titled_expressions(sql).into_iter().find_map(|(expression, title)| {
        let title = fold(&title);
        let expression = expression.to_lowercase().replace("count(*)", "");
        let (vi, en, ..) = CONCEPTS.iter().find(|(name, _, operators, words)| {
            let calculated = expression.contains(|c| operators.contains(c)) && (*name != PROFIT || spends);
            !calculated
                && words.iter().any(|word| has_words(&title, word))
                && !words.iter().any(|word| titles.iter().any(|name| has_words(name, word)))
        })?;
        Some(language.pick(*vi, *en))
    })
}

/// Các Sheet có nói tới chỉ tiêu `concept` (tên do `missing_concept` trả về): Sheet mang tên đó trước, rồi tới Sheet nhiều dòng.
pub fn tables_about<'a>(concept: &str, tables: &'a [Table]) -> Vec<&'a Table> {
    let Some((.., words)) = CONCEPTS.iter().find(|(vi, en, ..)| [*vi, *en].contains(&concept)) else { return Vec::new() };
    let about = |name: &str| words.iter().any(|word| has_words(&fold(name), word));
    let mut found: Vec<(bool, &Table)> = tables
        .iter()
        .filter(|t| t.row_count > 0)
        .map(|t| (about(&t.name), t))
        .filter(|(named, t)| *named || t.columns.iter().any(|c| about(&c.name)))
        .collect();
    found.sort_by_key(|(named, t)| std::cmp::Reverse((*named, t.row_count)));
    found.into_iter().map(|(_, table)| table).collect()
}

/// Cột được gọi tên trong câu hỏi, tên dài nhất trước: "theo đại lý bán" → cột "Đại lý bán".
pub fn asked_column<'a>(question: &str, tables: &[&'a Table]) -> Option<&'a str> {
    let question = fold(question);
    let columns = tables.iter().flat_map(|t| &t.columns).filter(|c| {
        let name = fold(&c.name);
        ["theo", "theo tung", "tung", "moi", "by", "per", "each"].iter().any(|word| has_words(&question, &format!("{word} {name}")))
    });
    columns.max_by_key(|c| c.name.chars().count()).map(|c| c.alias.as_str())
}

/// Hỏi "... theo đại lý" mà AI chỉ đếm ra một con số tổng, không chia nhóm.
pub fn forgot_grouping(sql: &str, question: &str, rows: usize) -> bool {
    let (sql, question) = (sql.to_lowercase(), fold(question));
    rows == 1
        && summarizes(&sql)
        && !has_words(&sql, "group by")
        && ["theo", "tung", "moi", "per", "by", "each"].iter().any(|word| has_words(&question, word))
}

/// Người dùng tự nêu cách tính, vd: "chi phí = 70% doanh thu".
fn gives_formula(question: &str) -> bool {
    question.contains(['=', '%', '*']) || ["nhan voi", "tru di", "times", "minus"].iter().any(|w| has_words(&fold(question), w))
}

/// Các cặp (biểu thức, tên) trong `biểu_thức AS "tên"`.
fn titled_expressions(sql: &str) -> Vec<(String, String)> {
    let mut found = Vec::new();
    let mut start = 0;
    for (at, _) in sql.match_indices('"') {
        if at < start || !sql[..at].trim_end().to_lowercase().ends_with(" as") {
            continue;
        }
        let Some(length) = sql[at + 1..].find('"') else { break };
        found.push((sql[start..at].to_string(), sql[at + 1..at + 1 + length].to_string()));
        start = at + length + 2;
    }
    found
}

fn has_words(text: &str, phrase: &str) -> bool {
    let words = |text: &str| text.split(|c: char| !c.is_alphanumeric()).map(String::from).collect::<Vec<_>>();
    let (text, phrase) = (words(text), words(phrase));
    text.windows(phrase.len()).any(|window| window == phrase)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::WorkbookDb;

    #[test]
    fn finds_the_sheets_and_columns_a_question_is_about() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.xlsx");
        let mut book = rust_xlsxwriter::Workbook::new();
        for (name, headers) in [("Xuất", ["Chi nhánh", "Giá bán"]), ("Báo cáo", ["Chi nhánh", "Tồn kho"]), ("DATA_TỒN", ["Đại lý", "Đại lý bán"])] {
            let sheet = book.add_worksheet().set_name(name).unwrap();
            for (c, header) in headers.iter().enumerate() {
                sheet.write(0, c as u16, *header).unwrap();
                sheet.write(1, c as u16, "a").unwrap();
            }
        }
        book.save(&path).unwrap();
        let db = WorkbookDb::load(&path, Language::Vi).unwrap();
        let names: Vec<_> = tables_about("tồn kho", &db.tables).iter().map(|t| t.name.as_str()).collect();
        assert_eq!(names, ["DATA_TỒN", "Báo cáo"]);
        let all: Vec<_> = db.tables.iter().collect();
        assert_eq!(asked_column("bao nhiêu xe theo đại lý bán", &all), Some("dai_ly_ban"));
        assert_eq!(asked_column("bao nhiêu xe theo màu", &all), None);
    }

    #[test]
    fn notices_a_total_where_groups_were_asked_for() {
        let total = "SELECT COUNT(*) FROM crm";
        assert!(forgot_grouping(total, "bao nhiêu xe theo đại lý bán", 1));
        assert!(forgot_grouping(total, "how many bikes per dealer", 1));
        assert!(!forgot_grouping(total, "bao nhiêu xe đã bán", 1));
        assert!(!forgot_grouping("SELECT dai_ly, COUNT(*) FROM crm GROUP BY 1", "số xe theo đại lý", 1));
        assert!(!forgot_grouping("SELECT ten FROM crm", "tìm khách theo số điện thoại 0912", 1));
    }

    fn check(headers: &str, sql: &str) -> Option<&'static str> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Bán hàng.csv");
        let row = headers.split(',').map(|_| "1").collect::<Vec<_>>().join(",");
        std::fs::write(&path, format!("{headers}\n{row}\n")).unwrap();
        let db = WorkbookDb::load(&path, Language::Vi).unwrap();
        missing_concept(sql, "câu hỏi", &db.tables.iter().collect::<Vec<_>>(), Language::Vi)
    }

    #[test]
    fn catches_substituted_columns() {
        let headers = "Chi nhánh,Khách hàng,Doanh thu";
        assert_eq!(check(headers, r#"SELECT chi_nhanh, SUM(doanh_thu) AS "Tổng chi phí" FROM t"#), Some("chi phí"));
        let product = r#"SELECT SUM(so_luong * don_gia) AS "Tổng chi phí" FROM t"#;
        assert_eq!(check("Số lượng,Đơn giá", product), Some("chi phí"));
        assert!(missing_concept(product, "chi phí = số lượng * đơn giá", &[], Language::Vi).is_none());
        let ratio = r#"SELECT SUM(doanh_thu) AS "Total Revenue", SUM(doanh_thu) / COUNT(DISTINCT khach_hang) AS "Profit per Employee" FROM t"#;
        assert_eq!(check(headers, ratio), Some("lợi nhuận"));
    }

    #[test]
    fn profit_needs_a_cost_column() {
        let loan = r#"SELECT chi_nhanh, SUM(gia_ban - tien_vay) AS "Tổng lợi nhuận" FROM t GROUP BY 1"#;
        assert_eq!(check("Chi nhánh,Giá bán,Tiền vay", loan), Some("lợi nhuận"));
        // Có cột giá vốn mà không dùng tới thì vẫn sai.
        assert_eq!(check("Chi nhánh,Giá bán,Tiền vay,Giá vốn", loan), Some("lợi nhuận"));
        assert!(missing_concept(loan, "lợi nhuận = giá bán - tiền vay", &[], Language::Vi).is_none());
        let steps = r#"WITH x AS (SELECT SUM(thu) AS a, SUM(chi) AS b FROM t) SELECT a - b AS "Lợi nhuận" FROM x"#;
        assert_eq!(check("Thu,Chi", steps), None);
    }

    #[test]
    fn allows_real_columns_and_calculations() {
        let headers = "Chi nhánh,Doanh thu,Giá vốn";
        for sql in [
            r#"SELECT chi_nhanh, SUM(doanh_thu) AS "Tổng doanh thu", COUNT(*) AS "Số dòng" FROM t"#,
            r#"SELECT SUM(doanh_thu) - SUM(gia_von) AS "Lợi nhuận" FROM t"#,
            r#"SELECT SUM(gia_von) AS "Tổng chi phí" FROM t"#,
            r#"SELECT doanh_thu * 0.1 AS "Thuế VAT" FROM t"#,
            "SELECT * FROM t",
        ] {
            assert_eq!(check(headers, sql), None, "{sql}");
        }
        // "Tôn" (vật liệu) hay "Phía Bắc" không phải tồn kho, chi phí.
        assert_eq!(check("Doanh thu", r#"SELECT SUM(doanh_thu) AS "Doanh thu phía Bắc" FROM t"#), None);
    }
}
