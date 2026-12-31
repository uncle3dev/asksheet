//! Đọc Excel (calamine) và CSV từ đường dẫn gốc và ghi kết quả ra file mới (rust_xlsxwriter).

use std::{
    collections::HashSet,
    io::Write,
    path::{Path, PathBuf},
};

use calamine::{open_workbook_auto, Data, Reader, SheetType};
use chrono::{NaiveDate, NaiveDateTime, NaiveTime, Timelike};
use rust_xlsxwriter::{Format, FormatAlign, Workbook, Worksheet, XlsxError};
use unicode_normalization::UnicodeNormalization;

use crate::{
    csv_file,
    db::{Cell, ColumnFormat, QueryOutput},
    error::{AppError, Result},
    text::{fold, unique, Language},
};

const EXTENSIONS: [&str; 5] = ["xlsx", "xls", "xlsm", "xlsb", CSV];
const CSV: &str = "csv";
/// Số dòng dữ liệu tối đa của một Sheet, đã trừ dòng tiêu đề.
pub const MAX_ROWS: usize = 1_048_575;
const MAX_COLUMNS: usize = 16_384;
/// Số nguyên lớn hơn mức này bị Excel làm tròn nên phải ghi dạng text.
const MAX_EXACT_INT: i128 = 1 << 53;

pub struct SheetData {
    pub name: String,
    pub headers: Vec<String>,
    pub rows: Vec<Vec<Data>>,
    /// Đã bỏ dòng "Tổng cộng" ở cuối để không bị cộng hai lần.
    pub total_row_removed: bool,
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

/// Tìm dòng tiêu đề, bỏ dòng/cột trống. Trả về `None` nếu Sheet không có dữ liệu.
/// `is_label`: ô này là chữ, có thể là tên cột.
pub fn shape(
    name: String,
    mut rows: Vec<Vec<Data>>,
    language: Language,
    is_label: impl Fn(&Data) -> bool,
) -> Option<SheetData> {
    rows.retain(|row| row.iter().any(|cell| !is_blank(cell)));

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
        Some(at) => rows.drain(..=at).next_back()?,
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
    }
    Some(SheetData { name, headers, rows, total_row_removed })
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

/// Ghi kết quả ra một file mới cạnh file gốc; nếu thư mục đó không ghi được thì
/// dùng `fallback_dir`. Không bao giờ ghi đè file có sẵn.
pub fn export(
    sheets: &[(String, &QueryOutput)],
    comments: &[String],
    source: &Path,
    fallback_dir: &Path,
    now: NaiveDateTime,
    language: Language,
) -> Result<PathBuf> {
    let bytes = render(sheets, comments, language).map_err(|e| AppError::new("export_failed").detail(e))?;
    let stem = result_stem(source, now, language);
    let beside = source.parent().unwrap_or(fallback_dir);
    write_new(beside, &stem, &bytes)
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::StorageFull {
                return Err(error);
            }
            std::fs::create_dir_all(fallback_dir)?;
            write_new(fallback_dir, &stem, &bytes)
        })
        .map_err(|e| AppError::io("export_failed", &e))
}

/// "Bán hàng.xlsx" → "Bán hàng_ket_qua_20261231_1708". Chạy tiếp trên file kết quả
/// thì thay timestamp chứ không nối dài tên.
fn result_stem(source: &Path, now: NaiveDateTime, language: Language) -> String {
    let stem = source.file_stem().unwrap_or_default().to_string_lossy();
    let at = [Language::Vi, Language::En].iter().filter_map(|l| stem.rfind(result_mark(*l))).max();
    let base = at.map_or(&*stem, |at| &stem[..at]);
    format!("{base}{}{}", result_mark(language), now.format("%Y%m%d_%H%M"))
}

fn result_mark(language: Language) -> &'static str {
    language.pick("_ket_qua_", "_result_")
}

fn write_new(dir: &Path, stem: &str, bytes: &[u8]) -> std::io::Result<PathBuf> {
    for n in 1.. {
        let name = if n == 1 { format!("{stem}.xlsx") } else { format!("{stem}_{n}.xlsx") };
        let path = dir.join(name);
        match std::fs::File::create_new(&path) {
            Ok(mut file) => {
                if let Err(error) = file.write_all(bytes) {
                    drop(file);
                    let _ = std::fs::remove_file(&path);
                    return Err(error);
                }
                return Ok(path);
            }
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(error) => return Err(error),
        }
    }
    unreachable!()
}

fn render(
    sheets: &[(String, &QueryOutput)],
    comments: &[String],
    language: Language,
) -> std::result::Result<Vec<u8>, XlsxError> {
    let mut workbook = Workbook::new();
    let mut taken = HashSet::new();
    if !comments.is_empty() {
        let sheet = workbook.add_worksheet().set_name(sheet_name(language.pick("Nhan_Xet", "Comments"), &mut taken))?;
        sheet.write_string_with_format(0, 0, language.pick("Nhận xét", "Comments"), &Format::new().set_bold())?;
        let wrap = Format::new().set_text_wrap();
        for (r, comment) in comments.iter().enumerate() {
            sheet.write_string_with_format(r as u32 + 1, 0, comment, &wrap)?;
        }
        sheet.set_column_width(0, 100)?;
    }
    for (name, output) in sheets {
        let sheet = workbook.add_worksheet().set_name(sheet_name(name, &mut taken))?;
        write_table(sheet, output)?;
    }
    workbook.save_to_buffer()
}

/// Tên Sheet hợp lệ: tối đa 31 ký tự, không có ký tự cấm, không trùng.
fn sheet_name(name: &str, taken: &mut HashSet<String>) -> String {
    let clean: String = name.chars().filter(|c| !"[]:*?/\\'".contains(*c)).take(27).collect();
    let clean = clean.trim();
    unique(if clean.is_empty() { "Sheet" } else { clean }.to_string(), "_", taken)
}

fn write_table(sheet: &mut Worksheet, output: &QueryOutput) -> std::result::Result<(), XlsxError> {
    if output.columns.len() > MAX_COLUMNS || output.rows.len() > MAX_ROWS {
        return Err(XlsxError::RowColumnLimitError);
    }
    let header = Format::new()
        .set_bold()
        .set_background_color("#E2F0E8")
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    let formats: Vec<Format> = output
        .columns
        .iter()
        .map(|column| match column.format {
            ColumnFormat::Integer => Format::new().set_num_format("#,##0"),
            ColumnFormat::Decimal => Format::new().set_num_format("#,##0.00"),
            ColumnFormat::Date => Format::new().set_num_format("dd/mm/yyyy"),
            ColumnFormat::DateTime => Format::new().set_num_format("dd/mm/yyyy hh:mm"),
            ColumnFormat::Plain => Format::new(),
        })
        .collect();

    for (c, column) in output.columns.iter().enumerate() {
        sheet.write_string_with_format(0, c as u16, &column.name, &header)?;
    }
    for (r, row) in output.rows.iter().enumerate() {
        let r = r as u32 + 1;
        for (c, cell) in row.iter().enumerate() {
            let (c, format) = (c as u16, &formats[c]);
            match cell {
                Cell::Null => {}
                Cell::Bool(value) => {
                    sheet.write_boolean(r, c, *value)?;
                }
                Cell::Int(value) if value.abs() > MAX_EXACT_INT => {
                    sheet.write_string(r, c, value.to_string())?;
                }
                Cell::Int(value) => {
                    sheet.write_number_with_format(r, c, *value as f64, format)?;
                }
                Cell::Float(value) => {
                    sheet.write_number_with_format(r, c, *value, format)?;
                }
                Cell::DateTime(value) => {
                    // Excel không biểu diễn được ngày trước 1900.
                    let value = value.with_nanosecond(0).unwrap_or(*value);
                    if sheet.write_datetime_with_format(r, c, value, format).is_err() {
                        sheet.write_string(r, c, value.format("%d/%m/%Y").to_string())?;
                    }
                }
                Cell::Text(value) => {
                    // Một ô Excel chứa tối đa 32.767 ký tự.
                    let text: String = value.chars().take(32_767).collect();
                    sheet.write_string(r, c, text)?;
                }
            }
        }
    }
    sheet.set_freeze_panes(1, 0)?;
    if !output.columns.is_empty() {
        sheet.autofilter(0, 0, output.rows.len() as u32, output.columns.len() as u16 - 1)?;
    }
    sheet.set_autofit_max_width(420);
    sheet.autofit();
    Ok(())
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

    #[test]
    fn result_name_does_not_pile_up_timestamps() {
        let now = NaiveDate::from_ymd_opt(2026, 12, 31).unwrap().and_hms_opt(17, 8, 0).unwrap();
        let first = result_stem(Path::new("/a/Bán hàng.xlsx"), now, Language::Vi);
        assert_eq!(first, "Bán hàng_ket_qua_20261231_1708");
        let again = Path::new("/a").join(format!("{first}.xlsx"));
        assert_eq!(result_stem(&again, now, Language::Vi), first);
        assert_eq!(result_stem(&again, now, Language::En), "Bán hàng_result_20261231_1708");
    }
}
