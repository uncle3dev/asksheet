//! Soạn prompt, gọi `llama-server` và tách câu SQL khỏi câu trả lời.

use std::{future::Future, time::Duration};

use serde::{Deserialize, Serialize};

use crate::{
    error::{AppError, Result},
    text::{mentions_blanks, mentions_relative_time, Language},
};

/// AI trả về dòng này khi file không có dữ liệu để trả lời.
const REFUSAL: &str = "KHONG_THE:";

const SYSTEM_PROMPT: &str = r#"Bạn là chuyên gia viết SQL DuckDB cho người dùng Excel Việt Nam. Người dùng hỏi bằng {ASKED_IN}, có thể không dấu hoặc viết tắt (vd: "dthu" = doanh thu, "cn" = chi nhánh, "sl" = số lượng, "t12" = tháng 12, "kh" = khách hàng).

Trả về DUY NHẤT một câu SELECT hợp lệ của DuckDB, không giải thích, không markdown.

Quy tắc:
- Chỉ dùng đúng tên bảng và tên cột trong phần cấu trúc (tên không dấu ở đầu dòng). Phần trong ngoặc kép sau dấu -- là tên gốc để hiểu nghĩa.
- Cột tính toán phải có tên {TITLE_RULE}. Cột lấy nguyên thì không đặt lại tên.
- Lọc theo chữ thì dùng hàm có sẵn, không phân biệt hoa thường và dấu: bang(cot, 'giá trị') khi so khớp cả ô (mã, SKU, tên đầy đủ); chua(cot, 'một phần') khi chỉ cần có chứa.
- Ngày tháng: month(cot) = 12, year(cot) = 2026. Người dùng không nói năm thì không lọc theo năm.
- Không tự thêm điều kiện lọc mà người dùng không yêu cầu.
- "theo X", "từng X", "by X" nghĩa là GROUP BY cột X và trả về cả cột X.
- Lọc hoặc xếp hạng theo một con số (vd: tổng trên 10 triệu, cao nhất) thì trả về cả con số đó.
- Chỉ JOIN bảng khác khi cần cột của bảng đó, và luôn dùng LEFT JOIN để không mất dòng.
- VLOOKUP/XLOOKUP tương ứng LEFT JOIN; SUMIFS/COUNTIF tương ứng SUM/COUNT kèm WHERE; PivotTable tương ứng GROUP BY.
- Người dùng muốn sửa, thêm cột hoặc xoá dòng thì viết SELECT trả về toàn bộ bảng sau khi thay đổi, vd: SELECT *, gia * so_luong AS "{NEW_COLUMN}" FROM ban_hang.
- Giữ thứ tự hợp lý bằng ORDER BY khi tổng hợp hoặc xếp hạng.
- Yêu cầu chung chung ("phân tích file", "xem tổng quan", "báo cáo giúp tôi") thì trả về bảng tổng hợp hữu ích nhất: GROUP BY cột phân loại chính (chi nhánh, nhóm hàng, tháng...) kèm COUNT(*) và SUM các cột số quan trọng.
- Chỉ tiêu hoặc đối tượng được hỏi (lợi nhuận, nhân viên, chi phí...) mà không có cột tương ứng và cũng không tính được từ các cột có sẵn thì KHÔNG được lấy cột khác thay thế rồi đặt tên cho giống (vd: lấy doanh thu rồi gọi là "Tổng chi phí"). Khi đó, hoặc khi file hoàn toàn không có dữ liệu để trả lời, trả về một dòng: KHONG_THE: {REASON}"#;

fn system_prompt(language: Language) -> String {
    let title_rule = language.pick(
        r#"tiếng Việt có dấu trong ngoặc kép, vd: SUM(doanh_thu) AS "Tổng doanh thu""#,
        r#"tiếng Anh trong ngoặc kép, vd: SUM(doanh_thu) AS "Total revenue""#,
    );
    SYSTEM_PROMPT
        .replace("{ASKED_IN}", language.pick("tiếng Việt", "tiếng Anh hoặc tiếng Việt"))
        .replace("{TITLE_RULE}", title_rule)
        .replace("{NEW_COLUMN}", language.pick("Thành tiền", "Amount"))
        .replace(
            "{REASON}",
            language.pick(
                "<lý do ngắn bằng tiếng Việt>",
                "<short reason, always written in English, e.g. The file has no profit column>",
            ),
        )
}

#[derive(Debug, Clone, Serialize)]
pub struct Message {
    role: &'static str,
    pub(crate) content: String,
}

/// Câu đã hỏi trước đó trong cùng đoạn chat, trên cùng file.
#[derive(Debug, Clone, Deserialize)]
pub struct Previous {
    pub question: String,
    pub sql: String,
}

/// Tách ra trait để kiểm thử luồng xử lý mà không cần model thật.
pub trait Assistant: Sync {
    fn complete(&self, messages: &[Message]) -> impl Future<Output = Result<String>> + Send;
}

/// Giới hạn phần suy nghĩ để một câu hỏi không chạy mãi; truyền cho llama-server khi khởi động.
pub const THINKING_TOKENS: &str = "1024";
const MAX_ANSWER_TOKENS: u32 = 1024;

/// Số token mỗi giây khi đọc yêu cầu và khi viết câu trả lời.
#[derive(Debug, Clone, Copy, PartialEq, Serialize)]
pub struct Speed {
    pub read: f64,
    pub write: f64,
}

#[derive(Debug, Clone)]
pub struct Endpoint {
    base: String,
    pub api_key: String,
    /// Cho model suy nghĩ trước khi trả lời: kỹ hơn nhưng chậm hơn.
    pub thinking: bool,
    client: reqwest::Client,
}

impl Endpoint {
    pub fn new(port: u16) -> Self {
        Self {
            base: format!("http://127.0.0.1:{port}"),
            // Khoá ngẫu nhiên mỗi lần chạy để trang web hay ứng dụng khác không gọi ké được.
            api_key: uuid::Uuid::new_v4().to_string(),
            thinking: false,
            // no_proxy: không để proxy công ty chặn kết nối nội bộ.
            client: reqwest::Client::builder().no_proxy().build().unwrap_or_default(),
        }
    }

    pub async fn is_healthy(&self) -> bool {
        let request = self.client.get(format!("{}/health", self.base)).timeout(Duration::from_secs(3));
        request.send().await.is_ok_and(|response| response.status().is_success())
    }

    /// Cho AI đọc trước phần đầu của câu hỏi sắp tới. Chỉ để chạy nhanh hơn nên hỏng cũng không sao.
    pub async fn warm(&self, messages: &[Message]) {
        let _ = self.chat(messages, 1).await;
    }

    /// GPU bị mất thì llama-server vẫn sống nhưng câu nào cũng trả lỗi, nên phải hỏi thử mới biết.
    pub async fn can_answer(&self) -> bool {
        let request = self.client.post(format!("{}/completion", self.base)).bearer_auth(&self.api_key);
        let request = request.timeout(Duration::from_secs(60)).json(&serde_json::json!({ "prompt": "1", "n_predict": 1 }));
        request.send().await.is_ok_and(|response| response.status().is_success())
    }

    fn chat(&self, messages: &[Message], max_tokens: u32) -> impl Future<Output = reqwest::Result<reqwest::Response>> {
        self.client
            .post(format!("{}/v1/chat/completions", self.base))
            .bearer_auth(&self.api_key)
            .timeout(Duration::from_secs(600))
            .json(&serde_json::json!({
                "messages": messages,
                "temperature": 0,
                "max_tokens": max_tokens,
                "chat_template_kwargs": { "enable_thinking": self.thinking },
            }))
            .send()
    }

    /// Cho AI đọc khoảng 1.500 token và viết 48 token, bằng cỡ một câu hỏi trên file vừa.
    pub async fn measure(&self) -> Result<Speed> {
        #[derive(Deserialize)]
        struct Measured {
            timings: Timings,
        }
        #[derive(Deserialize)]
        struct Timings {
            prompt_per_second: f64,
            predicted_per_second: f64,
        }
        // Mã ngẫu nhiên đứng đầu để AI phải đọc lại từ đầu, không lấy phần đã nhớ.
        let rows: String = (1..=90).map(|n| format!("Row {n}: branch {}, revenue {}\n", n % 7, n * 137)).collect();
        let failed = |e: reqwest::Error| AppError::new("llm_failed").detail(e);
        let measured: Measured = self
            .client
            .post(format!("{}/completion", self.base))
            .bearer_auth(&self.api_key)
            .timeout(Duration::from_secs(600))
            .json(&serde_json::json!({
                "prompt": format!("{}\n{rows}Summary:", uuid::Uuid::new_v4()),
                "temperature": 0,
                "n_predict": 48,
                "ignore_eos": true,
            }))
            .send()
            .await
            .and_then(reqwest::Response::error_for_status)
            .map_err(failed)?
            .json()
            .await
            .map_err(failed)?;
        Ok(Speed { read: measured.timings.prompt_per_second, write: measured.timings.predicted_per_second })
    }
}

impl Assistant for Endpoint {
    async fn complete(&self, messages: &[Message]) -> Result<String> {
        #[derive(Deserialize)]
        struct Completion {
            choices: Vec<Choice>,
        }
        #[derive(Deserialize)]
        struct Choice {
            message: Reply,
        }
        #[derive(Deserialize)]
        struct Reply {
            content: Option<String>,
        }

        let failed = |e: reqwest::Error| AppError::new("llm_failed").detail(e);
        let max_tokens = MAX_ANSWER_TOKENS * if self.thinking { 2 } else { 1 };
        let response = self.chat(messages, max_tokens).await.map_err(failed)?;
        if !response.status().is_success() {
            let body = response.text().await.unwrap_or_default();
            let code = if body.contains("exceed_context_size") { "prompt_too_long" } else { "llm_failed" };
            return Err(AppError::new(code).detail(body));
        }
        let completion: Completion = response.json().await.map_err(failed)?;
        let content = completion.choices.into_iter().next().and_then(|choice| choice.message.content);
        content.map(|text| answer_only(&text)).ok_or_else(|| AppError::new("llm_failed").detail("The model returned no reply"))
    }
}

/// Model có suy luận viết phần nháp trong <think>...</think>; chỉ lấy câu trả lời phía sau.
fn answer_only(reply: &str) -> String {
    reply.rsplit("</think>").next().unwrap_or(reply).trim().to_string()
}

const MAX_PREVIOUS: usize = 2;
/// Câu SQL dài bất thường thì bỏ qua để chừa chỗ cho cấu trúc file.
const MAX_PREVIOUS_CHARS: usize = 1500;

fn previous_prompt(previous: &[Previous]) -> String {
    let recent: String = previous[previous.len().saturating_sub(MAX_PREVIOUS)..]
        .iter()
        .filter(|p| p.question.chars().count() + p.sql.chars().count() <= MAX_PREVIOUS_CHARS)
        .map(|p| format!("Yêu cầu trước: {}\nSQL đã chạy:\n{}\n\n", p.question, p.sql))
        .collect();
    if recent.is_empty() {
        return recent;
    }
    format!(
        "Các yêu cầu trước trong đoạn chat, từ cũ đến mới:\n{recent}\
         Nếu yêu cầu mới nói tiếp ý trước (vd: \"cho thêm nhân viên\", \"chỉ tháng 12\", \"sắp xếp lại\") thì sửa từ SQL gần nhất, \
         giữ nguyên các phần không được nhắc tới. Nếu yêu cầu mới đã đủ ý thì viết SQL mới, \
         không mang theo điều kiện lọc hay cột của yêu cầu trước.\n\n"
    )
}

pub fn question_messages(
    schema: &str,
    question: &str,
    previous: &[Previous],
    today: chrono::NaiveDate,
    language: Language,
) -> Vec<Message> {
    // Có sẵn ngày hôm nay thì model hay tự ý lọc theo ngày đó, nên chỉ đưa vào khi cần.
    let today = if mentions_relative_time(question) {
        format!("Hôm nay: {}\n\n", today.format("%Y-%m-%d"))
    } else {
        String::new()
    };
    // Dặn chung cho mọi câu thì model tự bỏ dòng trống cả khi không ai yêu cầu, làm tổng bị thiếu.
    let blanks = if mentions_blanks(question) || previous.iter().any(|p| mentions_blanks(&p.question)) {
        "Nếu yêu cầu bỏ dòng trống thì thêm IS NOT NULL cho cột dùng để chia nhóm và cột được tính."
    } else {
        "Không thêm điều kiện IS NOT NULL: dòng để trống vẫn phải được tính, nếu không tổng sẽ thiếu."
    };
    let content = format!(
        "{today}Cấu trúc dữ liệu:\n{schema}{}Lưu ý: {blanks}\n\nYêu cầu mới: {question}",
        previous_prompt(previous)
    );
    vec![Message { role: "system", content: system_prompt(language) }, Message { role: "user", content }]
}

const PICK_PROMPT: &str = "Bạn chọn Sheet trong file Excel để trả lời yêu cầu của người dùng. \
Người dùng hỏi bằng tiếng Việt (có thể không dấu hoặc viết tắt) hoặc tiếng Anh.

Mỗi dòng trong danh mục có dạng: số thứ tự. tên Sheet (số dòng): các cột.
Trả về DUY NHẤT số thứ tự của Sheet cần dùng, Sheet quan trọng nhất trước, tối đa 3 số, cách nhau bằng dấu phẩy. Không giải thích.

Quy tắc:
- Chọn Sheet có đủ các cột cần để lọc, chia nhóm và tính theo yêu cầu.
- Nhiều Sheet cùng phù hợp thì ưu tiên Sheet dữ liệu gốc có nhiều dòng, không phải Sheet báo cáo đã tổng hợp sẵn.
- Yêu cầu mới nói tiếp yêu cầu trước thì chọn Sheet phù hợp với cả hai.";

/// Hỏi AI cần những Sheet nào, khi file có quá nhiều Sheet để gửi hết cấu trúc.
/// `hidden`: cột liên quan tới câu hỏi nhưng không đủ chỗ trong danh mục.
pub fn pick_messages(catalog: &str, hidden: &str, question: &str, previous: &[Previous]) -> Vec<Message> {
    let before = previous.last().map(|p| format!("Yêu cầu trước: {}\n", p.question)).unwrap_or_default();
    let content = format!("Danh mục Sheet:\n{catalog}\n{hidden}{before}Yêu cầu mới: {question}");
    vec![Message { role: "system", content: PICK_PROMPT.into() }, Message { role: "user", content }]
}

const COMMENT_PROMPT: &str = r#"Bạn là chuyên viên phân tích dữ liệu, viết cho người quản lý không rành kỹ thuật. Dựa vào số liệu được cung cấp, viết 4 đến 6 nhận xét bằng tiếng Việt tự nhiên.

Quy tắc:
- Mỗi nhận xét là một dòng bắt đầu bằng "- ", gồm một câu ngắn nêu rõ ý nghĩa của con số (ai dẫn đầu, ai thấp, chênh lệch, tập trung, tăng giảm, điểm cần chú ý).
- Chỉ dùng các con số có sẵn, chép nguyên định dạng. Không tự tính thêm số mới, không làm tròn.
- Không đoán nguyên nhân khi số liệu không cho biết.
- Ưu tiên điều người dùng hỏi. Không viết tiêu đề hay lời mở đầu."#;

const COMMENT_PROMPT_EN: &str = r#"You are a data analyst writing for a manager who is not technical. Based on the figures provided, write 4 to 6 comments in plain, natural English.

Rules:
- Write every comment in English, even if the request or the column names are in Vietnamese. Keep names from the data exactly as they are.
- Each comment is one line starting with "- ": one short sentence saying what the figure means (who leads, who is behind, gaps, concentration, growth or decline, what needs attention).
- Use only the figures provided and copy their format exactly. Do not calculate new figures and do not round.
- Write months exactly as given, e.g. 12/2026, never as a month name.
- Do not guess causes the figures do not show.
- Put what the reader asked about first. No heading or introduction."#;

/// `has_blanks`: chỉ dặn về nhóm trống khi số liệu có nhóm đó, nếu không AI sẽ nhắc tới dữ liệu không tồn tại.
pub fn comment_messages(numbers: &str, question: &str, has_blanks: bool, language: Language) -> Vec<Message> {
    let blanks = match (has_blanks, language) {
        (false, _) => "",
        (true, Language::Vi) => "Lưu ý: nhóm \"(Trống)\" là các dòng chưa điền dữ liệu, cần nhắc người dùng kiểm tra.\n",
        (true, Language::En) => "Note: the \"(Blank)\" group is rows with missing data; remind the reader to check them.\n",
    };
    let content = language.pick(
        format!("Số liệu:\n{numbers}\n{blanks}Yêu cầu: {question}"),
        format!("Figures:\n{numbers}\n{blanks}Request: {question}"),
    );
    let system = language.pick(COMMENT_PROMPT, COMMENT_PROMPT_EN);
    vec![Message { role: "system", content: system.into() }, Message { role: "user", content }]
}

const ANSWER_PROMPT: &str = r#"Bạn trả lời câu hỏi về số liệu cho người dùng không rành kỹ thuật, bằng tiếng Việt tự nhiên. App đã tính sẵn bảng kết quả từ file của họ.

Quy tắc:
- Câu đầu tiên trả lời thẳng câu hỏi. Bảng chỉ có một dòng thì dừng ở đó. Bảng có nhiều dòng thì thêm 1 đến 3 nhận xét đáng chú ý (ai dẫn đầu, ai thấp, chênh lệch, điểm bất thường).
- Mỗi câu viết trên một dòng riêng, tối đa 4 dòng. Không tiêu đề, không lời chào, không markdown.
- Chỉ dùng các con số có trong bảng, chép nguyên định dạng. Không tự cộng, trừ, chia hay làm tròn.
- Không đoán nguyên nhân khi bảng không cho biết. Không nhắc tới SQL."#;

const ANSWER_PROMPT_EN: &str = r#"You answer questions about data for someone who is not technical, in plain, natural English. The app has already calculated the result table from their file.

Rules:
- Write in English even if the question or the column names are in Vietnamese. Keep names from the data exactly as they are.
- The first sentence answers the question directly. If the table has only one row, stop there. If it has several rows, add 1 to 3 comments worth knowing (who leads, who is behind, gaps, anything unusual).
- Put each sentence on its own line, 4 lines at most. No heading, greeting or markdown.
- Use only figures in the table and copy their format exactly. Do not add, subtract, divide or round.
- Do not guess causes the table does not show. Do not mention SQL."#;

/// Dòng AI trả về thay cho câu trả lời khi người dùng cần một bảng để dùng tiếp.
pub const WANTS_FILE: &str = "TAO_FILE";

const CHOOSE_PROMPT: &str = r#"

Trước khi trả lời, xem người dùng cần gì:
- Muốn biết hoặc nghe nhận xét (bao nhiêu, ai, cái nào, cao nhất, so sánh, tổng theo nhóm, tình hình ra sao): trả lời theo các quy tắc trên.
- Muốn có bảng dữ liệu để dùng tiếp (lọc ra, liệt kê danh sách, xoá dòng, thêm cột, gộp, đối chiếu, VLOOKUP): chỉ trả về đúng một từ TAO_FILE."#;

const CHOOSE_PROMPT_EN: &str = r#"

Before answering, decide what the user needs:
- They want to know something or hear comments (how many, who, which, highest, compare, totals by group, how things are going): answer following the rules above.
- They want a table of data to keep working with (filter, list records, remove rows, add a column, merge, reconcile, VLOOKUP): return exactly one word, TAO_FILE."#;

/// Nhờ AI đọc bảng kết quả rồi trả lời thành lời. `may_choose_file`: cho AI chọn tạo file thay vì trả lời.
pub fn answer_messages(table: &str, question: &str, may_choose_file: bool, language: Language) -> Vec<Message> {
    let content = language.pick(
        format!("Bảng kết quả:\n{table}\nCâu hỏi: {question}"),
        format!("Result table:\n{table}\nQuestion: {question}"),
    );
    let mut system = language.pick(ANSWER_PROMPT, ANSWER_PROMPT_EN).to_string();
    if may_choose_file {
        system += language.pick(CHOOSE_PROMPT, CHOOSE_PROMPT_EN);
    }
    vec![Message { role: "system", content: system }, Message { role: "user", content }]
}

pub fn repair_messages(mut messages: Vec<Message>, sql: &str, error: &str) -> Vec<Message> {
    messages.push(Message { role: "assistant", content: sql.into() });
    messages.push(Message {
        role: "user",
        content: format!("DuckDB báo lỗi:\n{error}\n\nSửa lại và chỉ trả về một câu SELECT đúng."),
    });
    messages
}

/// Nhắc AI một lần khi câu hỏi có vẻ muốn chia nhóm mà kết quả chỉ có một con số.
pub fn grouping_messages(mut messages: Vec<Message>, sql: &str, column: Option<&str>) -> Vec<Message> {
    let column = column.map(|name| format!(" Cột nhóm là {name}.")).unwrap_or_default();
    messages.push(Message { role: "assistant", content: sql.into() });
    messages.push(Message {
        role: "user",
        content: format!("Câu này chỉ ra một con số tổng. Nếu câu hỏi muốn chia theo từng nhóm (\"theo ...\", \"từng ...\", \"mỗi ...\") thì thêm cột nhóm đó và GROUP BY; nếu không thì giữ nguyên.{column} Chỉ trả về một câu SELECT."),
    });
    messages
}

pub fn extract_sql(reply: &str) -> Result<String> {
    if let Some((_, reason)) = reply.split_once(REFUSAL) {
        let reason = reason.lines().next().unwrap_or_default().trim().trim_matches('`');
        return Err(AppError::new("cannot_answer").param("reason", reason));
    }
    let body = match reply.split_once("```") {
        Some((_, rest)) => {
            let block = rest.split("```").next().unwrap_or(rest);
            let language = ["sql", "SQL", "duckdb"].iter().find_map(|tag| block.strip_prefix(tag));
            language.unwrap_or(block)
        }
        None => reply,
    };
    let sql = body.trim().trim_end_matches(';').trim();
    if sql.is_empty() {
        return Err(AppError::new("llm_failed").detail("The model returned no SQL"));
    }
    Ok(sql.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_sql_from_common_reply_shapes() {
        assert_eq!(extract_sql("SELECT 1;").unwrap(), "SELECT 1");
        assert_eq!(extract_sql("Đây là SQL:\n```sql\nSELECT 1;\n```\nXong").unwrap(), "SELECT 1");
        assert_eq!(extract_sql("```\nSELECT ';'\n```").unwrap(), "SELECT ';'");
        assert_eq!(extract_sql(" ").unwrap_err().code, "llm_failed");
    }

    #[test]
    fn previous_prompt_keeps_only_recent_short_turns() {
        let turn = |question: &str, sql: &str| Previous { question: question.into(), sql: sql.into() };
        assert_eq!(previous_prompt(&[]), "");
        assert_eq!(previous_prompt(&[turn("dài", &"x".repeat(2000))]), "");
        let prompt = previous_prompt(&[turn("câu 1", "SELECT 1"), turn("câu 2", "SELECT 2"), turn("câu 3", "SELECT 3")]);
        assert!(!prompt.contains("câu 1"));
        assert!(prompt.find("câu 2") < prompt.find("câu 3"));
        assert!(prompt.contains("SELECT 3"));
    }

    #[test]
    fn drops_reasoning_from_other_models() {
        assert_eq!(answer_only("<think>\n- nháp\nSELECT 0\n</think>\n\nSELECT 1"), "SELECT 1");
        assert_eq!(answer_only("SELECT 1"), "SELECT 1");
    }

    #[test]
    fn system_prompt_follows_language() {
        for language in [Language::Vi, Language::En] {
            assert!(!system_prompt(language).contains(['{', '}']));
        }
        assert!(system_prompt(Language::Vi).contains("AS \"Tổng doanh thu\"."));
        assert!(system_prompt(Language::En).contains("KHONG_THE: <short reason, always written in English"));
    }

    #[test]
    fn passes_on_refusal_reason() {
        let error = extract_sql("KHONG_THE: File không có cột lợi nhuận").unwrap_err();
        assert_eq!(error.code, "cannot_answer");
        assert_eq!(error.params["reason"], "File không có cột lợi nhuận");
    }
}
