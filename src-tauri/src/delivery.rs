//! Trả kết quả ngay trong chat hay tạo file Excel mới.
//! Trường hợp rõ ràng thì app quyết; còn lại AI đọc câu hỏi cùng bảng kết quả rồi chọn.

use serde::Deserialize;

use crate::{
    analysis::contains_words,
    db::QueryOutput,
    text::{fold, Language},
};

/// Kiểu trả lời người dùng chọn dưới khung chat.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Mode {
    /// App và AI tự chọn theo câu hỏi.
    Auto,
    /// Không bao giờ tạo file; vẫn xuất ra sau được.
    Answer,
    /// Vừa trả lời vừa tạo file.
    File,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Delivery {
    Chat,
    File,
}

/// Nhiều dòng hơn mức này thì đọc trong chat không nổi, và cũng quá dài để AI đọc hết.
const MAX_CHAT_ROWS: usize = 50;
const MAX_CHAT_CHARS: usize = 6_000;
/// Bảng tổng hợp ngắn cỡ này là câu trả lời, không phải dữ liệu để dùng tiếp.
const SHORT_SUMMARY: usize = 20;

/// Người dùng nói thẳng là muốn có file. "File Excel này có bao nhiêu dòng" thì không phải.
pub fn asks_for_file(question: &str) -> bool {
    let question = fold(question);
    [
        "xuat file", "xuat ra", "xuat excel", "xuat bao cao", "tao file", "tao ra file", "tao excel", "file moi", "ra file",
        "ra excel", "thanh file", "luu file", "luu ra", "luu thanh", "tai ve", "export", "download", "new file", "to a file",
        "to excel", "as excel", "create a file", "save as", "spreadsheet",
    ]
    .iter()
    .any(|phrase| contains_words(&question, phrase))
}

/// Bảng đủ ngắn để AI đọc hết. Dài hơn mà chỉ đưa một phần thì AI nhận xét sai về cả bảng.
pub fn readable(output: &QueryOutput, language: Language) -> bool {
    output.rows.len() <= MAX_CHAT_ROWS && output.as_text(language).chars().count() <= MAX_CHAT_CHARS
}

/// Cho kiểu tự động; `None` khi không rõ, để AI chọn.
pub fn decide(question: &str, sql: &str, output: &QueryOutput, language: Language) -> Option<Delivery> {
    let rows = output.rows.len();
    if asks_for_file(question) || !readable(output, language) {
        return Some(Delivery::File);
    }
    // Một file Excel chỉ có một dòng thì không ai cần.
    (rows <= 1 || rows <= SHORT_SUMMARY && summarizes(sql)).then_some(Delivery::Chat)
}

/// Câu SQL tính tổng, đếm... chứ không lấy nguyên từng dòng.
pub fn summarizes(sql: &str) -> bool {
    let sql = sql.to_lowercase();
    ["count(", "sum(", "avg(", "min(", "max("].iter().any(|call| sql.contains(call)) && !sql.contains(" over ")
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::{Cell, ColumnFormat, OutputColumn};

    fn table(rows: usize) -> QueryOutput {
        let columns = vec![OutputColumn { name: "SL".into(), format: ColumnFormat::Integer }];
        QueryOutput { columns, rows: (0..rows).map(|i| vec![Cell::Int(i as i128)]).collect() }
    }

    #[test]
    fn decides_only_the_obvious_cases() {
        let decide = |question: &str, rows| decide(question, "SELECT * FROM t", &table(rows), Language::Vi);
        assert_eq!(decide("đơn của khách A", 5), None);
        assert_eq!(decide("tổng doanh thu bao nhiêu", 1), Some(Delivery::Chat));
        assert_eq!(decide("tổng doanh thu, xuất ra excel", 1), Some(Delivery::File));
        assert_eq!(decide("khách nào mua hàng", 5_000), Some(Delivery::File));

        let grouped = |rows| super::decide("lọc dòng trống, đếm theo chi nhánh", "SELECT a, COUNT(*) FROM t GROUP BY 1", &table(rows), Language::Vi);
        assert_eq!(grouped(5), Some(Delivery::Chat));
        assert_eq!(grouped(40), None);
        assert!(!summarizes("SELECT *, sum(a) OVER (PARTITION BY b) FROM t"));
    }

    #[test]
    fn knows_when_a_file_is_requested() {
        for question in ["tạo file mới gồm đơn tháng 12", "xuat ra excel", "export the result", "lọc rồi lưu thành sheet riêng"] {
            assert!(asks_for_file(question), "{question}");
        }
        for question in ["file excel này có bao nhiêu dòng", "nhận xét số lượng xuất kho", "xuất xứ nào bán chạy", "phân tích file này"] {
            assert!(!asks_for_file(question), "{question}");
        }
    }
}
