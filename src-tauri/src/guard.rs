//! Chặn trường hợp AI lấy một cột khác rồi đặt tên như thể đó là thứ người dùng hỏi,
//! vd: file không có chi phí mà trả về SUM(doanh_thu) AS "Tổng chi phí".
//! Số ra sai mà nhìn vẫn hợp lý, nên không thể chỉ trông vào lời dặn trong prompt.

use std::{collections::HashSet, sync::LazyLock};

use regex::Regex;

use crate::{
    db::{ColumnRole, Table},
    delivery::summarizes,
    report::ranges_beyond,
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

/// Những chỗ câu SQL không khớp với file hoặc với câu hỏi, viết để AI đọc và sửa.
/// `conditions`: các cặp (cột, giá trị chữ) câu SQL dùng để lọc.
pub fn mistakes(sql: &str, question: &str, conditions: &[(String, String)], used: &[&Table], named: &[&Table]) -> Vec<String> {
    let mut found = Vec::new();
    if !named.is_empty() && !used.iter().any(|table| named.iter().any(|n| n.alias == table.alias)) {
        let names: Vec<_> = named.iter().map(|table| table.alias.as_str()).collect();
        found.push(format!("Người dùng chỉ định bảng {}, phải lấy dữ liệu từ bảng đó.", names.join(", ")));
    }
    for (alias, value) in conditions {
        // Cột cùng tên ở nhiều Sheet: chỉ báo khi không Sheet nào có giá trị đó.
        let columns: Vec<_> = used.iter().flat_map(|t| &t.columns).filter(|c| c.alias == *alias).collect();
        let listed = !columns.is_empty() && columns.iter().all(|c| !c.values.is_empty());
        let value = fold(value);
        if listed && !columns.iter().flat_map(|c| &c.values).any(|known| fold(known).contains(&value)) {
            let known: Vec<_> = columns[0].values.iter().map(|known| format!("'{known}'")).collect();
            found.push(format!("Cột {alias} không có giá trị '{value}'. Cột này chỉ có: {}.", known.join(", ")));
        }
    }
    let words: HashSet<&str> = sql.split(|c: char| !c.is_alphanumeric() && c != '_').collect();
    let missing: Vec<_> = asked_groups(question, used).into_iter().filter(|alias| !words.contains(alias)).collect();
    if !missing.is_empty() {
        found.push(format!("Câu hỏi muốn chia theo cả {}, nên phải có trong SELECT và GROUP BY.", missing.join(", ")));
    }
    found
}

static LIMIT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"\b(?:(tren|hon|qua|over|above|more than)|(duoi|under|below|less than)) (\d+(?:[.,]\d+)?) ?([a-z]+)").unwrap()
});

/// File đã chia sẵn nhóm "30-60 ngày" thì "trên 30 ngày" tính cả xe đúng 30 ngày; lọc `so_ngay > 30` sẽ lệch với số của file.
pub fn misses_boundary(sql: &str, question: &str, alias: &str, values: &[String]) -> Option<String> {
    let question = fold(question);
    let found: Vec<_> = LIMIT.captures_iter(&question).collect();
    let [limit] = &found[..] else { return None };
    limit.get(1)?;
    let number: f64 = limit[3].replace(',', ".").parse().ok()?;
    if !values.iter().any(|value| has_words(&fold(value), &limit[4])) {
        return None;
    }
    let right = ranges_beyond(values, number, true)?;
    let starts = |value: &String| value.trim_start().strip_prefix(&limit[3]).is_some_and(|rest| !rest.starts_with(|c: char| c.is_ascii_digit()));
    let strict = Regex::new(&format!(r">\s*{}(?:\D|$)", regex::escape(&limit[3]))).ok()?.is_match(sql);
    (strict && right.iter().any(starts)).then(|| {
        let right: Vec<_> = right.iter().map(|value| format!("'{value}'")).collect();
        format!("File đã chia sẵn nhóm, \"{}\" là {alias} IN ({}). Lọc theo cột đó thay cho phép so sánh > {}.", &limit[0], right.join(", "), &limit[3])
    })
}

/// "Trên 30 ngày" mà câu SQL lại lấy cả nhóm "<30 ngày", hoặc bỏ sót nhóm ">365 ngày".
/// `kept`: các nhóm còn lại sau khi lọc; `listed`: các nhóm được ghi ra trong câu SQL.
pub fn wrong_ranges(question: &str, alias: &str, values: &[String], kept: &[String], listed: &[String]) -> Option<String> {
    let question = fold(question);
    let found: Vec<_> = LIMIT.captures_iter(&question).collect();
    let [limit] = &found[..] else { return None };
    // Cùng đơn vị thì mới là nói về cột này: "trên 30 triệu" không liên quan tới "30-60 ngày".
    if !values.iter().any(|value| has_words(&fold(value), &limit[4])) {
        return None;
    }
    let right = ranges_beyond(values, limit[3].replace(',', ".").parse().ok()?, limit.get(1).is_some())?;
    let extra = kept.iter().any(|value| !right.contains(value));
    let positive = !listed.is_empty() && kept.iter().all(|value| listed.contains(value));
    let missed = positive && right.iter().any(|value| !listed.contains(value));
    (!right.is_empty() && (extra || missed)).then(|| {
        let right: Vec<_> = right.iter().map(|value| format!("'{value}'")).collect();
        format!("Câu hỏi nói \"{}\", nên phải lọc {alias} IN ({}), không hơn không kém.", &limit[0], right.join(", "))
    })
}

/// Cộng thẳng cột đơn giá mà quên nhân với số lượng: "tổng giá trị nhập" = SUM(so_luong * don_gia).
pub fn summed_unit_price(sql: &str, question: &str, used: &[&Table]) -> Option<String> {
    let (sql, question) = (sql.to_lowercase(), fold(question));
    let asked = ["gia tri", "doanh thu", "tong tien", "thanh tien", "chi phi", "value", "revenue", "amount"];
    if !asked.iter().any(|word| has_words(&question, word)) {
        return None;
    }
    used.iter().find_map(|table| {
        let named = |words: &[&str]| table.columns.iter().find(|c| words.iter().any(|word| has_words(&fold(&c.name), word)));
        let (price, count) = (named(&["don gia", "unit price"])?, named(&["so luong", "sl", "quantity", "qty"])?);
        let summed = Regex::new(&format!(r#"sum\(\s*(?:\w+\.)?"?{}"?\s*\)"#, regex::escape(&price.alias))).ok()?;
        summed.is_match(&sql).then(|| {
            format!("{} là giá của một đơn vị, nên tổng tiền phải là SUM({} * {}).", price.alias, count.alias, price.alias)
        })
    })
}

/// "Doanh thu theo tổ" mà câu SQL chia thêm cả chi nhánh, nhóm xe. `groups`: alias và tên các cột đang chia nhóm.
pub fn extra_groups(question: &str, groups: &[(String, String)]) -> Option<String> {
    let question = fold(question);
    let words: Vec<&str> = question.split(|c: char| !c.is_alphanumeric()).collect();
    let cues = words.iter().filter(|word| ["theo", "tung", "moi", "by", "per", "each", "va", "and"].contains(word)).count();
    let (asked, extra): (Vec<_>, Vec<_>) = groups.iter().partition(|(_, name)| has_words(&question, &fold(name)));
    // Chỉ một cột lạ thì có thể là tên viết tắt ("NV bán hàng") hoặc mã đi kèm tên.
    (cues > 0 && groups.len() > cues && !asked.is_empty() && extra.len() >= 2).then(|| {
        let list = |items: &[&(String, String)]| items.iter().map(|(alias, _)| alias.as_str()).collect::<Vec<_>>().join(", ");
        format!("Câu hỏi chỉ chia theo {}, nên bỏ {} khỏi SELECT và GROUP BY.", list(&asked), list(&extra))
    })
}

/// Mọi cột được gọi tên sau "theo", "từng", "mỗi"...: "theo nhóm xe, mỗi chi nhánh một cột" → nhóm xe, chi nhánh.
fn asked_groups<'a>(question: &str, tables: &[&'a Table]) -> Vec<&'a str> {
    let question = fold(question);
    let from = ["theo ", "tung ", "moi ", "by ", "per ", "each "].iter().filter_map(|word| {
        question.match_indices(word).map(|(at, _)| at).find(|&at| at == 0 || question.as_bytes()[at - 1] == b' ')
    });
    let Some(from) = from.min() else { return Vec::new() };
    // Điều kiện lọc đứng sau cũng có thể nhắc tên cột, vd "theo chi nhánh, chỉ lấy nhóm xe Vision".
    let asked = &question[from..];
    let end = [" chi lay", " loc", " co ", " la ", " bang ", " tru ", " only", " where", " trong"].iter().filter_map(|stop| asked.find(stop)).min();
    let asked = &asked[..end.unwrap_or(asked.len())];
    let groups = tables.iter().flat_map(|t| &t.columns).filter(|c| c.role() == ColumnRole::Group);
    let named: Vec<(&str, String)> = groups.map(|c| (c.alias.as_str(), fold(&c.name))).filter(|(_, name)| name.len() >= 4 && has_words(asked, name)).collect();
    // "theo nhóm xe chính" thì không đòi thêm cột "Nhóm xe".
    let longest = named.iter().filter(|(_, name)| !named.iter().any(|(_, other)| other != name && has_words(other, name)));
    longest.map(|(alias, _)| *alias).collect()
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
    fn catches_unit_prices_and_extra_groups() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("x.csv");
        std::fs::write(&path, "Nhóm xe,Số lượng,Đơn giá nhập\nSH,2,5\nLead,3,4\n").unwrap();
        let db = WorkbookDb::load(&path, crate::text::Language::Vi).unwrap();
        let used: Vec<&Table> = db.tables.iter().collect();
        let wrong = |sql: &str, question: &str| summed_unit_price(sql, question, &used).is_some();
        assert!(wrong("SELECT nhom_xe, SUM(t.don_gia_nhap) FROM x t GROUP BY 1", "tổng giá trị xe nhập theo nhóm xe"));
        assert!(!wrong("SELECT SUM(so_luong * don_gia_nhap) FROM x", "tổng giá trị xe nhập"));
        assert!(!wrong("SELECT AVG(don_gia_nhap) FROM x", "tổng giá trị xe nhập"));

        let ranges = ["<30 Ngày", "30-60 ngày", "61-90 ngày"].map(String::from);
        let strict = |sql: &str, question: &str| misses_boundary(sql, question, "hm", &ranges).is_some();
        assert!(strict("WHERE so_ngay > 30 GROUP BY 1", "xe tồn trên 30 ngày"));
        assert!(!strict("WHERE so_ngay >= 30", "xe tồn trên 30 ngày") && !strict("WHERE gia > 300", "xe tồn trên 30 ngày"));
        assert!(!strict("WHERE so_ngay > 60", "xe tồn trên 60 ngày") && !strict("WHERE gia > 30", "giá trên 30 triệu"));

        let groups = |names: &[&str]| names.iter().map(|name| (fold(name).replace(' ', "_"), name.to_string())).collect::<Vec<_>>();
        let extra = |question: &str, names: &[&str]| extra_groups(question, &groups(names)).is_some();
        assert!(extra("doanh thu theo tổ của nhân viên", &["Chi nhánh", "Nhóm xe", "Tổ"]));
        assert!(!extra("doanh thu theo chi nhánh của từng nhân viên", &["Chi nhánh", "NV bán hàng"]));
        assert!(!extra("tổng hợp bán xe", &["Chi nhánh", "Nhóm xe"]));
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
