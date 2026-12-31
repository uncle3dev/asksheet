//! Chặn trường hợp AI lấy một cột khác rồi đặt tên như thể đó là thứ người dùng hỏi,
//! vd: file không có chi phí mà trả về SUM(doanh_thu) AS "Tổng chi phí".
//! Số ra sai mà nhìn vẫn hợp lý, nên không thể chỉ trông vào lời dặn trong prompt.

use crate::{
    db::Table,
    text::{fold, Language},
};

/// Tên hiển thị tiếng Việt, tiếng Anh, phép tính tạo ra được chỉ tiêu đó từ cột khác, và các từ cùng nghĩa.
/// Vd lợi nhuận = thu - chi, thuế = doanh thu * 10%; còn chi phí thì không suy ra được từ doanh thu.
const CONCEPTS: [(&str, &str, &str, &[&str]); 7] = [
    ("lợi nhuận", "profit", "-", &["loi nhuan", "lai gop", "lai rong", "tien lai", "profit", "margin", "earnings"]),
    ("chi phí", "cost", "", &["chi phi", "gia von", "phi", "cost", "costs", "expense", "expenses", "cogs"]),
    ("thuế", "tax", "*", &["thue", "vat", "tax", "taxes"]),
    ("chiết khấu", "discount", "*-", &["chiet khau", "giam gia", "khuyen mai", "discount", "discounts"]),
    ("công nợ", "debt", "-", &["cong no", "con no", "phai thu", "debt", "receivable", "receivables"]),
    ("tồn kho", "stock", "-", &["ton kho", "ton cuoi", "ton dau", "ton", "stock", "inventory"]),
    ("lương", "salary", "", &["tien luong", "luong thang", "salary", "salaries", "wage", "wages"]),
];

/// Thứ mà câu SQL tự nhận là có, trong khi không cột nào trong file nói tới.
pub fn missing_concept(sql: &str, question: &str, tables: &[Table], language: Language) -> Option<&'static str> {
    if gives_formula(question) {
        return None;
    }
    let titles: Vec<String> =
        tables.iter().flat_map(|t| t.columns.iter().map(|c| &c.name).chain([&t.name])).map(|name| fold(name)).collect();
    titled_expressions(sql).into_iter().find_map(|(expression, title)| {
        let title = fold(&title);
        let expression = expression.to_lowercase().replace("count(*)", "");
        let (vi, en, ..) = CONCEPTS.iter().find(|(_, _, operators, words)| {
            !expression.contains(|c| operators.contains(c))
                && words.iter().any(|word| has_words(&title, word))
                && !words.iter().any(|word| titles.iter().any(|name| has_words(name, word)))
        })?;
        Some(language.pick(*vi, *en))
    })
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

    fn check(headers: &str, sql: &str) -> Option<&'static str> {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Bán hàng.csv");
        let row = headers.split(',').map(|_| "1").collect::<Vec<_>>().join(",");
        std::fs::write(&path, format!("{headers}\n{row}\n")).unwrap();
        missing_concept(sql, "câu hỏi", &WorkbookDb::load(&path, Language::Vi).unwrap().tables, Language::Vi)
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
