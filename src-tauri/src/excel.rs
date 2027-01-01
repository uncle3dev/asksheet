//! Đọc Excel (calamine) và CSV từ đường dẫn gốc.

use std::{collections::HashSet, path::Path};

use calamine::{open_workbook_auto, Data, Reader, SheetType};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime};
use unicode_normalization::UnicodeNormalization;

use crate::{
    csv_file,
    error::{AppError, Result},
    text::{fold, unique, Language},
};

const EXTENSIONS: [&str; 5] = ["xlsx", "xls", "xlsm", "xlsb", CSV];
const CSV: &str = "csv";
/// Số dòng dữ liệu tối đa của một Sheet, đã trừ dòng tiêu đề.
pub const MAX_ROWS: usize = 1_048_575;

pub struct SheetData {
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<Data>>,
    /// Đã bỏ dòng "Tổng cộng" ở cuối để không bị cộng hai lần.
    pub total_row_removed: bool,
}

pub fn is_csv(path: &Path) -> bool {
    extension(path) == CSV
}

fn extension(path: &Path) -> String {
    path.extension().and_then(|e| e.to_str()).unwrap_or_default().to_lowercase()
}

pub fn is_supported(path: &Path) -> bool {
    EXTENSIONS.contains(&extension(path).as_str())
}

/// `language`: dùng để đặt tên cho cột không có tiêu đề.
pub fn read(path: &Path, language: Language) -> Result<Vec<SheetData>> {
    if !is_supported(path) {
        return Err(AppError::new("file_unsupported"));
    }
    if extension(path) == CSV {
        let bytes = std::fs::read(path).map_err(|e| AppError::io("file_read", &e))?;
        let name = path.file_stem().unwrap_or_default().to_string_lossy().into_owned();
        let sheet = csv_file::read(name, &bytes, language).map_err(|e| AppError::new("file_read").detail(e))?;
        return sheet.map(|sheet| vec![sheet]).ok_or_else(|| AppError::new("file_empty"));
    }
    // Mở thử trước để phân biệt "mất file/không có quyền" với "file hỏng".
    std::fs::File::open(path).map_err(|e| AppError::io("file_read", &e))?;

    let read_error = |e: calamine::Error| {
        let detail = e.to_string();
        let protected = detail.to_lowercase().contains("password");
        AppError::new(if protected { "file_password" } else { "file_read" }).detail(detail)
    };
    let mut workbook = open_workbook_auto(path).map_err(read_error)?;
    let names: Vec<String> = workbook
        .sheets_metadata()
        .iter()
        .filter(|sheet| sheet.typ == SheetType::WorkSheet)
        .map(|sheet| sheet.name.clone())
        .collect();

    let mut sheets = Vec::new();
    for name in names {
        let range = workbook.worksheet_range(&name).map_err(read_error)?;
        let rows = range.rows().map(<[Data]>::to_vec).collect();
        sheets.extend(shape(name, rows, language, |cell| matches!(cell, Data::String(_))));
    }
    if sheets.is_empty() {
        return Err(AppError::new("file_empty"));
    }
    Ok(sheets)
}

/// Một Sheet kèm vị trí của từng dòng và cột trong file (đếm từ 0), để công thức trỏ đúng ô.
pub struct Located {
    pub sheet: SheetData,
    pub rows: Vec<u32>,
    pub columns: Vec<usize>,
}

/// Đọc lại đúng một Sheet trong file gốc. `None` khi Sheet đó không còn.
pub fn read_located(path: &Path, name: &str, language: Language) -> Result<Option<Located>> {
    let error = |e: calamine::Error| AppError::new("file_read").detail(e);
    let mut workbook = open_workbook_auto(path).map_err(error)?;
    let range = workbook.worksheet_range(name).map_err(error)?;
    let (top, left) = range.start().unwrap_or_default();
    let rows = range.rows().map(<[Data]>::to_vec).collect();
    Ok(locate(name.into(), rows, language, |cell| matches!(cell, Data::String(_))).map(|mut located| {
        located.rows.iter_mut().for_each(|row| *row += top);
        located.columns.iter_mut().for_each(|column| *column += left as usize);
        located
    }))
}

/// Tìm dòng tiêu đề, bỏ dòng/cột trống. Trả về `None` nếu Sheet không có dữ liệu.
/// `is_label`: ô này là chữ, có thể là tên cột.
pub fn shape(name: String, rows: Vec<Vec<Data>>, language: Language, is_label: impl Fn(&Data) -> bool) -> Option<SheetData> {
    locate(name, rows, language, is_label).map(|located| located.sheet)
}

fn locate(
    name: String,
    mut rows: Vec<Vec<Data>>,
    language: Language,
    is_label: impl Fn(&Data) -> bool,
) -> Option<Located> {
    let filled_row = |row: &[Data]| row.iter().any(|cell| !is_blank(cell));
    let mut places: Vec<u32> = (0..rows.len() as u32).filter(|&r| filled_row(&rows[r as usize])).collect();
    rows.retain(|row| filled_row(row));

    let filled = |row: &[Data]| row.iter().filter(|cell| !is_blank(cell)).count();
    let head = &rows[..rows.len().min(50)];
    let widest = head.iter().map(|row| filled(row)).max()?;
    // Dòng tiêu đề: dòng đầu tiên đủ rộng và chủ yếu là chữ. Nhờ vậy bỏ qua được
    // tên báo cáo, ngày lập... thường nằm phía trên bảng.
    let header_at = head.iter().position(|row| {
        let texts = row.iter().filter(|c| !is_blank(c) && is_label(c)).count();
        filled(row) * 2 > widest && texts * 2 > filled(row)
    });
    let header = match header_at {
        Some(at) => {
            places.drain(..=at);
            rows.drain(..=at).next_back()?
        }
        None => Vec::new(),
    };

    let width = rows.iter().map(Vec::len).chain([header.len()]).max()?;
    let blank = Data::Empty;
    let keep: Vec<usize> = (0..width)
        .filter(|&i| {
            !is_blank(header.get(i).unwrap_or(&blank))
                || rows.iter().any(|row| !is_blank(row.get(i).unwrap_or(&blank)))
        })
        .collect();

    let mut taken = HashSet::new();
    let headers = keep
        .iter()
        .map(|&i| {
            let title = header.get(i).and_then(cell_text).unwrap_or_default();
            let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
            let title = if title.is_empty() { format!("{} {}", language.pick("Cột", "Column"), i + 1) } else { title };
            unique(title, " ", &mut taken)
        })
        .collect();
    let mut rows: Vec<Vec<Data>> = rows
        .into_iter()
        .map(|mut row| {
            row.resize(width, Data::Empty);
            keep.iter().map(|&i| std::mem::take(&mut row[i])).collect()
        })
        .collect();
    let total_row_removed = rows.len() > 1 && rows.last().is_some_and(|row| is_total_row(row));
    if total_row_removed {
        rows.pop();
        places.pop();
    }
    Some(Located { sheet: SheetData { name, headers, rows, total_row_removed }, rows: places, columns: keep })
}

fn is_total_row(row: &[Data]) -> bool {
    row.iter().filter_map(|cell| if let Data::String(s) = cell { Some(fold(s)) } else { None }).any(|text| {
        let text = text.trim_end_matches([':', ' ']);
        matches!(text, "tong" | "cong" | "total") || text.starts_with("tong cong") || text.starts_with("grand total")
    })
}

pub fn is_blank(cell: &Data) -> bool {
    match cell {
        Data::Empty | Data::Error(_) => true,
        Data::String(text) => text.trim().is_empty(),
        _ => false,
    }
}

/// Ngày giờ của ô; `None` nếu ô không phải ngày (kể cả ô chỉ có giờ hoặc khoảng thời gian).
pub fn cell_datetime(cell: &Data) -> Option<NaiveDateTime> {
    match cell {
        Data::DateTime(value) if value.is_datetime() && value.as_f64() >= 1.0 => value.as_datetime(),
        Data::DateTimeIso(text) => text
            .parse::<NaiveDateTime>()
            .ok()
            .or_else(|| text.parse::<NaiveDate>().ok().map(|date| date.and_time(NaiveTime::MIN))),
        _ => None,
    }
}

/// Nội dung ô dưới dạng chữ, chuẩn hoá Unicode dựng sẵn để so sánh tiếng Việt không bị lệch.
pub fn cell_text(cell: &Data) -> Option<String> {
    if is_blank(cell) {
        return None;
    }
    if let Some(at) = cell_datetime(cell) {
        let pattern = if at.time() == NaiveTime::MIN { "%Y-%m-%d" } else { "%Y-%m-%d %H:%M:%S" };
        return Some(at.format(pattern).to_string());
    }
    Some(match cell {
        Data::String(text) => text.trim().nfc().collect(),
        Data::Bool(value) => value.to_string(),
        Data::DateTime(value) => {
            let seconds = (value.as_f64() * 86_400.0).round() as i64;
            format!("{:02}:{:02}:{:02}", seconds / 3600, seconds / 60 % 60, seconds % 60)
        }
        // f64 của Rust in 5.0 thành "5" nên mã số không bị thêm ".0".
        Data::Float(value) => value.to_string(),
        other => other.to_string(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn s(text: &str) -> Data {
        Data::String(text.into())
    }

    fn is_text(cell: &Data) -> bool {
        matches!(cell, Data::String(_))
    }

    #[test]
    fn finds_header_below_report_title() {
        let sheet = shape(
            "T12".into(),
            vec![
                vec![s("BÁO CÁO DOANH THU"), Data::Empty, Data::Empty],
                vec![Data::Empty, Data::Empty, Data::Empty],
                vec![s("Chi nhánh"), Data::Empty, s("Doanh thu")],
                vec![s("Hà Nội"), Data::Empty, Data::Float(10.0)],
                vec![s("  "), Data::Empty, Data::Empty],
                vec![s("Tổng cộng:"), Data::Empty, Data::Float(10.0)],
            ],
            Language::Vi,
            is_text,
        )
        .unwrap();
        assert_eq!(sheet.headers, ["Chi nhánh", "Doanh thu"]);
        assert_eq!(sheet.rows.len(), 1);
        assert!(sheet.total_row_removed);
    }

    #[test]
    fn keeps_data_when_there_is_no_header() {
        let sheet = shape("S".into(), vec![vec![Data::Float(1.0), Data::Float(2.0)]; 3], Language::Vi, is_text).unwrap();
        assert_eq!(sheet.headers, ["Cột 1", "Cột 2"]);
        assert_eq!(sheet.rows.len(), 3);
        assert!(shape("S".into(), vec![vec![Data::Empty]], Language::Vi, is_text).is_none());
    }

    #[test]
    fn branch_named_tong_kho_is_not_a_total_row() {
        assert!(!is_total_row(&[s("Tổng kho miền Bắc"), Data::Float(1.0)]));
        assert!(is_total_row(&[Data::Empty, s("TỔNG")]));
    }
}
