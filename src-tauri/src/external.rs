//! Gắn liên kết tới file Excel khác vào file vừa ghi, để công thức dạng `'[1]Sheet'!A1` hoạt động.
//! rust_xlsxwriter không hỗ trợ phần này nên phải tự thêm vào gói .xlsx. Kèm theo dữ liệu đệm của các ô được dùng,
//! giống Excel vẫn làm, để công thức tính được cả khi file gốc đang đóng.

use std::{
    io::{Cursor, Read, Write},
    path::Path,
};

use zip::{write::SimpleFileOptions, ZipArchive, ZipWriter};

use crate::{
    error::{AppError, Result},
    formula::Seen,
};

/// (số dòng trong Excel, các ô của dòng đó).
pub type Cells = Vec<(u32, Vec<(String, Seen)>)>;

const HEAD: &str = r#"<?xml version="1.0" encoding="UTF-8" standalone="yes"?>"#;
const RELATIONS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// `dir`: thư mục sẽ chứa file mới, để biết đường dẫn tới `source` là tương đối hay tuyệt đối.
pub fn attach(book: &[u8], source: &Path, dir: &Path, sheet: &str, cells: &Cells) -> Result<Vec<u8>> {
    attach_parts(book, &target(source, dir), sheet, cells).map_err(|e| AppError::new("export_failed").detail(e))
}

fn attach_parts(book: &[u8], target: &str, sheet: &str, cells: &Cells) -> std::result::Result<Vec<u8>, zip::result::ZipError> {
    let mut old = ZipArchive::new(Cursor::new(book))?;
    let mut new = ZipWriter::new(Cursor::new(Vec::new()));
    let options = SimpleFileOptions::default().compression_method(zip::CompressionMethod::Deflated);
    for i in 0..old.len() {
        let mut file = old.by_index(i)?;
        let name = file.name()?.into_owned();
        let edit: Option<(&str, String)> = match name.as_str() {
            "[Content_Types].xml" => Some(("</Types>", r#"<Override PartName="/xl/externalLinks/externalLink1.xml" ContentType="application/vnd.openxmlformats-officedocument.spreadsheetml.externalLink+xml"/></Types>"#.into())),
            "xl/workbook.xml" => Some(("</sheets>", r#"</sheets><externalReferences><externalReference r:id="rIdLink1"/></externalReferences>"#.into())),
            "xl/_rels/workbook.xml.rels" => Some(("</Relationships>", format!(r#"<Relationship Id="rIdLink1" Type="{RELATIONS}/externalLink" Target="externalLinks/externalLink1.xml"/></Relationships>"#))),
            _ => None,
        };
        let Some((mark, text)) = edit else {
            new.raw_copy_file(file)?;
            continue;
        };
        let mut xml = String::new();
        file.read_to_string(&mut xml)?;
        new.start_file(name, options)?;
        new.write_all(xml.replacen(mark, &text, 1).as_bytes())?;
    }
    new.start_file("xl/externalLinks/_rels/externalLink1.xml.rels", options)?;
    let target = escape(target);
    write!(new, r#"{HEAD}<Relationships xmlns="http://schemas.openxmlformats.org/package/2006/relationships"><Relationship Id="rId1" Type="{RELATIONS}/externalLinkPath" Target="{target}" TargetMode="External"/></Relationships>"#)?;
    new.start_file("xl/externalLinks/externalLink1.xml", options)?;
    new.write_all(link_xml(sheet, cells).as_bytes())?;
    Ok(new.finish()?.into_inner())
}

fn link_xml(sheet: &str, cells: &Cells) -> String {
    let mut xml = format!(
        r#"{HEAD}<externalLink xmlns="http://schemas.openxmlformats.org/spreadsheetml/2006/main"><externalBook xmlns:r="{RELATIONS}" r:id="rId1"><sheetNames><sheetName val="{}"/></sheetNames><sheetDataSet><sheetData sheetId="0">"#,
        escape(sheet)
    );
    for (row, cells) in cells {
        xml += &format!(r#"<row r="{row}">"#);
        for (column, cell) in cells {
            let (kind, value) = match cell {
                Seen::Empty => continue,
                Seen::Number(value) => ("", value.to_string()),
                Seen::Text(text) => (r#" t="str""#, escape(text)),
                Seen::Bool(value) => (r#" t="b""#, u8::from(*value).to_string()),
            };
            xml += &format!(r#"<cell r="{column}{row}"{kind}><v>{value}</v></cell>"#);
        }
        xml += "</row>";
    }
    xml + "</sheetData></sheetDataSet></externalBook></externalLink>"
}

/// Excel chỉ hiểu khoảng trắng được mã hoá; chữ có dấu phải để nguyên, nếu không sẽ không tìm thấy file.
fn target(source: &Path, dir: &Path) -> String {
    let encode = |text: &str| text.replace('%', "%25").replace(' ', "%20").replace('#', "%23");
    if source.parent() == Some(dir) {
        return encode(&source.file_name().unwrap_or_default().to_string_lossy());
    }
    format!("file:///{}", encode(source.to_string_lossy().trim_start_matches('/')))
}

fn escape(text: &str) -> String {
    // XML không chứa được ký tự điều khiển.
    let clean = text.chars().filter(|c| !c.is_control() || matches!(c, '\n' | '\t'));
    clean.collect::<String>().replace('&', "&amp;").replace('<', "&lt;").replace('>', "&gt;").replace('"', "&quot;")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn targets_keep_accents() {
        assert_eq!(target(Path::new("/d/Tồn kho 100%.xlsb"), Path::new("/d")), "Tồn%20kho%20100%25.xlsb");
        assert_eq!(target(Path::new("/d/Tồn kho.xlsb"), Path::new("/khác")), "file:///d/Tồn%20kho.xlsb");
    }
}
