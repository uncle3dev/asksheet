//! Đọc CSV. Khác Excel, mọi ô trong CSV đều là chữ và không ghi rõ bảng mã, dấu phân cách
//! hay kiểu dữ liệu, nên phải suy ra từ chính nội dung file.

use calamine::Data;
use chrono::{NaiveDate, NaiveTime};
use encoding_rs::{Encoding, UTF_8, WINDOWS_1258};

use crate::{
    excel::{self, SheetData},
    text::{fold, Language},
};

const DELIMITERS: [u8; 4] = *b";\t,|";
/// Số dòng đầu dùng để đoán dấu phân cách.
const PROBE_ROWS: usize = 50;
/// Quá số chữ số này thì f64 làm tròn; thường là mã đơn, số tài khoản chứ không phải số lượng.
const MAX_DIGITS: usize = 15;
/// Cách ghi "không có dữ liệu", chỉ được bỏ qua trong cột số hoặc cột ngày.
const MISSING: [&str; 11] =
    ["-", "n/a", "na", "nan", "null", "#n/a", "#div/0!", "#ref!", "#value!", "#name?", "#num!"];

pub fn read(name: String, bytes: &[u8], language: Language) -> Result<Option<SheetData>, csv::Error> {
    let text = decode(bytes);
    let (delimiter, body) = split_hint(&text);
    let delimiter = delimiter.unwrap_or_else(|| detect_delimiter(body));

    let mut rows = Vec::new();
    for record in reader(body, delimiter).records() {
        rows.push(record?.iter().map(cell).collect());
    }
    let is_label = |cell: &Data| matches!(cell, Data::String(text) if !looks_like_value(text));
    Ok(excel::shape(name, rows, language, is_label).map(|mut sheet| {
        convert(&mut sheet, delimiter);
        sheet
    }))
}

fn decode(bytes: &[u8]) -> String {
    if let Some((encoding, bom)) = Encoding::for_bom(bytes) {
        return encoding.decode_without_bom_handling(&bytes[bom..]).0.into_owned();
    }
    let (text, broken) = UTF_8.decode_without_bom_handling(bytes);
    if broken {
        // Vài byte hỏng trong file UTF-8 thì vẫn là UTF-8; còn lại là bảng mã Windows tiếng Việt.
        let bad = text.chars().filter(|c| *c == '\u{FFFD}').count();
        let good = text.chars().filter(|c| !c.is_ascii() && *c != '\u{FFFD}').count();
        if bad > good {
            return WINDOWS_1258.decode_without_bom_handling(bytes).0.into_owned();
        }
    }
    text.into_owned()
}

/// Excel cho phép dòng đầu ghi `sep=;` để chỉ rõ dấu phân cách.
fn split_hint(text: &str) -> (Option<u8>, &str) {
    let (first, rest) = text.split_once('\n').unwrap_or((text, ""));
    match first.trim_end_matches('\r').trim_matches('"').strip_prefix("sep=").map(str::as_bytes) {
        Some([delimiter]) => (Some(*delimiter), rest),
        _ => (None, text),
    }
}

fn reader(text: &str, delimiter: u8) -> csv::Reader<&[u8]> {
    csv::ReaderBuilder::new().delimiter(delimiter).has_headers(false).flexible(true).from_reader(text.as_bytes())
}

/// Dấu phân cách đúng là dấu chia được nhiều dòng nhất thành cùng một số cột.
fn detect_delimiter(text: &str) -> u8 {
    let score = |delimiter: u8| {
        let widths: Vec<usize> =
            reader(text, delimiter).records().take(PROBE_ROWS).flatten().map(|r| r.len()).collect();
        let same = |width: usize| widths.iter().filter(|w| **w == width).count();
        widths.iter().filter(|w| **w > 1).map(|w| (same(*w), *w)).max().unwrap_or((0, 0))
    };
    // max_by_key lấy phần tử cuối khi hoà, nên đảo lại để ưu tiên theo thứ tự khai báo.
    DELIMITERS.into_iter().rev().max_by_key(|d| score(*d)).filter(|d| score(*d).0 > 0).unwrap_or(b',')
}

fn cell(field: &str) -> Data {
    let field = field.trim();
    // Nhiều phần mềm ghi ="0012" để Excel không làm mất số 0 ở đầu.
    let field = field.strip_prefix("=\"").and_then(|f| f.strip_suffix('"')).unwrap_or(field);
    if field.is_empty() {
        Data::Empty
    } else {
        Data::String(field.to_string())
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Decimal {
    /// 1,234.5
    Dot,
    /// 1.234,5 (kiểu Việt Nam)
    Comma,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum DateOrder {
    DayFirst,
    MonthFirst,
}

fn looks_like_value(text: &str) -> bool {
    is_code(text)
        || number(text, Decimal::Dot).is_some()
        || number(text, Decimal::Comma).is_some()
        || date(text, DateOrder::DayFirst).is_some()
        || date(text, DateOrder::MonthFirst).is_some()
}

/// Dãy số phải giữ nguyên từng ký tự: "0912345678", số tài khoản dài.
fn is_code(text: &str) -> bool {
    text.bytes().all(|b| b.is_ascii_digit()) && (text.len() > MAX_DIGITS || (text.len() > 1 && text.starts_with('0')))
}

fn number(text: &str, decimal: Decimal) -> Option<f64> {
    let text = text.trim();
    let (text, bracketed) = match text.strip_prefix('(').and_then(|t| t.strip_suffix(')')) {
        Some(inner) => (inner, true),
        None => (text, false),
    };
    let (text, scale) = text.strip_suffix('%').map_or((text, 1.0), |t| (t, 100.0));
    let text = ["đ", "₫", "VND", "VNĐ"].iter().find_map(|unit| text.strip_suffix(unit)).unwrap_or(text).trim();
    let (text, minus) = text.strip_prefix('-').map_or((text, false), |t| (t.trim_start(), true));
    if !text.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '.' | ',')) || is_code(text) {
        return None;
    }

    let (group, point) = match decimal {
        Decimal::Dot => (',', '.'),
        Decimal::Comma => ('.', ','),
    };
    let (mantissa, exponent) = match text.split_once(['E', 'e']) {
        // Bắt buộc có dấu, để mã như "12E5" không thành số.
        Some((mantissa, exponent)) if exponent.starts_with(['+', '-']) => (mantissa, exponent.parse::<i32>().ok()?),
        Some(_) => return None,
        None => (text, 0),
    };
    let (whole, fraction) = mantissa.split_once(point).unwrap_or((mantissa, "0"));
    let groups: Vec<&str> = whole.split(group).collect();
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    if !digits(fraction) || fraction.is_empty() || !groups.iter().all(|g| digits(g)) {
        return None;
    }
    if let [first, rest @ ..] = groups.as_slice() {
        let grouped = !rest.is_empty();
        if grouped && (!(1..=3).contains(&first.len()) || first.starts_with('0') || rest.iter().any(|g| g.len() != 3)) {
            return None;
        }
    }
    let whole = groups.concat();
    if whole.len() > MAX_DIGITS || (whole.len() > 1 && whole.starts_with('0')) {
        return None;
    }
    let value: f64 = format!("{whole}.{fraction}e{exponent}").parse().ok()?;
    let value = value / scale;
    Some(if minus || bracketed { -value } else { value })
}

/// Ngày dạng ISO để phần nạp dữ liệu đọc giống ngày trong Excel.
fn date(text: &str, order: DateOrder) -> Option<String> {
    let text = text.trim().trim_end_matches('Z');
    let (day_part, time_part) = text.split_once([' ', 'T']).unwrap_or((text, ""));
    let separator = day_part.chars().find(|c| !c.is_ascii_digit()).filter(|c| matches!(c, '/' | '-' | '.'))?;
    let parts: Vec<&str> = day_part.split(separator).collect();
    let [a, b, c] = parts.as_slice() else { return None };
    if [a, b, c].iter().any(|p| p.is_empty() || p.len() > 4 || !p.bytes().all(|x| x.is_ascii_digit())) {
        return None;
    }
    let (year, month, day) = match (a.len(), c.len(), order) {
        (4, ..) => (a, b, c),
        (_, 4, DateOrder::DayFirst) | (_, 2, DateOrder::DayFirst) => (c, b, a),
        (_, 4, DateOrder::MonthFirst) | (_, 2, DateOrder::MonthFirst) => (c, a, b),
        _ => return None,
    };
    let year = match (year.len(), separator) {
        (4, _) => year.parse::<i32>().ok()?,
        (2, '/' | '-') => 2000 + year.parse::<i32>().ok()?,
        _ => return None,
    };
    let date = NaiveDate::from_ymd_opt(year, month.parse().ok()?, day.parse().ok()?)?;
    let time = match time_part.trim() {
        "" => NaiveTime::MIN,
        time => ["%H:%M:%S%.f", "%H:%M", "%I:%M:%S %p", "%I:%M %p"]
            .iter()
            .find_map(|format| NaiveTime::parse_from_str(time, format).ok())?,
    };
    Some(if time == NaiveTime::MIN { date.to_string() } else { date.and_time(time).format("%Y-%m-%dT%H:%M:%S").to_string() })
}

/// Đổi cả cột một lượt, để một cột không bị đọc nửa kiểu này nửa kiểu kia.
fn convert(sheet: &mut SheetData, delimiter: u8) {
    let columns: Vec<Profile> =
        (0..sheet.headers.len()).map(|i| Profile::of(sheet.rows.iter().map(|row| &row[i]))).collect();

    // "1.234" tự nó không rõ là 1234 hay 1,234; các cột khác trong cùng file cho biết.
    let dot = columns.iter().filter(|c| c.mostly_numbers() && c.dot > c.comma).count();
    let comma = columns.iter().filter(|c| c.mostly_numbers() && c.comma > c.dot).count();
    // Excel dùng dấu chấm phẩy để phân cách chính vì dấu phẩy đã là dấu thập phân.
    let file_decimal = match dot.cmp(&comma) {
        std::cmp::Ordering::Greater => Some(Decimal::Dot),
        std::cmp::Ordering::Less => Some(Decimal::Comma),
        std::cmp::Ordering::Equal => (delimiter == b';').then_some(Decimal::Comma),
    };
    let month_first = columns.iter().any(|c| c.total > 0 && c.day_first < c.total && c.month_first == c.total);

    for (i, column) in columns.iter().enumerate() {
        let cells = sheet.rows.iter_mut().map(|row| &mut row[i]);
        if column.mostly_numbers() {
            let decimal = match column.dot.cmp(&column.comma) {
                std::cmp::Ordering::Greater => Decimal::Dot,
                std::cmp::Ordering::Less => Decimal::Comma,
                // Chưa rõ thì hiểu là dấu tách hàng nghìn, cách ghi thường gặp nhất.
                std::cmp::Ordering::Equal => file_decimal.unwrap_or(if column.has_dot { Decimal::Comma } else { Decimal::Dot }),
            };
            let all = column.dot.max(column.comma) == column.total;
            replace(cells, all, |text| number(text, decimal).map(Data::Float));
        } else if column.total > 0 && column.day_first.max(column.month_first) == column.total {
            let order = if column.day_first < column.total || (month_first && column.month_first == column.total) {
                DateOrder::MonthFirst
            } else {
                DateOrder::DayFirst
            };
            replace(cells, true, |text| date(text, order).map(Data::DateTimeIso));
        }
    }
}

fn replace<'a>(cells: impl Iterator<Item = &'a mut Data>, drop_missing: bool, parse: impl Fn(&str) -> Option<Data>) {
    for cell in cells {
        let Data::String(text) = &*cell else { continue };
        if let Some(value) = parse(text) {
            *cell = value;
        } else if drop_missing && is_missing(text) {
            *cell = Data::Empty;
        }
    }
}

fn is_missing(text: &str) -> bool {
    MISSING.contains(&fold(text).as_str())
}

/// Số ô có dữ liệu trong cột, và số ô đọc được theo từng kiểu.
#[derive(Default)]
struct Profile {
    total: usize,
    dot: usize,
    comma: usize,
    day_first: usize,
    month_first: usize,
    has_dot: bool,
    has_code: bool,
}

impl Profile {
    fn of<'a>(cells: impl Iterator<Item = &'a Data>) -> Self {
        let mut profile = Self::default();
        for cell in cells {
            let Data::String(text) = cell else { continue };
            if is_missing(text) {
                continue;
            }
            profile.total += 1;
            profile.dot += usize::from(number(text, Decimal::Dot).is_some());
            profile.comma += usize::from(number(text, Decimal::Comma).is_some());
            profile.day_first += usize::from(date(text, DateOrder::DayFirst).is_some());
            profile.month_first += usize::from(date(text, DateOrder::MonthFirst).is_some());
            profile.has_dot |= text.contains('.');
            profile.has_code |= is_code(text);
        }
        profile
    }

    /// Cột có mã số ("0012") thì giữ nguyên là chữ.
    fn mostly_numbers(&self) -> bool {
        let numbers = self.dot.max(self.comma);
        !self.has_code && numbers > 0 && numbers * 2 >= self.total
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use unicode_normalization::UnicodeNormalization;

    fn load(text: &str) -> SheetData {
        read("S".into(), text.as_bytes(), Language::Vi).unwrap().unwrap()
    }

    fn column(sheet: &SheetData, i: usize) -> Vec<Data> {
        sheet.rows.iter().map(|row| row[i].clone()).collect()
    }

    fn iso(text: &str) -> Data {
        Data::DateTimeIso(text.into())
    }

    #[test]
    fn reads_vietnamese_excel_csv() {
        let sheet = load(
            "\u{FEFF}BÁO CÁO THÁNG 12;;;;\r\n\
             Mã NV;Ngày bán;Chi nhánh;Doanh thu;Tỷ lệ\r\n\
             0012;31/12/2026;\"Hà Nội; HN\";1.234.567 ₫;10,5\r\n\
             0345;01/02/2026;Đà Nẵng;(2.000);7\r\n\
             0346;;Huế; - ;n/a\r\n\
             ;;Tổng cộng;1.232.567;\r\n",
        );
        assert_eq!(sheet.headers, ["Mã NV", "Ngày bán", "Chi nhánh", "Doanh thu", "Tỷ lệ"]);
        assert!(sheet.total_row_removed);
        assert_eq!(sheet.rows[0][0], Data::String("0012".into()));
        assert_eq!(sheet.rows[0][2], Data::String("Hà Nội; HN".into()));
        assert_eq!(column(&sheet, 1), [iso("2026-12-31"), iso("2026-02-01"), Data::Empty]);
        assert_eq!(column(&sheet, 3), [Data::Float(1_234_567.0), Data::Float(-2000.0), Data::Empty]);
        assert_eq!(column(&sheet, 4), [Data::Float(10.5), Data::Float(7.0), Data::Empty]);
    }

    #[test]
    fn detects_delimiter() {
        assert_eq!(detect_delimiter("a,b,c\n1,2,3\n"), b',');
        assert_eq!(detect_delimiter("a;b\n1,5;2,5\n3,5;4\n"), b';');
        assert_eq!(detect_delimiter("a\tb\nx, y\t2\n"), b'\t');
        assert_eq!(detect_delimiter("tên\nAn\n"), b',');
        assert_eq!(load("sep=|\na|b\nx,y|1\n").headers, ["a", "b"]);
    }

    #[test]
    fn number_style_comes_from_the_whole_file() {
        // "1.234" đứng cạnh "1234.56" là số lẻ; đứng một mình là một nghìn hai trăm.
        assert_eq!(column(&load("a,b\n1.234,1234.56\n"), 0), [Data::Float(1.234)]);
        assert_eq!(column(&load("a,b\n1.234,x\n"), 0), [Data::Float(1234.0)]);
        assert_eq!(column(&load("a,b\n\"1,234\",x\n"), 0), [Data::Float(1234.0)]);
        assert_eq!(column(&load("a;b\n1,234;x\n"), 0), [Data::Float(1.234)]);
        assert_eq!(column(&load("a,b\n0.125,x\n1.5,x\n"), 0), [Data::Float(0.125), Data::Float(1.5)]);
    }

    #[test]
    fn keeps_codes_as_text() {
        let text = |t: &str| Data::String(t.into());
        assert_eq!(column(&load("sđt,x\n0912345678,a\n84912345678,b\n"), 0), [text("0912345678"), text("84912345678")]);
        assert_eq!(column(&load("stk,x\n12345678901234567,a\n"), 0), [text("12345678901234567")]);
        assert_eq!(column(&load("mã,x\n=\"0012\",a\n"), 0), [text("0012")]);
        assert_eq!(column(&load("mã,x\n12E5,a\n"), 0), [text("12E5")]);
        assert_eq!(column(&load("số,x\n5,a\n6,b\nchưa rõ,c\n"), 0), [Data::Float(5.0), Data::Float(6.0), text("chưa rõ")]);
    }

    #[test]
    fn reads_dates() {
        assert_eq!(column(&load("d,x\n12/31/2026,a\n1/2/2026,b\n"), 0), [iso("2026-12-31"), iso("2026-01-02")]);
        assert_eq!(column(&load("d,x\n2026-12-31 08:30:00,a\n"), 0), [iso("2026-12-31T08:30:00")]);
        assert_eq!(column(&load("d,x\n1-2-26,a\n"), 0), [iso("2026-02-01")]);
        assert!(matches!(column(&load("d,x\n31/12/2026,a\nsau Tết,b\n"), 0)[0], Data::String(_)));
    }

    #[test]
    fn reads_other_encodings() {
        let text = "Tên\tSố\nĐà Nẵng\t5\n";
        let utf16: Vec<u8> = [0xFF, 0xFE].into_iter().chain(text.encode_utf16().flat_map(u16::to_le_bytes)).collect();
        assert_eq!(read("S".into(), &utf16, Language::Vi).unwrap().unwrap().headers, ["Tên", "Số"]);

        // Windows-1258 ghi dấu thanh tách rời: "ẵ" = "ă" + dấu ngã.
        let windows = b"T\xean,x\n\xd0\xe0 N\xe3\xdeng,1\n";
        let sheet = read("S".into(), windows, Language::Vi).unwrap().unwrap();
        assert_eq!(sheet.headers[0], "Tên");
        let Data::String(city) = &sheet.rows[0][0] else { panic!() };
        assert_eq!(city.nfc().collect::<String>(), "Đà Nẵng");
    }

    #[test]
    fn survives_messy_files() {
        assert!(read("S".into(), b"", Language::Vi).unwrap().is_none());
        assert!(read("S".into(), b"\n\n,,\n", Language::Vi).unwrap().is_none());
        let sheet = load("a,b\n1\n2,3,4\n\"xuống\ndòng\",5\n");
        assert_eq!(sheet.headers, ["a", "b", "Cột 3"]);
        assert_eq!(sheet.rows.len(), 3);
        assert_eq!(load("1,2\n3,4\n").rows.len(), 2);
    }
}
