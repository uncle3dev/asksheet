//! Ghi kết quả ra một file Excel mới: chỉ có số, hoặc có công thức trỏ vào Sheet dữ liệu.
//! Cách trình bày theo lối dựng báo cáo quen thuộc: dữ liệu một Sheet, báo cáo một Sheet; điều kiện lọc nằm ở ô riêng
//! để sửa là bảng tính lại; có ô kiểm tra tổng các nhóm với tổng cộng.

use std::{
    collections::{BTreeSet, HashSet},
    io::Write,
    path::{Path, PathBuf},
};

use chrono::{NaiveDateTime, Timelike};
use rust_xlsxwriter::{Color, Format, FormatAlign, FormatBorder, Formula, Table as ExcelTable, TableColumn, TableStyle, Workbook, Worksheet, XlsxError};
use serde::{Deserialize, Serialize};

use crate::{
    db::{Cell, ColumnFormat, QueryOutput, Table, WorkbookDb},
    error::{AppError, Result},
    excel::{self, MAX_ROWS},
    external,
    formula::{self, Formulas, RowFormulas, Source},
    pipeline::ResultTable,
    report::{is_time_part, Grid},
    spec::Spec,
    text::{unique, Language},
};

const MAX_COLUMNS: usize = 16_384;
/// Số nguyên lớn hơn mức này bị Excel làm tròn nên phải ghi dạng text.
const MAX_EXACT_INT: i128 = 1 << 53;
/// Chép nhiều ô hơn thì file quá nặng để mở.
const MAX_COPIED_CELLS: usize = 12_000_000;
/// Nhiều nhóm hơn thì công thức kiểm tra quá dài.
const MAX_CHECKED: usize = 60;

/// Kiểu file người dùng chọn.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    /// Chỉ có số đã tính.
    Values,
    /// Công thức, kèm bản sao của Sheet dữ liệu.
    Copy,
    /// Công thức trỏ tới Sheet trong file gốc.
    Link,
}

#[derive(Debug)]
pub struct Exported {
    pub path: PathBuf,
    /// Kiểu thật sự làm được: có câu không viết được bằng công thức.
    pub kind: FileKind,
}

type Written<T> = std::result::Result<T, XlsxError>;

/// Ghi ra một file mới cạnh file gốc; nếu thư mục đó không ghi được thì dùng `fallback_dir`. Không bao giờ ghi đè file có sẵn.
pub fn export(
    db: &WorkbookDb,
    tables: &[ResultTable],
    comments: &[String],
    kind: FileKind,
    fallback_dir: &Path,
    now: NaiveDateTime,
) -> Result<Exported> {
    let failed = |e: XlsxError| AppError::new("export_failed").detail(e);
    let attempts: &[FileKind] = match kind {
        FileKind::Values => &[],
        FileKind::Copy => &[FileKind::Copy],
        FileKind::Link => &[FileKind::Link, FileKind::Copy],
    };
    for &kind in attempts {
        // Không viết được công thức thì vẫn phải có file: thử cách kế tiếp, cuối cùng là ghi số.
        let Ok(Some(source)) = open_source(db, tables, kind) else { continue };
        let Some(book) = with_formulas(db, tables, comments, &source, now).map_err(failed)? else { continue };
        let path = place(&db.path, fallback_dir, now, db.language, |dir| match &book.cached {
            Some(cells) => external::attach(&book.bytes, &db.path, dir, &source.table.name, cells),
            None => Ok(book.bytes.clone()),
        })?;
        return Ok(Exported { path, kind });
    }
    let bytes = with_values(db, tables, comments, now).map_err(failed)?;
    let path = place(&db.path, fallback_dir, now, db.language, |_| Ok(bytes.clone()))?;
    Ok(Exported { path, kind: FileKind::Values })
}

/// `make`: nội dung file, tuỳ theo thư mục sẽ chứa nó.
fn place(
    source: &Path,
    fallback_dir: &Path,
    now: NaiveDateTime,
    language: Language,
    make: impl Fn(&Path) -> Result<Vec<u8>>,
) -> Result<PathBuf> {
    let stem = result_stem(source, now, language);
    let beside = source.parent().unwrap_or(fallback_dir);
    write_new(beside, &stem, &make(beside)?)
        .or_else(|error| {
            if error.kind() == std::io::ErrorKind::StorageFull {
                return Err(error);
            }
            std::fs::create_dir_all(fallback_dir)?;
            let bytes = make(fallback_dir).map_err(|e| std::io::Error::other(e.to_string()))?;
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

/// Sheet dữ liệu mà các công thức sẽ trỏ tới.
struct Opened<'a> {
    table: &'a Table,
    source: Source,
    /// Tên Sheet bản sao trong file mới; `None` khi liên kết tới file gốc.
    copy_name: Option<String>,
}

fn open_source<'a>(db: &'a WorkbookDb, tables: &[ResultTable], kind: FileKind) -> Result<Option<Opened<'a>>> {
    let alias = tables.iter().find_map(|t| match &t.grid {
        Some(grid) => Some(grid.spec.table.clone()),
        None => Spec::read(db, &t.sql).map(|spec| spec.table),
    });
    let Some(table) = alias.and_then(|alias| db.table(&alias)) else { return Ok(None) };
    if kind == FileKind::Link {
        if excel::is_csv(&db.path) {
            return Ok(None);
        }
        let located = excel::read_located(&db.path, &table.name, db.language)?;
        let source = located.map(|located| Source::linked(db, table, &located)).transpose()?.flatten();
        return Ok(source.map(|source| Opened { table, source, copy_name: None }));
    }
    if table.row_count * table.columns.len() > MAX_COPIED_CELLS {
        return Ok(None);
    }
    let name = sheet_name(&table.name, &mut HashSet::new());
    Ok(Some(Opened { table, source: Source::copied(db, table, &name)?, copy_name: Some(name) }))
}

struct Book {
    bytes: Vec<u8>,
    /// Dữ liệu đệm của file gốc, khi công thức liên kết sang đó.
    cached: Option<external::Cells>,
}

enum Plan<'a> {
    Grid(Formulas<'a>),
    Rows(RowFormulas),
    Values,
}

/// `None` khi không có bảng nào viết được bằng công thức.
fn with_formulas(
    db: &WorkbookDb,
    tables: &[ResultTable],
    comments: &[String],
    opened: &Opened<'_>,
    now: NaiveDateTime,
) -> Written<Option<Book>> {
    let source = &opened.source;
    let grids: Vec<Option<Grid>> = tables
        .iter()
        .map(|t| t.grid.clone().or_else(|| Spec::read(db, &t.sql).and_then(|spec| Grid::flat(spec, t.output.clone()))))
        .collect();
    let plans: Vec<Plan> = tables
        .iter()
        .zip(&grids)
        .map(|(table, grid)| {
            let grid = grid.as_ref().and_then(|grid| formula::prepare(db, grid, source).ok().flatten()).map(Plan::Grid);
            let rows = || formula::for_rows(db, &table.sql, &table.output.rows, source).ok().flatten().map(Plan::Rows);
            grid.or_else(rows).unwrap_or(Plan::Values)
        })
        .collect();
    if plans.iter().all(|plan| matches!(plan, Plan::Values)) {
        return Ok(None);
    }

    let language = db.language;
    let mut workbook = Workbook::new();
    let mut taken: HashSet<String> = opened.copy_name.iter().map(|name| name.to_lowercase()).collect();
    write_comments(&mut workbook, comments, &mut taken, language)?;
    let together = side_by_side(tables);
    let mut page: Option<(usize, u16)> = None;
    for (i, (table, plan)) in tables.iter().zip(&plans).enumerate() {
        match plan {
            Plan::Values => {
                let sheet = workbook.add_worksheet().set_name(sheet_name(&title_of(table, language), &mut taken))?;
                write_plain(sheet, table)?;
            }
            Plan::Rows(rows) => {
                let sheet = workbook.add_worksheet().set_name(sheet_name(&title_of(table, language), &mut taken))?;
                write_table(sheet, &table.output, (0, 0), &|r, c| rows.cells[r][c].clone(), None)?;
                finish(sheet, &table.output)?;
            }
            Plan::Grid(formulas) => {
                let Some(grid) = &grids[i] else { continue };
                // Các bảng cùng điều kiện và cùng nhóm theo dòng thì đặt cạnh nhau trên một Sheet.
                let (index, left) = match page.filter(|_| together) {
                    Some(page) => page,
                    None => {
                        let name = if together { language.pick("Bao_Cao", "Report").into() } else { title_of(table, language) };
                        workbook.add_worksheet().set_name(sheet_name(&name, &mut taken))?;
                        (workbook.worksheets().len() - 1, 0)
                    }
                };
                let sheet = workbook.worksheet_from_index(index)?;
                let first = left == 0;
                let top = heading_rows(formulas.inputs.len());
                let inputs = (INPUT_ROW, 1);
                write_table(sheet, &grid.output, (top, left), &|r, c| formulas.cell(r, c, (top, left), inputs), Some(grid))?;
                if first {
                    write_inputs(sheet, formulas, language)?;
                }
                if let Some(check) = check_formula(grid, (top, left)) {
                    let row = INPUT_ROW + formulas.inputs.len() as u32;
                    write_check(sheet, row, left, &check, language)?;
                }
                fit(sheet, &[(left, &grid.output)])?;
                let heading = Heading { title: table.title.as_deref(), source: &source_note(db, &opened.table.name, now), first };
                write_heading(sheet, left, &heading)?;
                page = Some((index, left + grid.output.columns.len() as u16 + 1));
            }
        }
    }
    let mut cached = None;
    if let Some(name) = &opened.copy_name {
        write_copy(&mut workbook, db, opened.table, name)?;
    } else {
        let mut used = BTreeSet::new();
        let mut rows = Some(BTreeSet::new());
        for plan in &plans {
            match plan {
                Plan::Grid(formulas) => {
                    used.extend(&formulas.used);
                    rows = None;
                }
                Plan::Rows(list) => {
                    used.extend(&list.used);
                    if let Some(rows) = &mut rows {
                        rows.extend(&list.rows);
                    }
                }
                Plan::Values => {}
            }
        }
        cached = Some(source.cached(&used, rows.as_ref()));
    }
    Ok(Some(Book { bytes: workbook.save_to_buffer()?, cached }))
}

fn with_values(db: &WorkbookDb, tables: &[ResultTable], comments: &[String], now: NaiveDateTime) -> Written<Vec<u8>> {
    let language = db.language;
    let mut workbook = Workbook::new();
    let mut taken = HashSet::new();
    write_comments(&mut workbook, comments, &mut taken, language)?;
    if side_by_side(tables) {
        let sheet = workbook.add_worksheet().set_name(sheet_name(language.pick("Bao_Cao", "Report"), &mut taken))?;
        let top = heading_rows(0);
        let mut left = 0;
        for table in tables {
            write_table(sheet, &table.output, (top, left), &|_, _| None, table.grid.as_ref())?;
            left += table.output.columns.len() as u16 + 1;
        }
        let mut left = 0;
        let placed = tables.iter().map(|table| {
            let at = left;
            left += table.output.columns.len() as u16 + 1;
            (at, &table.output)
        });
        fit(sheet, &placed.collect::<Vec<_>>())?;
        let mut left = 0;
        for table in tables {
            let name = table.grid.as_ref().and_then(|grid| db.table(&grid.spec.table)).map(|t| t.name.as_str()).unwrap_or_default();
            write_heading(sheet, left, &Heading { title: table.title.as_deref(), source: &source_note(db, name, now), first: left == 0 })?;
            left += table.output.columns.len() as u16 + 1;
        }
    } else {
        for table in tables {
            let sheet = workbook.add_worksheet().set_name(sheet_name(&title_of(table, language), &mut taken))?;
            write_plain(sheet, table)?;
        }
    }
    workbook.save_to_buffer()
}

/// Các bảng của một báo cáo có bậc nhóm hoặc cột trải ngang, và chia dòng giống nhau.
fn side_by_side(tables: &[ResultTable]) -> bool {
    let rows = |t: &ResultTable| t.grid.as_ref().map(|grid| (grid.depth, format!("{:?}", &grid.groups[..grid.depth])));
    let first = tables.first().and_then(rows);
    let wide = tables.iter().filter_map(|t| t.grid.as_ref()).any(|grid| grid.groups.len() > 1);
    wide && first.is_some() && tables.iter().all(|t| rows(t) == first)
}

fn title_of(table: &ResultTable, language: Language) -> String {
    let title = table.title.clone().filter(|_| table.grid.is_none());
    title.unwrap_or_else(|| language.pick("Ket_Qua", "Result").into())
}

fn source_note(db: &WorkbookDb, sheet: &str, now: NaiveDateTime) -> String {
    let file = db.path.file_name().unwrap_or_default().to_string_lossy();
    let day = now.format("%d/%m/%Y");
    db.language.pick(
        format!("Nguồn: Sheet \"{sheet}\" của file {file}. Lập ngày {day}."),
        format!("Source: sheet \"{sheet}\" in {file}. Made on {day}."),
    )
}

const INPUT_ROW: u32 = 3;

/// Dòng tiêu đề của bảng: sau tên báo cáo, nguồn, các điều kiện và dòng kiểm tra.
fn heading_rows(inputs: usize) -> u32 {
    if inputs == 0 { INPUT_ROW + 2 } else { INPUT_ROW + inputs as u32 + 2 }
}

struct Heading<'a> {
    title: Option<&'a str>,
    source: &'a str,
    first: bool,
}

fn write_heading(sheet: &mut Worksheet, left: u16, heading: &Heading) -> Written<()> {
    if let Some(title) = heading.title {
        sheet.write_string_with_format(0, left, title, &Format::new().set_bold().set_font_size(14))?;
    }
    if heading.first {
        sheet.write_string_with_format(1, left, heading.source, &Format::new().set_italic().set_font_color(Color::Gray))?;
    }
    Ok(())
}

/// Ô điều kiện mà công thức đọc: chữ xanh nền vàng, theo lối đánh dấu ô nhập quen thuộc của bảng tính.
fn write_inputs(sheet: &mut Worksheet, formulas: &Formulas, language: Language) -> Written<()> {
    let fill = || Format::new().set_font_color(Color::RGB(0x0000FF)).set_background_color(Color::RGB(0xFFF9DB)).set_border(FormatBorder::Thin);
    for (i, input) in formulas.inputs.iter().enumerate() {
        let row = INPUT_ROW + i as u32;
        sheet.write_string_with_format(row, 0, &input.label, &Format::new().set_bold())?;
        let style = if input.editable { fill() } else { Format::new() };
        let style = if let Cell::DateTime(_) = input.value { style.set_num_format("dd/mm/yyyy") } else { style };
        write_cell(sheet, (row, 1), &input.value, &style)?;
        if input.editable {
            let hint = language.pick("Sửa ô này, cả bảng sẽ tính lại.", "Change this cell and the whole table recalculates.");
            sheet.insert_note(row, 1, &rust_xlsxwriter::Note::new(hint).add_author_prefix(false))?;
        }
    }
    Ok(())
}

/// Tổng các nhóm trừ tổng cộng; khác 0 là có nhóm chưa nằm trong bảng, vd sau khi đổi điều kiện.
fn check_formula(grid: &Grid, at: (u32, u16)) -> Option<Formula> {
    let last = grid.rows.len().checked_sub(1).filter(|&r| grid.rows[r].is_empty() && grid.depth > 0)?;
    let c = grid.slots.len() - 1;
    let adds_up = grid.slots[c].as_ref()?.measure.as_ref()?.call.adds_up();
    let parts: Vec<usize> = (0..last).filter(|&r| grid.rows[r].len() == 1).collect();
    if !adds_up || parts.is_empty() || parts.len() > MAX_CHECKED {
        return None;
    }
    let letter = rust_xlsxwriter::utility::column_number_to_name(at.1 + c as u16);
    let cell = |r: usize| format!("{letter}{}", at.0 as usize + r + 2);
    let sum = parts.into_iter().map(cell).collect::<Vec<_>>().join("+");
    Some(Formula::new(format!("ROUND({sum}-{},2)", cell(last))).set_result("0"))
}

fn write_check(sheet: &mut Worksheet, row: u32, left: u16, check: &Formula, language: Language) -> Written<()> {
    let (label, format) = language.pick(
        ("Kiểm tra: tổng các nhóm so với tổng cộng", "\"Lệch \"#,##0.##;\"Lệch \"-#,##0.##;\"Khớp\""),
        ("Check: groups against the total", "\"Off by \"#,##0.##;\"Off by \"-#,##0.##;\"OK\""),
    );
    let muted = Format::new().set_font_color(Color::Gray);
    sheet.write_string_with_format(row, left, label, &muted)?;
    sheet.write_formula_with_format(row, left + 1, check, &muted.clone().set_num_format(format).set_align(FormatAlign::Left))?;
    Ok(())
}

fn write_comments(workbook: &mut Workbook, comments: &[String], taken: &mut HashSet<String>, language: Language) -> Written<()> {
    if comments.is_empty() {
        return Ok(());
    }
    let sheet = workbook.add_worksheet().set_name(sheet_name(language.pick("Nhan_Xet", "Comments"), taken))?;
    sheet.write_string_with_format(0, 0, language.pick("Nhận xét", "Comments"), &Format::new().set_bold())?;
    let wrap = Format::new().set_text_wrap();
    for (r, comment) in comments.iter().enumerate() {
        sheet.write_string_with_format(r as u32 + 1, 0, comment, &wrap)?;
    }
    sheet.set_column_width(0, 100)?;
    Ok(())
}

/// Bản sao Sheet dữ liệu, dạng Table để thêm dòng thì công thức tự lấy thêm.
fn write_copy(workbook: &mut Workbook, db: &WorkbookDb, table: &Table, name: &str) -> Written<()> {
    let sql = format!("SELECT * FROM \"{}\"", table.alias);
    let output = db.query(&sql).map_err(|e| XlsxError::ParameterError(e.to_string()))?;
    let sheet = workbook.add_worksheet().set_name(name)?;
    write_table(sheet, &output, (0, 0), &|_, _| None, None)?;
    let headers: Vec<_> = output.columns.iter().map(|column| TableColumn::new().set_header(&column.name)).collect();
    let style = ExcelTable::new().set_columns(&headers).set_style(TableStyle::Light1);
    // Bảng thiếu kiểu Table vẫn dùng được, nên lỗi ở đây không đáng để hỏng cả file.
    let _ = sheet.add_table(0, 0, output.rows.len() as u32, output.columns.len() as u16 - 1, &style);
    sheet.set_freeze_panes(1, 0)?;
    fit(sheet, &[(0, &output)])
}

/// Tên Sheet hợp lệ: tối đa 31 ký tự, không có ký tự cấm, không trùng.
fn sheet_name(name: &str, taken: &mut HashSet<String>) -> String {
    let clean: String = name.chars().filter(|c| !"[]:*?/\\'".contains(*c)).take(27).collect();
    let clean = clean.trim();
    unique(if clean.is_empty() { "Sheet" } else { clean }.to_string(), "_", taken)
}

fn write_plain(sheet: &mut Worksheet, table: &ResultTable) -> Written<()> {
    write_table(sheet, &table.output, (0, 0), &|_, _| None, table.grid.as_ref())?;
    finish(sheet, &table.output)
}

fn finish(sheet: &mut Worksheet, output: &QueryOutput) -> Written<()> {
    sheet.set_freeze_panes(1, 0)?;
    if !output.columns.is_empty() {
        sheet.autofilter(0, 0, output.rows.len() as u32, output.columns.len() as u16 - 1)?;
    }
    fit(sheet, &[(0, output)])
}

/// Cột vừa với nội dung. `autofit` không tính dấu phân cách hàng nghìn và chữ đậm nên số lớn hiện thành "####".
fn fit(sheet: &mut Worksheet, tables: &[(u16, &QueryOutput)]) -> Written<()> {
    sheet.set_autofit_max_width(420);
    sheet.autofit();
    for (left, output) in tables {
        for (c, column) in output.columns.iter().enumerate() {
            let decimals = match column.format {
                ColumnFormat::Integer => 0,
                ColumnFormat::Decimal => 3,
                _ => continue,
            };
            let digits = |value: f64| {
                let whole = format!("{:.0}", value.abs()).len();
                whole + (whole - 1) / 3 + decimals + usize::from(value < 0.0)
            };
            let numbers = output.rows.iter().filter_map(|row| crate::analysis::number(&row[c])).map(digits).max().unwrap_or(0);
            // Tiêu đề còn nút lọc; điều kiện kiểu ngày nằm cùng cột với số cũng cần đủ chỗ.
            let wanted = (numbers + 2).max(column.name.chars().count() + 4).clamp(12, 55);
            sheet.set_column_width(left + c as u16, wanted as f64 * 1.1)?;
        }
    }
    Ok(())
}

fn number_format(format: ColumnFormat) -> Option<&'static str> {
    Some(match format {
        ColumnFormat::Integer => "#,##0",
        ColumnFormat::Decimal => "#,##0.00",
        ColumnFormat::Date => "dd/mm/yyyy",
        ColumnFormat::DateTime => "dd/mm/yyyy hh:mm",
        ColumnFormat::Plain => return None,
    })
}

/// Ghi một bảng từ ô `at`. `formula`: công thức của từng ô, nếu có. `grid`: để tô dòng tổng và thụt lề nhóm con.
fn write_table(
    sheet: &mut Worksheet,
    output: &QueryOutput,
    at: (u32, u16),
    formula: &dyn Fn(usize, usize) -> Option<String>,
    grid: Option<&Grid>,
) -> Written<()> {
    if at.1 as usize + output.columns.len() > MAX_COLUMNS || at.0 as usize + output.rows.len() > MAX_ROWS {
        return Err(XlsxError::RowColumnLimitError);
    }
    let header = Format::new()
        .set_bold()
        .set_background_color("#E2F0E8")
        .set_align(FormatAlign::VerticalCenter)
        .set_text_wrap();
    for (c, column) in output.columns.iter().enumerate() {
        let place = (at.0, at.1 + c as u16);
        let key = grid.and_then(|grid| Some((grid, grid.slots[c].as_ref()?.key.as_ref()?)));
        match key {
            // Công thức so sánh với ô tiêu đề, nên tiêu đề phải giữ đúng kiểu số hoặc ngày.
            Some((grid, key)) if matches!(key.value, Cell::Int(_) | Cell::Float(_) | Cell::DateTime(_)) => {
                let prefix = column.name.trim_end_matches(|c: char| c.is_ascii_digit()).replace('"', "");
                let pattern = match key.value {
                    Cell::DateTime(_) => "dd/mm/yyyy".to_string(),
                    _ if is_time_part(&grid.groups[key.group]) && !prefix.is_empty() => format!("\"{prefix}\"0"),
                    _ => "General".into(),
                };
                write_cell(sheet, place, &key.value, &header.clone().set_num_format(pattern).set_align(FormatAlign::Right))?;
            }
            _ => {
                sheet.write_string_with_format(place.0, place.1, &column.name, &header)?;
            }
        }
    }

    let depth = grid.map_or(0, |grid| grid.depth);
    let levels = grid.map(Grid::levels).unwrap_or_default();
    // Dòng thường, dòng tổng của nhóm, dòng tổng cộng.
    let styles: Vec<[Format; 3]> = output
        .columns
        .iter()
        .map(|column| {
            let base = number_format(column.format).map_or_else(Format::new, |pattern| Format::new().set_num_format(pattern));
            let group = base.clone().set_bold().set_background_color("#F4F8F6");
            let total = base.clone().set_bold().set_border_top(FormatBorder::Thin).set_background_color("#E2F0E8");
            [base, group, total]
        })
        .collect();
    let counts: Vec<[Format; 3]> = styles.iter().map(|set| set.clone().map(|style| style.set_num_format("#,##0;-#,##0;\"-\""))).collect();
    for (r, row) in output.rows.iter().enumerate() {
        let level = levels.get(r).copied();
        let kind = match level {
            Some(0) if depth > 0 => 2,
            Some(level) if level < depth => 1,
            _ => 0,
        };
        for (c, cell) in row.iter().enumerate() {
            let place = (at.0 + r as u32 + 1, at.1 + c as u16);
            let style = &styles[c][kind];
            if let Some(formula) = formula(r, c) {
                // Ô trống trong bảng chéo thì công thức ra 0, hiện thành dấu gạch cho dễ nhìn.
                let plain = output.columns[c].format != ColumnFormat::Decimal && grid.is_some();
                let style = if plain { &counts[c][kind] } else { style };
                let result = match cell {
                    Cell::Null => "0".to_string(),
                    Cell::DateTime(at) => formula::serial(*at).to_string(),
                    other => other.clone().plain(),
                };
                sheet.write_formula_with_format(place.0, place.1, Formula::new(formula).set_result(result), style)?;
                continue;
            }
            match level.filter(|level| c == 0 && *level > 1) {
                Some(level) => write_cell(sheet, place, cell, &style.clone().set_indent(level as u8 - 1))?,
                None => write_cell(sheet, place, cell, style)?,
            }
        }
    }
    Ok(())
}

fn write_cell(sheet: &mut Worksheet, (r, c): (u32, u16), cell: &Cell, format: &Format) -> Written<()> {
    match cell {
        Cell::Null => {
            if *format != Format::new() {
                sheet.write_blank(r, c, format)?;
            }
        }
        Cell::Bool(value) => {
            sheet.write_boolean_with_format(r, c, *value, format)?;
        }
        Cell::Int(value) if value.abs() > MAX_EXACT_INT => {
            sheet.write_string_with_format(r, c, value.to_string(), format)?;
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
            sheet.write_string_with_format(r, c, text, format)?;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::{collections::HashMap, io::Read, sync::LazyLock};

    use chrono::NaiveDate;
    use regex::Regex;

    use super::*;
    use crate::report;

    fn now() -> NaiveDateTime {
        NaiveDate::from_ymd_opt(2026, 12, 31).unwrap().and_hms_opt(17, 8, 0).unwrap()
    }

    #[test]
    fn result_name_does_not_pile_up_timestamps() {
        let first = result_stem(Path::new("/a/Bán hàng.xlsx"), now(), Language::Vi);
        assert_eq!(first, "Bán hàng_ket_qua_20261231_1708");
        let again = Path::new("/a").join(format!("{first}.xlsx"));
        assert_eq!(result_stem(&again, now(), Language::Vi), first);
        assert_eq!(result_stem(&again, now(), Language::En), "Bán hàng_result_20261231_1708");
    }

    /// Dữ liệu bắt đầu ở B3, có dòng tổng ở cuối mà app sẽ bỏ.
    fn stock(dir: &Path) -> WorkbookDb {
        let path = dir.join("Tồn kho 100%.xlsx");
        let mut book = Workbook::new();
        let sheet = book.add_worksheet().set_name("Xe 'mới' 2").unwrap();
        let date = Format::new().set_num_format("dd/mm/yyyy");
        for (c, title) in ["Chi nhánh", "Ngày nhập", "Số ngày", "HM Tồn", "Nhóm xe", "Giá", "Số lượng"].iter().enumerate() {
            sheet.write(2, c as u16 + 1, *title).unwrap();
        }
        let ranges = ["<30 Ngày", "30-60 ngày", ">365 ngày"];
        for i in 0..40u32 {
            let r = i + 3;
            sheet.write(r, 1, ["Thủ Đức", "Gò Vấp", "Quận 1"][i as usize % 3]).unwrap();
            let day = NaiveDate::from_ymd_opt(2026, 10 + i % 3, 1 + i % 28).unwrap();
            sheet.write_with_format(r, 2, &day, &date).unwrap();
            let days = [5, 30, 45, 400][i as usize % 4];
            sheet.write(r, 3, days).unwrap();
            sheet.write(r, 4, ranges[if days < 30 { 0 } else { 1 + usize::from(days > 60) }]).unwrap();
            if i % 7 != 0 {
                sheet.write(r, 5, ["Vision", "SH*"][i as usize % 2]).unwrap();
            }
            sheet.write(r, 6, f64::from(i) * 1.5 + 10.0).unwrap();
            sheet.write(r, 7, 1 + i % 2).unwrap();
        }
        sheet.write(43, 1, "Tổng cộng").unwrap();
        sheet.write(43, 7, 60).unwrap();
        book.save(&path).unwrap();
        WorkbookDb::load(&path, Language::Vi).unwrap()
    }

    fn tables(db: &WorkbookDb, question: &str, sql: &str) -> Vec<ResultTable> {
        let output = db.query(sql).unwrap();
        match report::build(db, question, sql, &output).unwrap() {
            Some(report) => crate::pipeline::tables_of(report),
            None => vec![ResultTable { title: None, output, grid: None, sql: sql.into() }],
        }
    }

    /// Mọi phần của file .xlsx dưới dạng chữ.
    fn parts(path: &Path) -> HashMap<String, String> {
        let mut zip = zip::ZipArchive::new(std::fs::File::open(path).unwrap()).unwrap();
        (0..zip.len())
            .map(|i| {
                let mut file = zip.by_index(i).unwrap();
                let mut text = String::new();
                file.read_to_string(&mut text).unwrap();
                (file.name().unwrap().into_owned(), text)
            })
            .collect()
    }

    fn formulas(path: &Path) -> Vec<String> {
        static FORMULA: LazyLock<Regex> = LazyLock::new(|| Regex::new("<f>([^<]*)</f>").unwrap());
        let parts = parts(path);
        let sheets = (1..9).filter_map(|n| parts.get(&format!("xl/worksheets/sheet{n}.xml")));
        let text = |f: &str| f.replace("&lt;", "<").replace("&gt;", ">").replace("&quot;", "\"").replace("&amp;", "&");
        sheets.flat_map(|xml| FORMULA.captures_iter(xml).map(|f| text(&f[1])).collect::<Vec<_>>()).collect()
    }

    const CROSS: &str = "SELECT hm_ton, chi_nhanh, SUM(so_luong) AS \"Số xe\" FROM xe_moi_2 WHERE so_ngay >= 30 GROUP BY 1, 2";

    #[test]
    fn writes_formulas_that_read_the_copied_sheet() {
        let dir = tempfile::tempdir().unwrap();
        let db = stock(dir.path());
        let tables = tables(&db, "theo HM tồn và chi nhánh", CROSS);
        let made = export(&db, &tables, &[], FileKind::Copy, dir.path(), now()).unwrap();
        assert_eq!(made.kind, FileKind::Copy);
        let found = formulas(&made.path);
        let data = "'Xe mới 2'!";
        // Bảng bắt đầu ở dòng 7: điều kiện ở B4, kiểm tra ở dòng 5.
        assert_eq!(found[0], "ROUND(D8+D9+D10-D11,2)");
        assert_eq!(
            found[1],
            format!("SUMIFS({data}$G$2:$G$41,{data}$C$2:$C$41,\">=\"&$B$4,{data}$A$2:$A$41,\"=\"&$A8,{data}$D$2:$D$41,\"=\"&B$7)")
        );
        assert_eq!(found.len(), 1 + 4 * 3);
        let again = WorkbookDb::load(&made.path, Language::Vi).unwrap();
        assert_eq!(again.tables.iter().map(|t| t.name.as_str()).collect::<Vec<_>>(), ["Bao_Cao", "Xe mới 2"]);
        assert_eq!(again.tables[1].row_count, 40);
    }

    #[test]
    fn links_to_the_cells_of_the_source_file() {
        let dir = tempfile::tempdir().unwrap();
        let db = stock(dir.path());
        let tables = tables(&db, "theo HM tồn và chi nhánh", CROSS);
        let made = export(&db, &tables, &[], FileKind::Link, dir.path(), now()).unwrap();
        assert_eq!(made.kind, FileKind::Link);
        let data = "'[1]Xe ''mới'' 2'!";
        assert_eq!(
            formulas(&made.path)[1],
            format!("SUMPRODUCT(ISNUMBER({data}$D$4:$D$43)*({data}$D$4:$D$43>=$B$4)*({data}$B$4:$B$43=$A8)*({data}$E$4:$E$43=B$7),{data}$H$4:$H$43)")
        );
        let parts = parts(&made.path);
        assert!(parts["xl/externalLinks/_rels/externalLink1.xml.rels"].contains("Target=\"Tồn%20kho%20100%25.xlsx\""));
        let link = &parts["xl/externalLinks/externalLink1.xml"];
        assert!(link.contains("<sheetName val=\"Xe 'mới' 2\"/>") && link.contains("<cell r=\"B4\" t=\"str\"><v>Thủ Đức</v></cell>"), "{link}");
        assert!(!link.contains("r=\"G4\""), "chỉ đệm cột được dùng");
        assert!(parts["xl/workbook.xml"].contains("<externalReferences>") && parts["[Content_Types].xml"].contains("externalLink1.xml"));
        // File gốc không bị đụng tới.
        assert_eq!(WorkbookDb::load(&db.path, Language::Vi).unwrap().tables.len(), 1);
    }

    /// Các dạng câu hỏi khác: công thức nào cũng đã được app tính thử trước khi ghi.
    #[test]
    fn covers_common_questions() {
        let dir = tempfile::tempdir().unwrap();
        let db = stock(dir.path());
        for (sql, start) in [
            ("SELECT SUM(gia) FROM xe_moi_2", "SUM('Xe mới 2'!$F$2:$F$41)"),
            ("SELECT COUNT(*) FROM xe_moi_2 WHERE chi_nhanh = 'Quận 1'", "COUNTIFS('Xe mới 2'!$A$2:$A$41,\"=\"&$B$4)"),
            ("SELECT COUNT(*) FROM xe_moi_2 WHERE chua(chi_nhanh, 'quan')", "COUNTIFS('Xe mới 2'!$A$2:$A$41,\"=\"&$B$4)"),
            ("SELECT AVG(gia) FROM xe_moi_2 WHERE ngay_nhap >= DATE '2026-11-01'", "IFERROR(AVERAGEIFS('Xe mới 2'!$F$2:$F$41,'Xe mới 2'!$B$2:$B$41,\">=\"&$B$4),\"\")"),
            // Dấu * là ký tự đại diện trong SUMIFS nên phải dùng SUMPRODUCT.
            ("SELECT nhom_xe, SUM(gia) FROM xe_moi_2 GROUP BY 1", "SUMPRODUCT(('Xe mới 2'!$E$2:$E$41=$A"),
            ("SELECT COUNT(*) FROM xe_moi_2 WHERE chi_nhanh IN ('Quận 1', 'Gò Vấp')", "SUMPRODUCT((('Xe mới 2'!$A$2:$A$41=\"Gò Vấp\")+"),
            ("SELECT strftime(ngay_nhap, '%Y-%m') AS t, SUM(gia) FROM xe_moi_2 GROUP BY 1", "SUMIFS('Xe mới 2'!$F$2:$F$41,'Xe mới 2'!$B$2:$B$41,\">=\"&DATE(LEFT($A"),
            ("SELECT month(ngay_nhap) AS t, chi_nhanh, SUM(gia) FROM xe_moi_2 GROUP BY 1, 2", "SUMPRODUCT(('Xe mới 2'!$B$2:$B$41<>\"\")*(MONTH('Xe mới 2'!$B$2:$B$41)="),
            // Phép tính giữa các cột trong hàm gộp: lợi nhuận, thành tiền.
            ("SELECT chi_nhanh, SUM(gia - so_luong) FROM xe_moi_2 GROUP BY 1", "SUMIFS('Xe mới 2'!$F$2:$F$41,'Xe mới 2'!$A$2:$A$41,\"=\"&$A"),
            ("SELECT chi_nhanh, SUM(gia * so_luong) FROM xe_moi_2 GROUP BY 1", "SUMPRODUCT(('Xe mới 2'!$A$2:$A$41=$A"),
            ("SELECT SUM(gia * so_luong / 2) FROM xe_moi_2", "SUMPRODUCT(ISNUMBER('Xe mới 2'!$F$2:$F$41)*1,(('Xe mới 2'!$F$2:$F$41*'Xe mới 2'!$G$2:$G$41)/2))"),
            ("SELECT chi_nhanh, AVG(gia * so_luong) FROM xe_moi_2 GROUP BY 1", "IFERROR(SUMPRODUCT(('Xe mới 2'!$A$2:$A$41=$A"),
            ("SELECT chi_nhanh, gia * so_luong AS tien FROM xe_moi_2 WHERE so_ngay > 60", "'Xe mới 2'!A5"),
        ] {
            let tables = tables(&db, "x", sql);
            for kind in [FileKind::Copy, FileKind::Link] {
                let made = export(&db, &tables, &[], kind, dir.path(), now()).unwrap();
                assert_eq!(made.kind, kind, "{sql}");
                let found = formulas(&made.path);
                assert!(kind == FileKind::Link || found.iter().any(|f| f.starts_with(start)), "{sql}: {:?}", &found[..found.len().min(3)]);
            }
        }
    }

    /// Dòng thiếu một trong hai số bị bỏ qua, nên không được tách thành hai phép SUMIFS.
    #[test]
    fn skips_rows_with_a_missing_number() {
        let dir = tempfile::tempdir().unwrap();
        let csv = dir.path().join("a.csv");
        std::fs::write(&csv, "ten,gia ban,gia von,ghi chu\nA,10,4,x\nA,7,,5\nB,,3,x\nB,9,1,x\n").unwrap();
        let db = WorkbookDb::load(&csv, Language::Vi).unwrap();
        let export = |sql: &str| export(&db, &tables(&db, "x", sql), &[], FileKind::Copy, dir.path(), now()).unwrap();
        let made = export("SELECT ten, SUM(gia_ban - gia_von) AS lai FROM a GROUP BY 1");
        let found = formulas(&made.path);
        assert!(found.iter().any(|f| f.contains("ISNUMBER('a'!$B$2:$B$5)*ISNUMBER('a'!$C$2:$C$5),('a'!$B$2:$B$5-'a'!$C$2:$C$5))")), "{found:?}");
        // Chia cho ô trống là lỗi trong Excel.
        assert_eq!(export("SELECT ten, SUM(gia_ban / gia_von) AS x FROM a GROUP BY 1").kind, FileKind::Values);
    }

    #[test]
    fn falls_back_to_values() {
        let dir = tempfile::tempdir().unwrap();
        let db = stock(dir.path());
        for sql in ["SELECT COUNT(DISTINCT nhom_xe) FROM xe_moi_2", "SELECT chi_nhanh, SUM(gia) * 100 / (SELECT SUM(gia) FROM xe_moi_2) FROM xe_moi_2 GROUP BY 1"] {
            let made = export(&db, &tables(&db, "x", sql), &[], FileKind::Link, dir.path(), now()).unwrap();
            assert_eq!(made.kind, FileKind::Values, "{sql}");
            assert!(formulas(&made.path).is_empty());
        }
        let csv = dir.path().join("a.csv");
        std::fs::write(&csv, "ten,so\nA,1\nB,2\n").unwrap();
        let db = WorkbookDb::load(&csv, Language::Vi).unwrap();
        let sql = format!("SELECT ten, SUM(so) FROM {} GROUP BY 1", db.tables[0].alias);
        // CSV không liên kết được nên chép dữ liệu sang.
        assert_eq!(export(&db, &tables(&db, "x", &sql), &[], FileKind::Link, dir.path(), now()).unwrap().kind, FileKind::Copy);
    }
}
