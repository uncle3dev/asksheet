//! Người dùng hay gọi tắt ("Hà Nội" cho "CN Hà Nội"), và AI có khi so khớp cả ô nên không ra dòng nào.
//! Khi đó thử lại bằng `chua()`: tìm ô có chứa tên đó.

use std::sync::LazyLock;

use regex::Regex;

use crate::db::{Cell, QueryOutput};

// Chỉ áp dụng cho tên không có chữ số: mã "SKU1" mà tìm kiểu có chứa thì dính cả "SKU10".
static EQUALS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"([\w.]+)\s*=\s*('[^'\d]+')").unwrap());
static WHOLE_CELL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bbang\(([^(),']+),\s*('[^'\d]+')\)").unwrap());

/// Câu SQL tìm tên kiểu có chứa, hoặc `None` nếu câu gốc không so khớp tên nào.
pub fn match_partially(sql: &str) -> Option<String> {
    let loose = EQUALS.replace_all(sql, "chua($1, $2)");
    let loose = WHOLE_CELL.replace_all(&loose, "chua($1, $2)");
    (loose != sql).then(|| loose.into_owned())
}

/// Không có dòng nào, hoặc chỉ toàn ô trống và số 0 (vd SUM, COUNT trên tập rỗng).
pub fn found_nothing(output: &QueryOutput) -> bool {
    output.rows.iter().flatten().all(|cell| matches!(cell, Cell::Null | Cell::Int(0)))
}

#[cfg(test)]
mod tests {
    use super::match_partially;

    #[test]
    fn loosens_names_only() {
        let loose = |sql| match_partially(sql).unwrap_or_default();
        assert_eq!(loose("WHERE month(d) = 12 AND t.cn = 'Hà Nội'"), "WHERE month(d) = 12 AND chua(t.cn, 'Hà Nội')");
        assert_eq!(loose("WHERE bang(cn, 'ha noi')"), "WHERE chua(cn, 'ha noi')");
        for kept in ["WHERE sku = 'SKU1'", "WHERE bang(sku, 'SKU1')", "WHERE cn != 'Hà Nội'", "WHERE d = '2026-12-01'"] {
            assert_eq!(match_partially(kept), None, "{kept}");
        }
    }
}
