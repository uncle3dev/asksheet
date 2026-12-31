//! Menu macOS theo ngôn ngữ của giao diện.

use tauri::{
    menu::{Menu, PredefinedMenuItem as Item, Submenu},
    AppHandle, Runtime,
};

use crate::text::Language;

pub fn build<R: Runtime>(app: &AppHandle<R>, language: Language) -> tauri::Result<Menu<R>> {
    let t = |vi, en| language.pick(vi, en);
    let separator = || Item::separator(app);
    let about = Submenu::with_items(
        app,
        "AskSheet",
        true,
        &[
            &Item::about(app, Some(t("Giới thiệu AskSheet", "About AskSheet")), None)?,
            &separator()?,
            &Item::hide(app, Some(t("Ẩn AskSheet", "Hide AskSheet")))?,
            &Item::hide_others(app, Some(t("Ẩn ứng dụng khác", "Hide Others")))?,
            &Item::show_all(app, Some(t("Hiện tất cả", "Show All")))?,
            &separator()?,
            &Item::quit(app, Some(t("Thoát AskSheet", "Quit AskSheet")))?,
        ],
    )?;
    let edit = Submenu::with_items(
        app,
        t("Sửa", "Edit"),
        true,
        &[
            &Item::undo(app, Some(t("Hoàn tác", "Undo")))?,
            &Item::redo(app, Some(t("Làm lại", "Redo")))?,
            &separator()?,
            &Item::cut(app, Some(t("Cắt", "Cut")))?,
            &Item::copy(app, Some(t("Sao chép", "Copy")))?,
            &Item::paste(app, Some(t("Dán", "Paste")))?,
            &Item::select_all(app, Some(t("Chọn tất cả", "Select All")))?,
        ],
    )?;
    let window = Submenu::with_items(
        app,
        t("Cửa sổ", "Window"),
        true,
        &[
            &Item::minimize(app, Some(t("Thu nhỏ", "Minimize")))?,
            &Item::fullscreen(app, Some(t("Toàn màn hình", "Toggle Full Screen")))?,
            &Item::close_window(app, Some(t("Đóng cửa sổ", "Close Window")))?,
        ],
    )?;
    Menu::with_items(app, &[&about, &edit, &window])
}
