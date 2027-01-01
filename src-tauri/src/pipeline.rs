//! Câu hỏi tiếng Việt → SQL → chạy → tự sửa tối đa một lần → file Excel mới.

use std::{path::Path, sync::Arc, time::Duration};

use serde::Serialize;
use tokio_util::sync::CancellationToken;

use crate::{
    analysis,
    db::{Cell, QueryOutput, Table, WorkbookDb},
    delivery::{self, Delivery, Mode},
    error::{AppError, Result},
    export::{self, Exported, FileKind},
    guard, names,
    llm::{self, Assistant, Limits, Previous},
    report::{self, Grid, Report},
    sheets,
    spec::{self, Spec},
    text::Language,
};


#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Reading,
    Thinking,
    /// Câu SQL đầu bị lỗi, AI đang sửa lại.
    Repairing,
    Querying,
    /// Chỉ khi phân tích: app tự tính số.
    Calculating,
    /// AI đọc kết quả rồi trả lời hoặc nhận xét.
    Commenting,
    Exporting,
}

/// Một bảng kết quả; `title` chỉ có khi phân tích ra nhiều bảng.
#[derive(Debug)]
pub struct ResultTable {
    pub title: Option<String>,
    pub output: QueryOutput,
    /// Cách tính từng ô, khi app tự bày lại bảng (có tổng phụ, tổng cộng).
    pub grid: Option<Grid>,
    /// Câu SQL của riêng bảng này.
    pub sql: String,
}

#[derive(Debug)]
pub struct Answer {
    pub sql: String,
    pub repaired: bool,
    /// Sheet được chọn để phân tích.
    pub analyzed_sheet: Option<String>,
    pub comments: Vec<String>,
    pub tables: Vec<ResultTable>,
    /// `None` khi trả lời ngay trong chat, hoặc không có dòng nào khớp.
    pub file: Option<Exported>,
}

/// Một câu hỏi cùng những gì người dùng chọn kèm.
#[derive(Clone, Copy)]
pub struct Request<'a> {
    pub question: &'a str,
    pub previous: &'a [Previous],
    pub mode: Mode,
    pub file_kind: FileKind,
}

pub async fn run(
    workbook: Arc<WorkbookDb>,
    request: Request<'_>,
    assistant: &impl Assistant,
    fallback_dir: &Path,
    cancel: &CancellationToken,
    progress: impl Fn(Step) + Send + Sync,
) -> Result<Answer> {
    let Request { question, previous, mode, file_kind } = request;
    if analysis::is_requested(question, &workbook.tables) {
        progress(Step::Calculating);
        if let Some(answer) = analyze(&workbook, question, assistant, cancel, &progress).await? {
            if mode == Mode::File || mode == Mode::Auto && delivery::asks_for_file(question) {
                return export(answer, &workbook, file_kind, fallback_dir, &progress).await;
            }
            return Ok(answer);
        }
    }
    let mut answer = query_once(&workbook, question, previous, assistant, cancel, &progress).await?;
    if answer.tables[0].output.rows.is_empty() {
        return Ok(answer);
    }
    let mut notes = Vec::new();
    let mut digest = None;
    if let Some(report) = arrange(&workbook, question, &answer, assistant, cancel).await? {
        digest = Some(Digest { output: report.digest(), facts: report.facts(workbook.language), measures: report.measures() });
        notes = report.notes.clone();
        answer.sql = report.sql.clone();
        answer.tables = tables_of(report);
    }
    let (comments, wants_file) =
        reply(&answer.sql, &answer.tables[0].output, digest.as_ref(), &request, workbook.language, assistant, cancel, &progress).await?;
    answer.comments = notes.into_iter().chain(comments).collect();
    if wants_file { export(answer, &workbook, file_kind, fallback_dir, &progress).await } else { Ok(answer) }
}

pub fn tables_of(report: Report) -> Vec<ResultTable> {
    let tables = report.sections.into_iter().map(|section| ResultTable {
        title: Some(section.title),
        output: section.grid.output.clone(),
        grid: Some(section.grid),
        sql: report.sql.clone(),
    });
    tables.collect()
}

/// Phần của bảng báo cáo đưa cho AI đọc.
struct Digest {
    /// Chỉ các dòng tổng, để biết câu trả lời ngắn hay dài.
    output: QueryOutput,
    facts: Vec<report::Fact>,
    measures: Vec<String>,
}

/// Câu trả lời để hiện trong chat, và có tạo file hay không. `digest`: có khi kết quả là bảng báo cáo.
#[allow(clippy::too_many_arguments)]
async fn reply(
    sql: &str,
    output: &QueryOutput,
    digest: Option<&Digest>,
    request: &Request<'_>,
    language: Language,
    assistant: &impl Assistant,
    cancel: &CancellationToken,
    progress: &(impl Fn(Step) + Send + Sync),
) -> Result<(Vec<String>, bool)> {
    let question = request.question;
    let output = digest.map_or(output, |digest| &digest.output);
    let facts = digest.map(|digest| &digest.facts[..]).unwrap_or_default();
    let decided = match request.mode {
        // Bảng báo cáo là câu trả lời, chỉ tạo file khi người dùng nói rõ.
        Mode::Auto if digest.is_some() && !delivery::asks_for_file(question) && delivery::readable(output, language) => Some(Delivery::Chat),
        Mode::Auto => delivery::decide(question, sql, output, language),
        Mode::Answer => Some(Delivery::Chat),
        Mode::File => Some(Delivery::File),
    };
    let wants_file = decided == Some(Delivery::File);
    if wants_file && request.mode == Mode::Auto || !delivery::readable(output, language) {
        return Ok((Vec::new(), wants_file));
    }
    progress(Step::Commenting);
    let table = match digest {
        Some(digest) => analysis::facts_text(facts, &digest.measures, language),
        None => output.as_text(language),
    };
    match ask(assistant, &llm::answer_messages(&table, question, decided.is_none(), language), cancel).await {
        Ok(text) if decided.is_none() && text.contains(llm::WANTS_FILE) => Ok((Vec::new(), true)),
        Ok(text) => {
            let mut lines = analysis::trusted_answer(&text, &table, question, output.rows.len());
            lines.retain(|line| analysis::agrees(line, question, facts, language));
            // Câu dẫn không có số nào ("như sau:") thì không phải câu trả lời.
            if !lines.iter().any(|line| line.contains(|c: char| c.is_ascii_digit())) && !facts.is_empty() {
                lines = analysis::plain_answer(facts, language);
            }
            if let ([], [row]) = (&lines[..], &output.rows[..]) {
                let pairs = output.columns.iter().zip(row).map(|(column, cell)| format!("{}: {}.", column.name, analysis::show(cell, language)));
                lines = pairs.take(4).collect();
            }
            Ok((lines, wants_file))
        }
        Err(error) if error.code == "cancelled" => Err(error),
        // AI lỗi thì vẫn còn bảng kết quả.
        Err(_) => Ok((analysis::plain_answer(facts, language), wants_file)),
    }
}

/// Người dùng xem trong chat rồi mới muốn có file: tính lại đúng câu đó và ghi ra Excel.
pub async fn export_answer(
    workbook: Arc<WorkbookDb>,
    question: String,
    sql: String,
    comments: Vec<String>,
    analyzed: bool,
    file_kind: FileKind,
    fallback_dir: &Path,
) -> Result<Exported> {
    let db = workbook.clone();
    let tables = blocking(move || {
        if !analyzed {
            let output = db.query(&sql)?;
            return Ok(match report::build(&db, &question, &sql, &output)? {
                Some(report) => tables_of(report),
                None => vec![ResultTable { title: None, output, grid: None, sql }],
            });
        }
        let analysis = analysis::compute(&db, &question)?.ok_or_else(|| AppError::new("export_failed"))?;
        Ok(titled(analysis.sections))
    })
    .await?;
    let answer = Answer { sql: String::new(), repaired: false, analyzed_sheet: None, comments, tables, file: None };
    let answer = export(answer, &workbook, file_kind, fallback_dir, &|_| {}).await?;
    answer.file.ok_or_else(|| AppError::new("export_failed"))
}

fn titled(sections: Vec<analysis::Section>) -> Vec<ResultTable> {
    sections.into_iter().map(|section| ResultTable { title: Some(section.title), output: section.output, grid: None, sql: section.sql }).collect()
}

async fn analyze(
    workbook: &Arc<WorkbookDb>,
    question: &str,
    assistant: &impl Assistant,
    cancel: &CancellationToken,
    progress: &(impl Fn(Step) + Send + Sync),
) -> Result<Option<Answer>> {
    let (db, asked) = (workbook.clone(), question.to_string());
    let computed = interruptible(workbook, cancel, move || analysis::compute(&db, &asked)).await?;
    let Some(analysis) = computed else { return Ok(None) };

    progress(Step::Commenting);
    let messages = llm::comment_messages(&analysis.prompt(), question, analysis.has_blanks(), workbook.language);
    let comments = match ask(assistant, &messages, cancel).await {
        Ok(reply) => analysis.trusted_comments(&reply),
        Err(error) if error.code == "cancelled" => return Err(error),
        // AI lỗi thì vẫn còn bảng số và các ý chính đã tính.
        Err(_) => analysis.facts.clone(),
    };
    Ok(Some(Answer {
        sql: analysis.sql(),
        repaired: false,
        comments,
        analyzed_sheet: Some(analysis.sheet),
        tables: titled(analysis.sections),
        file: None,
    }))
}

/// Cấu trúc của cả file, nếu đủ ngắn để gửi một lần.
fn whole_schema(workbook: &WorkbookDb, limits: Limits) -> Option<String> {
    let schemas = [true, false].into_iter().map(|with_samples| workbook.schema_prompt(with_samples));
    schemas.into_iter().find(|schema| schema.chars().count() <= limits.schema_chars)
}

fn pick_messages(workbook: &WorkbookDb, question: &str, previous: &[Previous], limits: Limits) -> Vec<llm::Message> {
    let (catalog, hidden) = sheets::catalog(&workbook.tables, question, limits.catalog_chars);
    llm::pick_messages(&catalog, &hidden, question, previous, limits.sheets)
}

/// Lời nhắn đầu tiên AI sẽ nhận khi người dùng hỏi về file này, chỉ thiếu câu hỏi: cho AI đọc trước lúc họ còn đang gõ.
pub fn opening(workbook: &WorkbookDb) -> Vec<llm::Message> {
    match whole_schema(workbook, Limits::LOCAL) {
        Some(schema) => {
            llm::question_messages(&schema, "", &[], chrono::Local::now().date_naive(), workbook.language)
        }
        None => pick_messages(workbook, "", &[], Limits::LOCAL),
    }
}

async fn query_once(
    workbook: &Arc<WorkbookDb>,
    question: &str,
    previous: &[Previous],
    assistant: &impl Assistant,
    cancel: &CancellationToken,
    progress: &(impl Fn(Step) + Send + Sync),
) -> Result<Answer> {
    progress(Step::Thinking);
    let limits = assistant.limits();
    let (schema, offered) = match whole_schema(workbook, limits) {
        Some(schema) => (schema, workbook.tables.iter().collect()),
        None => {
            let reply = ask(assistant, &pick_messages(workbook, question, previous, limits), cancel).await?;
            let chosen = sheets::choose(workbook, question, previous, &reply, limits.sheets);
            sheets::describe(&chosen, limits.schema_chars).ok_or_else(|| AppError::new("prompt_too_long"))?
        }
    };
    let first = write_query(workbook, &schema, &offered, question, previous, assistant, cancel, progress).await?;
    let (sql, concept) = match first {
        Written::Done(answer) => return Ok(answer),
        Written::Missing { sql, concept } => (sql, concept),
    };
    // File nhiều Sheet: chỉ tiêu đó có thể nằm ở Sheet mà AI không chọn, nên thử thêm một lần trước khi từ chối.
    let about = guard::tables_about(concept, &workbook.tables);
    if offered.len() < workbook.tables.len() && !about.is_empty() {
        let about: Vec<_> = about.into_iter().take(limits.sheets).collect();
        if let Some((schema, offered)) = sheets::describe(&about, limits.schema_chars) {
            progress(Step::Thinking);
            let again = write_query(workbook, &schema, &offered, question, previous, assistant, cancel, progress).await?;
            if let Written::Done(answer) = again {
                return Ok(answer);
            }
        }
    }
    let reason = workbook.language.pick(format!("không có cột \"{concept}\""), format!("there is no \"{concept}\" column"));
    Err(AppError::new("cannot_answer").param("reason", reason).detail(format!("SQL:\n{sql}")))
}

enum Written {
    Done(Answer),
    /// Câu SQL lấy cột khác thay cho chỉ tiêu không có trong các Sheet đã đưa cho AI.
    Missing { sql: String, concept: &'static str },
}

/// Nhờ AI viết SQL từ cấu trúc các Sheet `offered`, chạy thử và sửa nếu cần.
#[allow(clippy::too_many_arguments)]
async fn write_query(
    workbook: &Arc<WorkbookDb>,
    schema: &str,
    offered: &[&Table],
    question: &str,
    previous: &[Previous],
    assistant: &impl Assistant,
    cancel: &CancellationToken,
    progress: &(impl Fn(Step) + Send + Sync),
) -> Result<Written> {
    let today = chrono::Local::now().date_naive();
    let messages = llm::question_messages(schema, question, previous, today, workbook.language);
    let gathered = |reply: String| llm::extract_sql(&reply).map(|sql| report::gather(workbook, &sql).unwrap_or(sql));
    let mut sql = gathered(ask(assistant, &messages, cancel).await?)?;

    progress(Step::Querying);
    let mut repaired = false;
    let mut output = match query(workbook, &sql, cancel).await {
        Err(error) if error.code.starts_with("sql_") => {
            progress(Step::Repairing);
            let message = error.detail.as_deref().unwrap_or(error.code);
            let retry = llm::repair_messages(messages.clone(), &sql, message);
            sql = gathered(ask(assistant, &retry, cancel).await?)?;
            repaired = true;
            progress(Step::Querying);
            query(workbook, &sql, cancel).await
        }
        other => other,
    }
    .map_err(|error| {
        let detail = error.detail.clone().unwrap_or_default();
        error.detail(format!("{detail}\n\nSQL:\n{sql}"))
    })?;
    let found = review(workbook, &sql, question);
    if !found.is_empty() {
        progress(Step::Repairing);
        let reply = ask(assistant, &llm::correction_messages(messages.clone(), &sql, &found), cancel).await;
        if cancel.is_cancelled() {
            return Err(AppError::new("cancelled"));
        }
        if let Ok(better) = reply.and_then(&gathered) {
            // Chỉ nhận câu sửa khi nó chạy được và thật sự bớt sai.
            match query(workbook, &better, cancel).await {
                Ok(rows) if review(workbook, &better, question).len() < found.len() => {
                    (sql, output, repaired) = (better, rows, true);
                }
                Err(error) if error.code == "cancelled" => return Err(error),
                _ => {}
            }
        }
    }
    if found.is_empty() && guard::forgot_grouping(&sql, question, output.rows.len()) {
        let column = guard::asked_column(question, &workbook.used_tables(&sql));
        let reply = ask(assistant, &llm::grouping_messages(messages, &sql, column), cancel).await;
        if cancel.is_cancelled() {
            return Err(AppError::new("cancelled"));
        }
        if let Ok(grouped) = reply.and_then(&gathered) {
            // Câu cũ vẫn chạy được, nên chỉ thay khi câu mới thật sự chia ra nhiều nhóm.
            match query(workbook, &grouped, cancel).await {
                Ok(found) if found.rows.len() > 1 => (sql, output) = (grouped, found),
                Err(error) if error.code == "cancelled" => return Err(error),
                _ => {}
            }
        }
    }
    if names::found_nothing(&output) {
        if let Some(loose) = names::match_partially(&sql) {
            match query(workbook, &loose, cancel).await {
                Ok(found) if !names::found_nothing(&found) => (sql, output) = (loose, found),
                Err(error) if error.code == "cancelled" => return Err(error),
                _ => {}
            }
        }
    }
    // AI lấy số từ Sheet ngoài danh sách thì phải xét chính Sheet đó.
    let used = workbook.used_tables(&sql);
    let strayed = used.iter().any(|table| !offered.iter().any(|known| known.alias == table.alias));
    let checked = if strayed { &used[..] } else { offered };
    if let Some(concept) = guard::missing_concept(&sql, question, checked, workbook.language) {
        return Ok(Written::Missing { sql, concept });
    }
    let tables = vec![ResultTable { title: None, output, grid: None, sql: sql.clone() }];
    Ok(Written::Done(Answer { sql, repaired, analyzed_sheet: None, comments: Vec::new(), tables, file: None }))
}

/// Chỗ câu SQL không khớp với file hoặc với câu hỏi.
fn review(workbook: &WorkbookDb, sql: &str, question: &str) -> Vec<String> {
    let Ok(parsed) = workbook.parse(sql) else { return Vec::new() };
    let (used, named) = (workbook.used_tables(sql), sheets::pointed(&workbook.tables, question));
    let conditions = spec::text_conditions(&parsed);
    let mut found = guard::mistakes(sql, question, &conditions, &used, &named);
    found.extend(guard::summed_unit_price(sql, question, &used));
    let groups = spec::grouped_columns(&parsed).into_iter().map(|alias| {
        let name = used.iter().flat_map(|t| &t.columns).find(|c| c.alias == alias).map(|c| c.name.clone());
        (alias.clone(), name.unwrap_or(alias))
    });
    found.extend(guard::extra_groups(question, &groups.collect::<Vec<_>>()));
    // Câu tính nhiều mức cùng lúc thì mỗi cột lọc một kiểu, không xét chung được.
    let whole = Spec::read(workbook, sql).filter(|_| !sql.to_lowercase().contains("case ") && !sql.to_lowercase().contains("filter"));
    if let (Some(spec), [table]) = (whole, &used[..]) {
        for column in table.columns.iter().filter(|c| !c.values.is_empty()) {
            let listed: Vec<String> = conditions.iter().filter(|(alias, _)| *alias == column.alias).map(|(_, value)| value.clone()).collect();
            let kept = spec.over_filtered(workbook, &format!("DISTINCT \"{}\"", column.alias)).and_then(|sql| workbook.query(&sql));
            let Ok(kept) = kept else { continue };
            let kept: Vec<String> = kept.rows.into_iter().flatten().filter(|cell| *cell != Cell::Null).map(Cell::plain).collect();
            found.extend(guard::wrong_ranges(question, &column.alias, &column.values, &kept, &listed));
            found.extend(guard::misses_boundary(sql, question, &column.alias, &column.values));
        }
    }
    found
}

/// Bày kết quả thành bảng báo cáo: AI chọn cột nào theo dòng, cột nào nằm ngang, app tính số.
async fn arrange(
    workbook: &Arc<WorkbookDb>,
    question: &str,
    answer: &Answer,
    assistant: &impl Assistant,
    cancel: &CancellationToken,
) -> Result<Option<report::Report>> {
    let (db, asked, sql, output) =
        (workbook.clone(), question.to_string(), answer.sql.clone(), answer.tables[0].output.clone());
    let choices = interruptible(workbook, cancel, move || {
        if report::has_layout(&sql) { Ok(None) } else { report::choices(&db, &asked, &sql, &output) }
    })
    .await?;
    let (db, asked, output) = (workbook.clone(), question.to_string(), answer.tables[0].output.clone());
    let mut layouts = Vec::new();
    if let Some((choices, may_add)) = choices {
        match ask(assistant, &llm::layout_messages(&choices, question, may_add), cancel).await {
            Ok(reply) => layouts = report::read_layouts(&reply, choices.len()),
            Err(error) if error.code == "cancelled" => return Err(error),
            // AI không chọn được thì app dùng cách bày mặc định.
            Err(_) => {}
        }
    }
    let sql = answer.sql.clone();
    interruptible(workbook, cancel, move || {
        let sql = report::with_layouts(&db, &asked, &sql, &output, &layouts)?;
        report::build(&db, &asked, &sql, &output)
    })
    .await
}

async fn export(
    mut answer: Answer,
    workbook: &Arc<WorkbookDb>,
    file_kind: FileKind,
    fallback_dir: &Path,
    progress: &(impl Fn(Step) + Send + Sync),
) -> Result<Answer> {
    if answer.tables.iter().all(|table| table.output.rows.is_empty()) {
        return Ok(answer);
    }
    progress(Step::Exporting);
    let (db, fallback) = (workbook.clone(), fallback_dir.to_path_buf());
    blocking(move || {
        let now = chrono::Local::now().naive_local();
        answer.file = Some(export::export(&db, &answer.tables, &answer.comments, file_kind, &fallback, now)?);
        Ok(answer)
    })
    .await
}

async fn ask(assistant: &impl Assistant, messages: &[llm::Message], cancel: &CancellationToken) -> Result<String> {
    tokio::select! {
        () = cancel.cancelled() => Err(AppError::new("cancelled")),
        reply = assistant.complete(messages) => reply,
    }
}

async fn query(workbook: &Arc<WorkbookDb>, sql: &str, cancel: &CancellationToken) -> Result<QueryOutput> {
    let (db, sql) = (workbook.clone(), sql.to_string());
    interruptible(workbook, cancel, move || db.query(&sql)).await
}

/// Chạy việc nặng trên DuckDB, dừng được giữa chừng.
async fn interruptible<T: Send + 'static>(
    workbook: &WorkbookDb,
    cancel: &CancellationToken,
    work: impl FnOnce() -> Result<T> + Send + 'static,
) -> Result<T> {
    let work = blocking(work);
    tokio::pin!(work);
    loop {
        tokio::select! {
            output = &mut work => {
                return if cancel.is_cancelled() { Err(AppError::new("cancelled")) } else { output };
            }
            () = cancel.cancelled() => {
                // Lặp lại vì lệnh ngắt không có tác dụng nếu DuckDB chưa kịp bắt đầu chạy.
                workbook.interrupt.interrupt();
                tokio::time::sleep(Duration::from_millis(50)).await;
            }
        }
    }
}

pub async fn blocking<T: Send + 'static>(work: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    tokio::task::spawn_blocking(work).await.map_err(|e| AppError::new("internal").detail(e))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::PathBuf;
    use rust_xlsxwriter::{Format, Workbook};
    use std::sync::Mutex;

    fn auto<'a>(question: &'a str, previous: &'a [Previous]) -> Request<'a> {
        Request { question, previous, mode: Mode::Auto, file_kind: FileKind::Values }
    }

    struct Script {
        replies: Mutex<Vec<&'static str>>,
        seen: Mutex<Vec<String>>,
    }

    impl Script {
        fn new(replies: &[&'static str]) -> Self {
            Self { replies: Mutex::new(replies.iter().rev().copied().collect()), seen: Mutex::default() }
        }
    }

    impl Assistant for Script {
        async fn complete(&self, messages: &[llm::Message]) -> Result<String> {
            self.seen.lock().unwrap().push(serde_json::to_string(messages).unwrap());
            Ok(self.replies.lock().unwrap().pop().expect("gọi AI quá số lần cho phép").to_string())
        }
    }

    fn sales_file(dir: &Path) -> PathBuf {
        let path = dir.join("Bán hàng.xlsx");
        let date = Format::new().set_num_format("dd/mm/yyyy");
        let mut book = Workbook::new();
        let sheet = book.add_worksheet().set_name("Tháng 12").unwrap();
        sheet.write(0, 0, "BÁO CÁO BÁN HÀNG").unwrap();
        for (c, title) in ["Ngày", "Chi nhánh", "Doanh thu"].iter().enumerate() {
            sheet.write(2, c as u16, *title).unwrap();
        }
        let rows = [((2026, 12, 1), "Hà Nội", 100.5), ((2026, 12, 2), "Đà Nẵng", 200.0), ((2026, 11, 3), "Hà Nội", 50.0)];
        for (r, ((y, m, d), branch, amount)) in rows.into_iter().enumerate() {
            let day = chrono::NaiveDate::from_ymd_opt(y, m, d).unwrap();
            let r = r as u32 + 3;
            sheet.write_with_format(r, 0, &day, &date).unwrap();
            sheet.write(r, 1, branch).unwrap();
            sheet.write(r, 2, amount).unwrap();
        }
        book.save(&path).unwrap();
        path
    }

    async fn ask_file(path: &Path, ai: &Script, steps: &Mutex<Vec<Step>>) -> Result<Answer> {
        let db = Arc::new(WorkbookDb::load(path, Language::Vi)?);
        let fallback = path.parent().unwrap().join("fallback");
        run(db, auto("câu hỏi, xuất ra file", &[]), ai, &fallback, &CancellationToken::new(), |s| steps.lock().unwrap().push(s)).await
    }

    #[tokio::test]
    async fn repairs_once_exports_and_continues_on_result() {
        let dir = tempfile::tempdir().unwrap();
        let source = sales_file(dir.path());
        let original = std::fs::read(&source).unwrap();
        let steps = Mutex::default();
        let ai = Script::new(&[
            "SELECT chinhanh FROM thang_12",
            "```sql\nSELECT chi_nhanh, max(ngay), SUM(doanh_thu) AS \"Tổng doanh thu\" FROM thang_12 WHERE month(ngay) = 12 GROUP BY 1 ORDER BY 3 DESC;\n```",
        ]);
        let answer = ask_file(&source, &ai, &steps).await.unwrap();
        assert!(answer.repaired);
        assert_eq!(
            *steps.lock().unwrap(),
            [Step::Thinking, Step::Querying, Step::Repairing, Step::Querying, Step::Exporting]
        );
        let seen = std::mem::take(&mut *ai.seen.lock().unwrap());
        assert!(seen[1].contains("chinhanh") && seen[1].contains("Binder Error"), "{}", seen[1]);

        // File mới nằm cạnh file gốc, file gốc không đổi, đọc lại đúng tên cột và kiểu ngày.
        let file = answer.file.unwrap().path;
        assert_eq!(file.parent(), source.parent());
        assert_eq!(std::fs::read(&source).unwrap(), original);
        let again = WorkbookDb::load(&file, Language::Vi).unwrap();
        assert_eq!(again.tables[0].name, "Ket_Qua");
        let prompt = again.schema_prompt(true);
        assert!(prompt.contains("chi_nhanh VARCHAR -- \"Chi nhánh\""), "{prompt}");
        assert!(prompt.contains("DATE -- \"Lớn nhất Ngày\""), "{prompt}");
        assert!(prompt.contains("| Đà Nẵng | 2026-12-02 | 200 |"), "{prompt}");

        // Chạy lần nữa trong cùng phút không ghi đè kết quả trước.
        let ai = Script::new(&["SELECT * FROM thang_12"]);
        let second = ask_file(&source, &ai, &Mutex::default()).await.unwrap().file.unwrap().path;
        assert_ne!(second, file);
        assert!(file.exists());
    }

    /// File có quá nhiều Sheet để gửi hết cấu trúc thì AI chọn Sheet trước, chứ app không từ chối.
    #[tokio::test]
    async fn picks_sheets_when_the_workbook_is_too_big_for_the_prompt() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Tổng hợp.xlsx");
        let mut book = Workbook::new();
        for s in 0..55 {
            let sheet = book.add_worksheet().set_name(if s == 40 { "Tồn kho".into() } else { format!("Báo cáo {s}") }).unwrap();
            for c in 0..25u16 {
                sheet.write(0, c, format!("Chỉ tiêu thứ {c} của kỳ {s}")).unwrap();
                sheet.write(1, c, s + u32::from(c)).unwrap();
            }
        }
        book.save(&path).unwrap();
        let ai = Script::new(&["41, 3", "SELECT chi_tieu_thu_0_cua_ky_40 FROM ton_kho"]);
        let answer = ask_file(&path, &ai, &Mutex::default()).await.unwrap();
        assert_eq!(answer.tables[0].output.rows, [[crate::db::Cell::Int(40)]]);
        let seen = std::mem::take(&mut *ai.seen.lock().unwrap());
        assert!(seen[0].contains("41. Tồn kho (1 dòng): ") && seen[0].contains("55. Báo cáo 54"), "{}", seen[0]);
        assert!(seen[1].contains("Bảng ton_kho ") && seen[1].contains("Bảng bao_cao_2 "));
        assert!(seen[1].matches("(Sheet \\\"").count() <= 7, "{}", seen[1]);
        assert!(seen.iter().all(|prompt| prompt.chars().count() < 20_000));
    }

    /// AI chọn nhầm Sheet không có chỉ tiêu được hỏi: thử lại với Sheet có chỉ tiêu đó rồi mới từ chối.
    #[tokio::test]
    async fn tries_sheets_that_mention_the_missing_measure() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("Tổng hợp.xlsx");
        let mut book = Workbook::new();
        for s in 0..55 {
            let sheet = book.add_worksheet().set_name(if s == 40 { "DATA_TỒN".into() } else { format!("Báo cáo {s}") }).unwrap();
            for c in 0..25u16 {
                sheet.write(0, c, format!("Chỉ tiêu thứ {c} của kỳ {s}")).unwrap();
                sheet.write(1, c, s + u32::from(c)).unwrap();
            }
        }
        book.save(&path).unwrap();
        let wrong = "SELECT SUM(chi_tieu_thu_0_cua_ky_0) AS \"Tổng tồn kho\" FROM bao_cao_0";
        let right = "SELECT SUM(chi_tieu_thu_0_cua_ky_40) AS \"Tổng tồn kho\" FROM data_ton";
        let ai = Script::new(&["1", wrong, right]);
        let answer = ask_file(&path, &ai, &Mutex::default()).await.unwrap();
        assert_eq!(answer.sql, right);
        assert!(ai.seen.lock().unwrap()[2].contains("Bảng data_ton "));

        let refused = ask_file(&path, &Script::new(&["1", wrong, wrong]), &Mutex::default()).await.unwrap_err();
        assert_eq!(refused.code, "cannot_answer");
    }

    /// Hỏi để biết thì trả lời ngay trong chat, không tạo file; cần file thì bấm xuất sau vẫn ra đúng số đó.
    #[tokio::test]
    async fn answers_in_chat_and_exports_later() {
        let dir = tempfile::tempdir().unwrap();
        let path = sales_file(dir.path());
        let files = || std::fs::read_dir(dir.path()).unwrap().count();
        let db = Arc::new(WorkbookDb::load(&path, Language::Vi).unwrap());
        let cancel = CancellationToken::new();
        let steps = Mutex::new(Vec::new());
        let sql = "SELECT chi_nhanh, SUM(doanh_thu) AS \"Tổng\" FROM thang_12 GROUP BY 1 ORDER BY 2 DESC";
        let ai = Script::new(&[
            "SELECT chi_nhanh, SUM(doanh_thu) AS \"Tổng\" FROM thang_12 GROUP BY 1 ORDER BY 2 DESC",
            "Đà Nẵng bán cao nhất với 200.\nHà Nội đạt 150,5.\nChênh nhau 49,5.",
        ]);
        let answer = run(db.clone(), auto("chi nhánh nào bán chạy nhất", &[]), &ai, dir.path(), &cancel, |s| steps.lock().unwrap().push(s))
            .await
            .unwrap();
        assert_eq!(answer.sql, sql);
        assert_eq!(answer.comments, ["Đà Nẵng bán cao nhất với 200.", "Hà Nội đạt 150,5."]);
        assert_eq!(*steps.lock().unwrap(), [Step::Thinking, Step::Querying, Step::Commenting]);
        assert!(ai.seen.lock().unwrap()[1].contains("Đà Nẵng: 200"));
        assert!(answer.file.is_none() && files() == 1);
        // Cùng kết quả đó nhưng người dùng cần bảng để dùng tiếp: AI chọn tạo file.
        let ai = Script::new(&["SELECT chi_nhanh FROM thang_12", "TAO_FILE"]);
        let listed = run(db.clone(), auto("liệt kê các chi nhánh", &[]), &ai, dir.path(), &cancel, |_| {}).await.unwrap();
        assert!(listed.file.is_some() && listed.comments.is_empty());

        let file = export_answer(db.clone(), "x".into(), answer.sql, answer.comments, false, FileKind::Values, dir.path()).await.unwrap();
        let names: Vec<_> = WorkbookDb::load(&file.path, Language::Vi).unwrap().tables.iter().map(|t| t.name.clone()).collect();
        assert_eq!(names, ["Nhan_Xet", "Ket_Qua"]);

        let before = files();
        let ai = Script::new(&["- Hà Nội thấp hơn Đà Nẵng."]);
        let question = "phân tích doanh thu";
        let answer = run(db.clone(), auto(question, &[]), &ai, dir.path(), &cancel, |_| {}).await.unwrap();
        assert!(answer.file.is_none() && answer.analyzed_sheet.is_some() && files() == before);
        let file = export_answer(db, question.into(), answer.sql, answer.comments, true, FileKind::Values, dir.path()).await.unwrap();
        assert!(WorkbookDb::load(&file.path, Language::Vi).unwrap().tables.len() > 2);
    }

    /// Kiểu người dùng tự chọn được ưu tiên hơn cách nói trong câu hỏi và lựa chọn của AI.
    #[tokio::test]
    async fn obeys_the_chosen_mode() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&sales_file(dir.path()), Language::Vi).unwrap());
        let cancel = CancellationToken::new();
        let rows = "SELECT chi_nhanh FROM thang_12";
        let many = "SELECT i FROM range(60) t(i)";
        for (question, mode, sql, commented, filed) in [
            ("liệt kê chi nhánh rồi xuất ra excel", Mode::Answer, rows, true, false),
            ("có những chi nhánh nào", Mode::File, rows, true, true),
            // Dài quá thì AI không nhận xét, vì không đọc hết được.
            ("liệt kê", Mode::Answer, many, false, false),
            ("liệt kê", Mode::File, many, false, true),
            ("phân tích doanh thu", Mode::File, "- Hà Nội thấp hơn Đà Nẵng.", true, true),
            ("phân tích doanh thu rồi xuất ra excel", Mode::Answer, "- Hà Nội thấp hơn Đà Nẵng.", true, false),
        ] {
            let ai = Script::new(&[sql, "Có Hà Nội và Đà Nẵng."]);
            let request = Request { question, previous: &[], mode, file_kind: FileKind::Values };
            let answer = run(db.clone(), request, &ai, dir.path(), &cancel, |_| {}).await.unwrap();
            assert_eq!((!answer.comments.is_empty(), answer.file.is_some()), (commented, filed), "{question} {mode:?}");
        }
    }

    /// Hỏi "theo chi nhánh" mà AI chỉ cộng tổng: nhắc đúng một lần, vẫn không chia được thì giữ câu đầu.
    #[tokio::test]
    async fn reminds_the_ai_to_group_once() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&sales_file(dir.path()), Language::Vi).unwrap());
        let total = "SELECT COUNT(*) FROM thang_12";
        for (second, rows) in [("SELECT chi_nhanh, COUNT(*) FROM thang_12 GROUP BY 1", 2), (total, 1), ("SELECT hong", 1)] {
            let ai = Script::new(&[total, second]);
            let answer =
                query_once(&db, "bao nhiêu đơn theo chi nhánh", &[], &ai, &CancellationToken::new(), &|_| {}).await.unwrap();
            assert_eq!(answer.tables[0].output.rows.len(), rows);
            assert_eq!(answer.sql, if rows == 2 { second } else { total });
        }
    }

    /// Chữ do app sinh ra phải là tiếng Anh; chỉ tên cột và dữ liệu trong file còn tiếng Việt.
    #[tokio::test]
    async fn analyses_in_english() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&quarter_file(dir.path()), Language::En).unwrap());
        let ai = Script::new(&["- Revenue rose 50.6% from 10/2026 to 12/2026.\n- Invented 123,456,789."]);
        let answer =
            run(db.clone(), auto("analyze this file and export it", &[]), &ai, dir.path(), &CancellationToken::new(), |_| {}).await.unwrap();
        assert_eq!(answer.comments, ["Revenue rose 50.6% from 10/2026 to 12/2026."]);
        let titles: Vec<_> = answer.tables.iter().map(|t| t.title.clone().unwrap()).collect();
        assert_eq!(titles.first().unwrap(), "Overview");
        assert_eq!(titles.last().unwrap(), "By month");

        let analysis = analysis::compute(&db, "analyze").unwrap().unwrap();
        assert!(analysis.facts.iter().any(|f| f.contains("in 12/2026 rose 18.1% compared with 11/2026")), "{:?}", analysis.facts);
        let headers = answer.tables.iter().flat_map(|t| &t.output.columns).map(|c| &c.name);
        for text in analysis.facts.iter().chain(headers) {
            for word in ["Tổng ", "Số dòng", "Tháng", "tháng", "Trung bình", "cao nhất", "Tỷ trọng", "(Trống)", "chiếm"] {
                assert!(!text.contains(word), "{text}");
            }
        }
        let file = answer.file.unwrap().path;
        assert!(file.file_name().unwrap().to_string_lossy().contains("_result_"));
        assert_eq!(WorkbookDb::load(&file, Language::En).unwrap().tables[0].name, "Comments");
    }

    #[tokio::test]
    async fn reads_csv_and_exports_excel_beside_it() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("Đơn hàng.CSV");
        let content = "Mã KH;Ngày bán;Chi nhánh;Doanh thu\r\n\
                       0012;01/12/2026;Hà Nội;1.500.000\r\n\
                       0345;13/12/2026;Đà Nẵng;2.000.000,5\r\n\
                       0012;30/11/2026;Hà Nội;700.000\r\n\
                       Tổng cộng;;;4.200.000,5\r\n";
        std::fs::write(&source, content).unwrap();
        let ai = Script::new(&["SELECT ma_kh, ngay_ban, doanh_thu FROM don_hang WHERE month(ngay_ban) = 12 ORDER BY 3"]);
        let answer = ask_file(&source, &ai, &Mutex::default()).await.unwrap();
        assert!(ai.seen.lock().unwrap()[0].contains("ngay_ban DATE"));
        assert_eq!(answer.tables[0].output.rows.len(), 2);

        let file = answer.file.unwrap().path;
        assert_eq!(file.parent(), source.parent());
        assert_eq!(file.extension().unwrap(), "xlsx");
        assert_eq!(std::fs::read_to_string(&source).unwrap(), content);
        let prompt = WorkbookDb::load(&file, Language::Vi).unwrap().schema_prompt(true);
        assert!(prompt.contains("| 0012 | 2026-12-01 | 1500000 |"), "{prompt}");
        assert!(prompt.contains("| 0345 | 2026-12-13 | 2000000.5 |"), "{prompt}");
    }

    #[tokio::test]
    async fn gives_up_after_one_repair() {
        let dir = tempfile::tempdir().unwrap();
        let ai = Script::new(&["SELECT a FROM thang_12", "SELECT b FROM thang_12", "SELECT 1"]);
        let error = ask_file(&sales_file(dir.path()), &ai, &Mutex::default()).await.unwrap_err();
        assert_eq!(error.code, "sql_column");
        assert!(error.detail.unwrap().contains("SELECT b"));
        assert_eq!(ai.seen.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn empty_result_creates_no_file() {
        let dir = tempfile::tempdir().unwrap();
        let ai = Script::new(&["SELECT * FROM thang_12 WHERE bang(chi_nhanh, 'Huế')"]);
        let answer = ask_file(&sales_file(dir.path()), &ai, &Mutex::default()).await.unwrap();
        assert!(answer.file.is_none());
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
    }

    #[tokio::test]
    async fn analyses_with_computed_numbers_and_exports_sheets() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&quarter_file(dir.path()), Language::Vi).unwrap());
        let ai = Script::new(&["- Số bịa 123.456.789 đồng.\n- CN Hà Nội dẫn đầu."]);
        let steps = Mutex::new(Vec::new());
        let answer = run(db.clone(), auto("phân tích file này rồi xuất ra excel", &[]), &ai, dir.path(), &CancellationToken::new(), |s| {
            steps.lock().unwrap().push(s);
        })
        .await
        .unwrap();
        assert_eq!(*steps.lock().unwrap(), [Step::Calculating, Step::Commenting, Step::Exporting]);
        assert_eq!(answer.comments, ["CN Hà Nội dẫn đầu."]);
        // Nhóm "(Trống)" không được tính là nhóm thấp nhất.
        let facts = analysis::compute(&db, "phân tích").unwrap().unwrap().facts;
        assert!(facts.iter().any(|f| f.contains("thấp nhất theo Chi nhánh: CN Hồ Chí Minh")), "{facts:?}");
        // 13.865.000 → 17.675.000 → 20.880.000
        assert!(facts.contains(&"Tháng 12/2026 tăng 18,1% so với tháng 11/2026.".to_string()), "{facts:?}");
        assert!(facts.iter().any(|f| f.contains("đến tháng 12/2026") && f.contains("tăng 50,6%")), "{facts:?}");
        assert!(facts.contains(&"Có 12 dòng chưa điền Chi nhánh, bạn nên kiểm tra lại.".to_string()), "{facts:?}");
        assert_eq!(answer.analyzed_sheet.as_deref(), Some("Bán hàng"));
        let titles: Vec<_> = answer.tables.iter().filter_map(|t| t.title.as_deref()).collect();
        assert_eq!(titles, ["Tổng quan", "Theo Chi nhánh", "Theo Khách hàng", "Theo tháng"]);

        // Tổng các nhóm phải bằng tổng của file, và không lẫn dòng "Tổng cộng".
        let total = |output: &QueryOutput| -> f64 {
            let values = output.rows.iter().map(|row| match row[2] {
                crate::db::Cell::Int(v) => v as f64,
                crate::db::Cell::Float(v) => v,
                _ => 0.0,
            });
            values.sum()
        };
        let direct = db.query("SELECT 0, 0, sum(doanh_thu) FROM ban_hang").unwrap();
        assert_eq!(total(&answer.tables[1].output), total(&direct));

        let sheets = WorkbookDb::load(&answer.file.unwrap().path, Language::Vi).unwrap().tables;
        assert_eq!(sheets.iter().map(|t| t.name.as_str()).collect::<Vec<_>>()[..2], ["Nhan_Xet", "Tổng quan"]);
    }

    #[tokio::test]
    async fn short_name_matches_longer_cell() {
        let dir = tempfile::tempdir().unwrap();
        let path = sales_file(dir.path());
        let ask = async |sql: &'static str| ask_file(&path, &Script::new(&[sql]), &Mutex::default()).await.unwrap();
        let answer = ask("SELECT sum(doanh_thu) FROM thang_12 WHERE chi_nhanh = 'Nội'").await;
        assert_eq!(answer.tables[0].output.rows, [[crate::db::Cell::Float(150.5)]]);
        assert!(answer.sql.contains("chua(chi_nhanh, 'Nội')"));
        let nothing = ask("SELECT * FROM thang_12 WHERE chi_nhanh = 'Huế'").await;
        assert!(nothing.tables[0].output.rows.is_empty() && nothing.sql.contains("= 'Huế'"));
    }

    #[tokio::test]
    async fn cancel_stops_running_query() {
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&sales_file(dir.path()), Language::Vi).unwrap());
        let ai = Script::new(&["SELECT sum(a.range * b.range) FROM range(10000000) a, range(1000000) b"]);
        let cancel = CancellationToken::new();
        let stopper = cancel.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_millis(400)).await;
            stopper.cancel();
        });
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            run(db, auto("x", &[]), &ai, dir.path(), &cancel, |_| {}),
        );
        assert_eq!(result.await.unwrap().unwrap_err().code, "cancelled");
    }

    /// `ASKSHEET_THINKING=on` để chấm lúc bật suy nghĩ.
    /// `ASKSHEET_API_URL`, `ASKSHEET_API_KEY`, `ASKSHEET_API_MODEL` để chấm model của bên thứ ba.
    fn live_endpoint() -> llm::Endpoint {
        let read = |name: &str| std::env::var(name);
        let mut endpoint = match read("ASKSHEET_API_URL") {
            Ok(url) => llm::Endpoint::remote(&url, read("ASKSHEET_API_KEY").unwrap(), &read("ASKSHEET_API_MODEL").unwrap(), None),
            Err(_) => llm::Endpoint::new(read("ASKSHEET_LLM_PORT").expect("ASKSHEET_LLM_PORT").parse().unwrap()),
        };
        endpoint.thinking = std::env::var("ASKSHEET_THINKING").as_deref() == Ok("on");
        endpoint
    }

    /// Thử với model thật. Chạy llama-server rồi:
    /// `ASKSHEET_LLM_PORT=8099 cargo test live_model -- --ignored --nocapture`
    #[tokio::test]
    #[ignore = "cần llama-server đang chạy"]
    async fn live_model_answers_correctly() {
        let endpoint = live_endpoint();
        let dir = tempfile::tempdir().unwrap();
        let path = quarter_file(dir.path());
        let db = Arc::new(WorkbookDb::load(&path, Language::Vi).unwrap());
        // Số đúng, tính bằng SQL viết tay trên cùng dữ liệu.
        let truth = |sql: &str| db.query(sql).unwrap().rows;
        let cases = [
            ("Tổng doanh thu tháng 12 theo từng chi nhánh, lọc bỏ dòng trống",
             truth("SELECT chi_nhanh, sum(doanh_thu) FROM ban_hang WHERE month(ngay_ban)=12 AND chi_nhanh IS NOT NULL GROUP BY 1")),
            ("tong dthu cn ha noi", truth("SELECT sum(doanh_thu) FROM ban_hang WHERE chi_nhanh='CN Hà Nội'")),
            ("top 3 khach hang mua nhieu tien nhat",
             truth("SELECT khach_hang, sum(doanh_thu) d FROM ban_hang GROUP BY 1 ORDER BY d DESC LIMIT 3")),
            ("VLOOKUP tên sản phẩm từ sheet Sản phẩm rồi tính tổng số lượng theo tên sản phẩm",
             truth("SELECT ten_san_pham, sum(so_luong) FROM ban_hang JOIN san_pham USING (ma_sku) GROUP BY 1")),
            ("đếm số dòng của mã SKU001", truth("SELECT count(*) FROM ban_hang WHERE ma_sku='SKU001'")),
            // Không có cột "thành tiền" nhưng tính được từ cột có sẵn, nên không được từ chối.
            ("tổng thành tiền (số lượng nhân đơn giá) theo mã SKU",
             truth("SELECT ma_sku, sum(so_luong * don_gia) FROM ban_hang GROUP BY 1")),
            ("doanh thu tháng 10 và tháng 11 của Đà Nẵng, chia theo mã SKU",
             truth("SELECT ma_sku, sum(doanh_thu) FROM ban_hang WHERE month(ngay_ban) IN (10,11) AND chi_nhanh='CN Đà Nẵng' GROUP BY 1")),
            ("chi nhánh nào có tổng doanh thu trên 15 triệu",
             truth("SELECT chi_nhanh, sum(doanh_thu) FROM ban_hang GROUP BY 1 HAVING sum(doanh_thu) > 15000000")),
            ("dem so dong theo chi nhanh, bo dong trong",
             truth("SELECT chi_nhanh, count(*) FROM ban_hang WHERE chi_nhanh IS NOT NULL GROUP BY 1")),
            ("đơn giá trung bình theo từng tháng",
             truth("SELECT month(ngay_ban), avg(don_gia) FROM ban_hang GROUP BY 1")),
        ];
        let mut wrong = Vec::new();
        for (question, expected) in cases {
            let started = std::time::Instant::now();
            let answer = run(db.clone(), auto(question, &[]), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
            let (sql, ok) = match &answer {
                Ok(a) => (a.sql.clone(), same_cells(&db.query(&a.sql).unwrap().rows, &expected)),
                Err(e) => (e.to_string(), false),
            };
            println!("[{}] {question} ({:.1}s)\n{sql}", if ok { "ĐÚNG" } else { "SAI" }, started.elapsed().as_secs_f32());
            println!("{}\n", answer.map_or(String::new(), |a| if a.file.is_some() { "→ file".into() } else { a.comments.join("\n") }));
            if !ok {
                wrong.push(question);
            }
        }
        // Thiếu cột thì phải từ chối, không được lấy cột khác thay thế.
        for question in ["lợi nhuận theo từng nhân viên", "tổng chi phí theo chi nhánh"] {
            let answer = run(db.clone(), auto(question, &[]), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
            println!("[từ chối?] {question}\n{:?}\n", answer.as_ref().map(|a| &a.sql).map_err(|e| &e.params));
            if !answer.is_err_and(|e| e.code == "cannot_answer") {
                wrong.push(question);
            }
        }
        for question in ["phân tích và hiểu", "xin chào"] {
            let answer = run(db.clone(), auto(question, &[]), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
            let text = answer.map_or_else(|e| format!("{e} {:?}", e.params), |a| format!("{:#?}\n{}", a.comments, a.sql));
            println!("[xem] {question}\n{text}\n");
        }
        assert!(wrong.is_empty(), "sai: {wrong:?}");
    }

    /// Giao diện tiếng Anh: hỏi tiếng Anh trên file tiếng Việt, tên cột tính toán bằng tiếng Anh.
    #[tokio::test]
    #[ignore = "cần llama-server đang chạy"]
    async fn live_model_in_english() {
        let endpoint = live_endpoint();
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&quarter_file(dir.path()), Language::En).unwrap());
        let cases = [
            ("Total revenue in December by branch", "SELECT chi_nhanh, sum(doanh_thu) FROM ban_hang WHERE month(ngay_ban)=12 GROUP BY 1"),
            ("top 3 customers by revenue", "SELECT khach_hang, sum(doanh_thu) d FROM ban_hang GROUP BY 1 ORDER BY d DESC LIMIT 3"),
            ("total quantity per SKU", "SELECT ma_sku, sum(so_luong) FROM ban_hang GROUP BY 1"),
        ];
        let mut wrong = Vec::new();
        for (question, truth) in cases {
            let expected = db.query(truth).unwrap().rows;
            let answer = run(db.clone(), auto(question, &[]), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
            let ok = answer.as_ref().is_ok_and(|a| {
                db.query(&a.sql).is_ok_and(|found| found.rows.len() == expected.len() && same_cells(&found.rows, &expected))
            });
            println!("[{}] {question}\n{:?}\n", if ok { "ĐÚNG" } else { "SAI" }, answer.map(|a| a.sql));
            if !ok {
                wrong.push(question);
            }
        }
        let vietnamese = |text: &str| crate::text::fold(text) != text.to_lowercase();
        for question in ["what is the weather in Paris", "how much profit per employee"] {
            let refused = run(db.clone(), auto(question, &[]), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
            println!("[xem] {question}\n{refused:?}\n");
            let explained = |e: AppError| e.code == "cannot_answer" && !e.params.values().any(|r| vietnamese(r));
            if !refused.is_err_and(explained) {
                wrong.push(question);
            }
        }
        let question = "Analyze the revenue for me";
        let analysis = run(db.clone(), auto(question, &[]), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
        println!("[xem] {question}\n{:#?}\n", analysis.map(|a| a.comments));
        assert!(wrong.is_empty(), "sai: {wrong:?}");
    }

    /// Xem app đọc một file thật ra sao, chỉ in cấu trúc: `ASKSHEET_FILE=... cargo test real_workbook -- --ignored --nocapture`
    #[test]
    #[ignore = "cần ASKSHEET_FILE"]
    fn real_workbook_structure() {
        let path = PathBuf::from(std::env::var("ASKSHEET_FILE").expect("ASKSHEET_FILE"));
        let started = std::time::Instant::now();
        let db = WorkbookDb::load(&path, Language::Vi).unwrap_or_else(|e| panic!("{e}"));
        println!("load {:?}", started.elapsed());
        for t in &db.tables {
            println!("{} [{}]: {} dòng, {} cột", t.name, t.alias, t.row_count, t.columns.len());
            println!("    {}", t.columns.iter().map(|c| c.name.as_str()).collect::<Vec<_>>().join(" | "));
        }
        println!("schema {} / {} ký tự", db.schema_prompt(true).chars().count(), db.schema_prompt(false).chars().count());
    }

    /// Hỏi AI thật trên file thật; mỗi dòng của ASKSHEET_QUESTIONS là một câu. Chỉ in SQL và số dòng, không in dữ liệu.
    #[tokio::test]
    #[ignore = "cần ASKSHEET_FILE và llama-server đang chạy"]
    async fn real_workbook_answers() {
        let endpoint = live_endpoint();
        let path = PathBuf::from(std::env::var("ASKSHEET_FILE").expect("ASKSHEET_FILE"));
        let db = Arc::new(WorkbookDb::load(&path, Language::Vi).unwrap_or_else(|e| panic!("{e}")));
        // App cho AI đọc trước ngay khi người dùng chọn file, nên thời gian này không tính vào câu hỏi.
        let started = std::time::Instant::now();
        if endpoint.usage().is_none() {
            endpoint.warm(&opening(&db)).await;
        }
        println!("\nđọc trước file ({:.1?})", started.elapsed());
        for question in std::env::var("ASKSHEET_QUESTIONS").expect("ASKSHEET_QUESTIONS").lines() {
            let started = std::time::Instant::now();
            let request = Request { question, previous: &[], mode: Mode::Answer, file_kind: FileKind::Values };
            let steps = Mutex::new(Vec::new());
            let answer = run(db.clone(), request, &endpoint, &path, &CancellationToken::new(), |s| steps.lock().unwrap().push(s)).await;
            println!("\n### {question} ({:.1?}) {:?}", started.elapsed(), steps.lock().unwrap());
            match answer {
                Ok(a) => {
                    let sheets: Vec<_> = db.used_tables(&a.sql).iter().map(|t| &t.name).collect();
                    println!("{}\n=> từ {sheets:?}, {} câu trả lời", a.sql, a.comments.len());
                    for table in &a.tables {
                        let (rows, columns) = (table.output.rows.len(), table.output.columns.len());
                        let total = table.grid.as_ref().and_then(|_| table.output.rows.last()?.last());
                        println!("   {:?}: {rows} dòng x {columns} cột, tổng cộng {total:?}", table.title);
                    }
                    if std::env::var_os("ASKSHEET_SHOW").is_some() {
                        let shown = a.tables.iter().map(|table| table.output.as_text(db.language)).collect::<Vec<_>>().join("\n");
                        println!("{}\n{shown}", a.comments.join("\n"));
                    }
                }
                Err(e) => println!("LỖI {} {:?} {}", e.code, e.params, e.detail.unwrap_or_default()),
            }
        }
    }

    /// File lớn bịa ra để chấm điểm: 5 Sheet dữ liệu thật sự cần và nhiều Sheet báo cáo gây nhiễu.
    fn dealer_file(dir: &Path) -> PathBuf {
        let path = dir.join("Báo cáo đại lý.xlsx");
        let mut book = Workbook::new();
        let date = Format::new().set_num_format("dd/mm/yyyy");
        let day = |n: u32| chrono::NaiveDate::from_ymd_opt(2026, 1, 1).unwrap() + chrono::Duration::days(n.into());
        let branches = ["Chi nhánh Bắc", "Chi nhánh Nam", "Chi nhánh Đông", "Chi nhánh Tây"];
        let kinds = ["Vision", "Lead", "Wave", "Winner", "SH"];
        let colors = ["Đỏ", "Đen", "Trắng", "Xanh"];
        let staff = ["Nhân viên A", "Nhân viên B", "Nhân viên C", "Nhân viên D", "Nhân viên E", "Nhân viên F"];
        let places = ["Long An", "Tiền Giang", "Tây Ninh"];
        let pick = |i: u32, by: u32, n: usize| (i.wrapping_mul(2_654_435_761).rotate_left(by) >> 7) as usize % n;
        // Sheet gây nhiễu nằm trước, như các file thật.
        for n in 0..44u32 {
            let sheet = book.add_worksheet().set_name(format!("BC {} T{}", ["Ngày", "Tuần", "KPI", "So sánh"][n as usize % 4], n + 1)).unwrap();
            for c in 0..18u16 {
                let group = ["Chỉ tiêu", "Thực hiện", "Tỷ lệ đạt", "Luỹ kế", "Cùng kỳ", "Ghi chú"][c as usize % 6];
                sheet.write(0, c, format!("{group} {}", c / 6 + 1)).unwrap();
                for r in 1..6u32 {
                    sheet.write(r, c, f64::from((r * 7 + u32::from(c) * 3 + n) % 50)).unwrap();
                }
            }
        }
        let headers = |sheet: &mut rust_xlsxwriter::Worksheet, names: &[&str]| {
            for (c, name) in names.iter().enumerate() {
                sheet.write(0, c as u16, *name).unwrap();
            }
        };
        let sheet = book.add_worksheet().set_name("DATA_TỒN").unwrap();
        headers(sheet, &["Chi nhánh", "Ngày nhập", "Tên xe", "Màu xe", "Số ngày", "Số khung", "Nhóm xe", "Gốc xe", "SL", "Xe trên 60 Ngày", "HM Ton", "Mã HEAD"]);
        for i in 1..=600u32 {
            let (b, k) = (pick(i, 3, 4), pick(i, 9, 5));
            let days = [pick(i, 5, 30), 30, 30 + pick(i, 11, 31), 61 + pick(i, 2, 120), 366 + pick(i, 4, 90), pick(i, 8, 30)][pick(i, 13, 6)] as u32;
            let range = match days { 0..=29 => "<30 Ngày", 30..=60 => "30-60 ngày", 61..=90 => "61-90 ngày", 91..=180 => "91-180 ngày", 181..=365 => "181-365 ngày", _ => ">365 ngày" };
            sheet.write(i, 0, branches[b]).unwrap();
            sheet.write_with_format(i, 1, &day(364 - days.min(364)), &date).unwrap();
            sheet.write(i, 2, format!("{} bản {}", kinds[k], 1 + pick(i, 6, 3))).unwrap();
            sheet.write(i, 3, colors[pick(i, 15, 4)]).unwrap();
            sheet.write(i, 4, days).unwrap();
            sheet.write(i, 5, format!("RLH{i:06}")).unwrap();
            sheet.write(i, 6, kinds[k]).unwrap();
            sheet.write(i, 7, ["Nhà máy 1", "Nhà máy 2"][pick(i, 17, 2)]).unwrap();
            sheet.write(i, 8, 1).unwrap();
            sheet.write(i, 9, u32::from(days > 60)).unwrap();
            sheet.write(i, 10, range).unwrap();
            sheet.write(i, 11, ["BAC", "NAM", "DONG", "TAY"][b]).unwrap();
        }
        let sheet = book.add_worksheet().set_name("BÁN XE").unwrap();
        headers(sheet, &["Ngày bán", "Chi nhánh", "Khách hàng", "Tỉnh thành", "Nhóm xe", "NV bán hàng", "Giá bán", "Giá vốn", "Hình thức TT"]);
        for i in 1..=1500u32 {
            let cost = 18_000_000 + 1_000_000 * pick(i, 9, 40) as u32;
            sheet.write_with_format(i, 0, &day(i * 364 / 1500), &date).unwrap();
            sheet.write(i, 1, branches[pick(i, 4, 4)]).unwrap();
            sheet.write(i, 2, format!("Khách {:04}", 1 + pick(i, 12, 900))).unwrap();
            sheet.write(i, 3, places[pick(i, 7, 3)]).unwrap();
            sheet.write(i, 4, kinds[pick(i, 2, 5)]).unwrap();
            sheet.write(i, 5, staff[pick(i, 14, 6)]).unwrap();
            sheet.write(i, 6, cost + 500_000 * (1 + pick(i, 5, 9)) as u32).unwrap();
            sheet.write(i, 7, cost).unwrap();
            sheet.write(i, 8, ["Tiền mặt", "Trả góp"][pick(i, 10, 2)]).unwrap();
        }
        let sheet = book.add_worksheet().set_name("PHỤ KIỆN").unwrap();
        headers(sheet, &["Ngày", "Chi nhánh", "NV bán hàng", "Tên phụ kiện", "Số lượng", "Đơn giá", "Thành tiền"]);
        for i in 1..=800u32 {
            let (count, price) = (1 + pick(i, 3, 4) as u32, 50_000 * (1 + pick(i, 8, 12)) as u32);
            sheet.write_with_format(i, 0, &day(i * 364 / 800), &date).unwrap();
            sheet.write(i, 1, branches[pick(i, 11, 4)]).unwrap();
            sheet.write(i, 2, staff[pick(i, 6, 6)]).unwrap();
            sheet.write(i, 3, ["Nón bảo hiểm", "Thảm", "Baga", "Áo mưa"][pick(i, 13, 4)]).unwrap();
            for (c, value) in [count, price, count * price].into_iter().enumerate() {
                sheet.write(i, 4 + c as u16, value).unwrap();
            }
        }
        let sheet = book.add_worksheet().set_name("NHẬP XE").unwrap();
        headers(sheet, &["Ngày nhập", "Kho nhận", "Nhóm xe", "Số lượng", "Đơn giá nhập"]);
        for i in 1..=400u32 {
            sheet.write_with_format(i, 0, &day(i * 364 / 400), &date).unwrap();
            sheet.write(i, 1, branches[pick(i, 5, 4)]).unwrap();
            sheet.write(i, 2, kinds[pick(i, 10, 5)]).unwrap();
            sheet.write(i, 3, 1 + pick(i, 3, 20) as u32).unwrap();
            sheet.write(i, 4, 17_000_000 + 1_000_000 * pick(i, 7, 30) as u32).unwrap();
        }
        let sheet = book.add_worksheet().set_name("NHÂN VIÊN").unwrap();
        headers(sheet, &["Họ tên", "Tổ", "Lương cơ bản"]);
        for (i, name) in staff.iter().enumerate() {
            sheet.write(i as u32 + 1, 0, *name).unwrap();
            sheet.write(i as u32 + 1, 1, ["Tổ 1", "Tổ 2"][i % 2]).unwrap();
            sheet.write(i as u32 + 1, 2, 7_000_000 + 500_000 * i as u32).unwrap();
        }
        book.save(&path).unwrap();
        path
    }

    /// Chấm một model trên file lớn: `ASKSHEET_LLM_PORT=8099` hoặc `ASKSHEET_API_URL`..., cộng `cargo test benchmark -- --ignored --nocapture`.
    /// `ASKSHEET_SCHEMA_CHARS` để thử các mức ngữ cảnh khác nhau.
    #[tokio::test]
    #[ignore = "cần một model đang chạy"]
    async fn benchmark() {
        struct Sized(llm::Endpoint, Limits);
        impl Assistant for Sized {
            fn limits(&self) -> Limits {
                self.1
            }
            async fn complete(&self, messages: &[llm::Message]) -> Result<String> {
                self.0.complete(messages).await
            }
        }
        let endpoint = live_endpoint();
        let mut limits = endpoint.limits();
        if let Some(chars) = std::env::var("ASKSHEET_SCHEMA_CHARS").ok().and_then(|n| n.parse().ok()) {
            limits = Limits { schema_chars: chars, catalog_chars: chars.max(7_000), ..limits };
        }
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&dealer_file(dir.path()), Language::Vi).unwrap());
        println!("cấu trúc cả file: {} ký tự, {limits:?}", db.schema_prompt(true).chars().count());
        if endpoint.usage().is_none() {
            endpoint.warm(&opening(&db)).await;
        }
        let ai = Sized(endpoint, limits);
        // `^` đứng đầu: chỉ xét dòng đầu, vì liệt kê cả bảng xếp hạng cũng là trả lời đúng.
        // `*` đứng đầu: người dùng không nói chia theo gì, nên chỉ xét tổng cộng và bảng phải có chia nhóm.
        let cases = [
            ("trong sheet DATA_TỒN, thống kê các xe đang tồn kho trên 30 ngày", "*SELECT sum(sl) FROM data_ton WHERE so_ngay >= 30"),
            ("xe tồn trên 60 ngày theo chi nhánh", "SELECT chi_nhanh, sum(sl) FROM data_ton WHERE so_ngay > 60 GROUP BY 1"),
            ("xe tồn kho theo nhóm xe, mỗi chi nhánh một cột", "SELECT nhom_xe, chi_nhanh, sum(sl) FROM data_ton GROUP BY 1, 2"),
            ("báo cáo tồn kho theo hạn mức tồn và nhóm xe", "SELECT hm_ton, nhom_xe, sum(sl) FROM data_ton GROUP BY 1, 2"),
            ("xe Vision màu đỏ tồn dưới 30 ngày ở chi nhánh Nam có bao nhiêu", "SELECT sum(sl) FROM data_ton WHERE nhom_xe = 'Vision' AND mau_xe = 'Đỏ' AND so_ngay < 30 AND chi_nhanh = 'Chi nhánh Nam'"),
            ("tuổi tồn trung bình theo nhóm xe", "SELECT nhom_xe, avg(so_ngay) FROM data_ton GROUP BY 1"),
            ("doanh thu bán xe theo tháng", "SELECT month(ngay_ban), sum(gia_ban) FROM ban_xe GROUP BY 1"),
            ("lợi nhuận bán xe theo chi nhánh", "SELECT chi_nhanh, sum(gia_ban - gia_von) FROM ban_xe GROUP BY 1"),
            ("3 nhân viên bán được nhiều xe nhất", "SELECT nv_ban_hang, count(*) n FROM ban_xe GROUP BY 1 ORDER BY n DESC LIMIT 3"),
            ("bao nhiêu khách ở Long An mua trả góp trong quý 3", "SELECT count(*) FROM ban_xe WHERE tinh_thanh = 'Long An' AND hinh_thuc_tt = 'Trả góp' AND quarter(ngay_ban) = 3"),
            ("so sánh doanh thu xe tháng 5 và tháng 6 theo chi nhánh", "SELECT chi_nhanh, month(ngay_ban), sum(gia_ban) FROM ban_xe WHERE month(ngay_ban) IN (5, 6) GROUP BY 1, 2"),
            ("tỷ lệ xe bán trả góp của từng chi nhánh", "SELECT chi_nhanh, 100.0 * count(*) FILTER (hinh_thuc_tt = 'Trả góp') / count(*) FROM ban_xe GROUP BY 1"),
            ("tiền phụ kiện theo nhân viên bán hàng", "SELECT nv_ban_hang, sum(thanh_tien) FROM phu_kien GROUP BY 1"),
            ("phụ kiện nào bán chạy nhất", "^SELECT ten_phu_kien, sum(so_luong) n FROM phu_kien GROUP BY 1 ORDER BY n DESC LIMIT 1"),
            ("số lượng xe nhập theo kho nhận", "SELECT kho_nhan, sum(so_luong) FROM nhap_xe GROUP BY 1"),
            ("tổng giá trị xe nhập theo nhóm xe", "SELECT nhom_xe, sum(so_luong * don_gia_nhap) FROM nhap_xe GROUP BY 1"),
            ("doanh thu bán xe theo tổ của nhân viên", "SELECT to_, sum(gia_ban) FROM ban_xe JOIN nhan_vien ON nv_ban_hang = ho_ten GROUP BY 1"),
            ("nhan vien nao ban hon 260 xe", "SELECT nv_ban_hang FROM ban_xe GROUP BY 1 HAVING count(*) > 260"),
            ("tổng hợp bán xe", "*SELECT sum(gia_ban), count(*) FROM ban_xe"),
            ("chi phí quảng cáo theo chi nhánh", "!"),
        ];
        let only = std::env::var("ASKSHEET_ONLY").unwrap_or_default();
        let (mut right, mut asked, began) = (0, 0, std::time::Instant::now());
        for (question, truth) in cases.iter().filter(|(question, _)| question.contains(&only)) {
            asked += 1;
            let started = std::time::Instant::now();
            let request = Request { question, previous: &[], mode: Mode::Answer, file_kind: FileKind::Values };
            let answer = run(db.clone(), request, &ai, dir.path(), &CancellationToken::new(), |_| {}).await;
            let ok = match (&answer, truth.strip_prefix('*')) {
                (Err(e), _) => *truth == "!" && e.code == "cannot_answer",
                (Ok(_), _) if *truth == "!" => false,
                (Ok(a), Some(total)) => {
                    let totals: Vec<f64> = db.query(total).unwrap().rows.remove(0).iter().filter_map(analysis::number).collect();
                    let cells = a.tables.iter().filter(|t| t.output.rows.len() > 2).flat_map(|t| t.output.rows.last().into_iter().flatten());
                    cells.filter_map(analysis::number).any(|n| totals.contains(&n))
                }
                (Ok(a), None) => {
                    let (sql, mut rows) = (truth.trim_start_matches('^'), db.query(&a.sql).unwrap().rows);
                    rows.truncate(if truth.starts_with('^') { 1 } else { usize::MAX });
                    holds_all(&a.tables[0], &rows, &db.query(sql).unwrap().rows)
                }
            };
            right += usize::from(ok);
            println!("\n[{}] {question} ({:.1}s)", if ok { "ĐÚNG" } else { "SAI" }, started.elapsed().as_secs_f32());
            match answer {
                Ok(a) => {
                    println!("{}\n{}", a.sql, a.comments.join("\n"));
                    for table in &a.tables {
                        let names: Vec<_> = table.output.columns.iter().map(|c| c.name.as_str()).collect();
                        println!("   {:?}: {} dòng, cột {names:?}", table.title, table.output.rows.len());
                    }
                }
                Err(e) => println!("LỖI {} {:?} {}", e.code, e.params, e.detail.unwrap_or_default()),
            }
        }
        println!("\nĐIỂM {right}/{asked}, {:.0}s, token {:?}", began.elapsed().as_secs_f32(), ai.0.usage());
    }

    /// Mọi dòng của đáp án đều có trong kết quả, và kết quả không thừa dòng. Cột thêm hay thứ tự khác thì không sao.
    fn holds_all(table: &ResultTable, rows: &[Vec<Cell>], truth: &[Vec<Cell>]) -> bool {
        let same = |a: &Cell, b: &Cell| match (analysis::number(a), analysis::number(b)) {
            (Some(a), Some(b)) => (a - b).abs() <= 0.006 * b.abs().max(0.01) || (a * 100.0 - b).abs() <= 0.01 * b.abs(),
            _ => {
                let (a, b) = (a.clone().plain(), b.clone().plain());
                // Tháng viết kiểu nào cũng được: 5, "2026-05", "05/2026".
                a == b || a.split(['-', '/']).any(|part| part.trim_start_matches('0') == b)
            }
        };
        let holds = |rows: &[Vec<Cell>]| rows.len() == truth.len() && truth.iter().all(|want| rows.iter().any(|row| want.iter().all(|w| row.iter().any(|c| same(c, w)))));
        if holds(rows) {
            return true;
        }
        // AI tự trải cột: so các con số trong bảng, không kể dòng và cột tổng.
        let cells: Vec<&Cell> = table.output.rows.iter().flatten().collect();
        table.output.columns.len() > 2 && truth.iter().all(|want| cells.iter().any(|cell| same(cell, want.last().unwrap())))
    }

    /// File điền đủ: nhận xét của AI không được nhắc tới ô trống.
    #[tokio::test]
    #[ignore = "cần llama-server đang chạy"]
    async fn live_model_comments_without_blanks() {
        let endpoint = live_endpoint();
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sales.csv");
        let rows = (0..60).map(|i| format!("2026-{}-05,{},{}\n", 10 + i % 3, ["North", "South", "East"][i * i % 7 % 3], 100 + i * 7));
        std::fs::write(&path, format!("Date,Branch,Revenue\n{}", rows.collect::<String>())).unwrap();
        for (language, question) in [(Language::En, "Analyze the revenue for me"), (Language::Vi, "phân tích doanh thu giúp tôi")] {
            let db = WorkbookDb::load(&path, language).unwrap();
            let analysis = analysis::compute(&db, question).unwrap().unwrap();
            let messages = llm::comment_messages(&analysis.prompt(), question, analysis.has_blanks(), language);
            let reply = ask(&endpoint, &messages, &CancellationToken::new()).await.unwrap();
            println!("[xem] {question}\n{reply}\n");
            assert!(!crate::text::mentions_blanks(&reply));
            assert!(analysis.trusted_comments(&reply).len() >= 3);
        }
    }

    /// Câu nối tiếp phải giữ ý cũ; câu độc lập không được dính điều kiện cũ.
    #[tokio::test]
    #[ignore = "cần llama-server đang chạy"]
    async fn live_model_follows_conversation() {
        let endpoint = live_endpoint();
        let dir = tempfile::tempdir().unwrap();
        let db = Arc::new(WorkbookDb::load(&quarter_file(dir.path()), Language::Vi).unwrap());
        let by_branch = Previous {
            question: "tổng doanh thu theo chi nhánh tháng 12".into(),
            sql: "SELECT chi_nhanh, SUM(doanh_thu) AS \"Tổng doanh thu\" FROM ban_hang WHERE month(ngay_ban) = 12 GROUP BY chi_nhanh ORDER BY 2 DESC".into(),
        };
        let cases = [
            ("cho thêm khách hàng", "SELECT chi_nhanh, khach_hang, sum(doanh_thu) FROM ban_hang WHERE month(ngay_ban)=12 GROUP BY 1, 2"),
            ("them so luong nua", "SELECT chi_nhanh, sum(doanh_thu), sum(so_luong) FROM ban_hang WHERE month(ngay_ban)=12 GROUP BY 1"),
            ("đổi sang tháng 11", "SELECT chi_nhanh, sum(doanh_thu) FROM ban_hang WHERE month(ngay_ban)=11 GROUP BY 1"),
            ("chỉ lấy Hà Nội", "SELECT sum(doanh_thu) FROM ban_hang WHERE month(ngay_ban)=12 AND chi_nhanh='CN Hà Nội'"),
            ("tổng số lượng theo mã SKU", "SELECT ma_sku, sum(so_luong) FROM ban_hang GROUP BY 1"),
            ("top 3 khách hàng mua nhiều tiền nhất", "SELECT khach_hang, sum(doanh_thu) d FROM ban_hang GROUP BY 1 ORDER BY d DESC LIMIT 3"),
            ("file có bao nhiêu dòng", "SELECT count(*) FROM ban_hang"),
        ];
        let mut wrong = Vec::new();
        for (question, truth) in cases {
            let expected = db.query(truth).unwrap().rows;
            let previous = std::slice::from_ref(&by_branch);
            let answer =
                run(db.clone(), auto(question, previous), &endpoint, dir.path(), &CancellationToken::new(), |_| {}).await;
            let (sql, ok) = match &answer {
                Ok(a) => (a.sql.clone(), same_cells(&db.query(&a.sql).unwrap().rows, &expected)),
                Err(e) => (e.to_string(), false),
            };
            println!("[{}] {question}\n{sql}\n", if ok { "ĐÚNG" } else { "SAI" });
            if !ok {
                wrong.push(question);
            }
        }
        assert!(wrong.is_empty(), "sai: {wrong:?}");
    }

    /// Mỗi dòng đúng phải có mặt trong kết quả; cho phép thứ tự dòng và cột khác nhau.
    fn same_cells(actual: &[Vec<crate::db::Cell>], expected: &[Vec<crate::db::Cell>]) -> bool {
        use crate::db::Cell;
        let near = |a: &Cell, b: &Cell| match (a, b) {
            (Cell::Int(a), Cell::Float(b)) | (Cell::Float(b), Cell::Int(a)) => (*a as f64 - b).abs() < 0.01,
            (Cell::Float(a), Cell::Float(b)) => (a - b).abs() < 0.01,
            _ => a == b,
        };
        actual.len() == expected.len()
            && expected.iter().all(|want| actual.iter().any(|row| want.iter().all(|w| row.iter().any(|c| near(c, w)))))
    }

    fn quarter_file(dir: &Path) -> PathBuf {
        let path = dir.join("Bán hàng Q4.xlsx");
        let date = Format::new().set_num_format("dd/mm/yyyy");
        let products = [("SKU001", "Cà phê sữa", 35_000.0), ("SKU002", "Trà đào", 45_000.0), ("SKU010", "Bánh mì", 25_000.0)];
        let mut book = Workbook::new();
        let sheet = book.add_worksheet().set_name("Bán hàng").unwrap();
        sheet.write(0, 0, "BÁO CÁO BÁN HÀNG QUÝ 4/2026").unwrap();
        for (c, title) in ["Ngày bán", "Chi nhánh", "Mã SKU", "Khách hàng", "Số lượng", "Đơn giá", "Doanh thu"].iter().enumerate() {
            sheet.write(2, c as u16, *title).unwrap();
        }
        for i in 0..300u32 {
            let r = i + 3;
            let day = chrono::NaiveDate::from_ymd_opt(2026, 10 + i % 3, 1 + i % 28).unwrap();
            let (sku, _, price) = products[(i % 7 % 3) as usize];
            let quantity = f64::from(1 + i * 7 % 9);
            sheet.write_with_format(r, 0, &day, &date).unwrap();
            if i % 25 != 0 {
                sheet.write(r, 1, ["CN Hà Nội", "CN Đà Nẵng", "CN Hồ Chí Minh"][(i % 5 % 3) as usize]).unwrap();
            }
            sheet.write(r, 2, sku).unwrap();
            sheet.write(r, 3, format!("Khách {:02}", i * i % 37)).unwrap();
            sheet.write(r, 4, quantity).unwrap();
            sheet.write(r, 5, price).unwrap();
            sheet.write(r, 6, quantity * price).unwrap();
        }
        sheet.write(303, 1, "Tổng cộng").unwrap();
        sheet.write(303, 6, 999_999_999.0).unwrap();
        let sheet = book.add_worksheet().set_name("Sản phẩm").unwrap();
        for (c, title) in ["Mã SKU", "Tên sản phẩm", "Giá niêm yết"].iter().enumerate() {
            sheet.write(0, c as u16, *title).unwrap();
        }
        for (r, (sku, name, price)) in products.iter().enumerate() {
            sheet.write(r as u32 + 1, 0, *sku).unwrap();
            sheet.write(r as u32 + 1, 1, *name).unwrap();
            sheet.write(r as u32 + 1, 2, *price).unwrap();
        }
        book.save(&path).unwrap();
        path
    }
}
