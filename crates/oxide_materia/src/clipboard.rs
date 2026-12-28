//! The text of the clipboard. In a browser it is read later, and only if the reader lets
//! the page do it: otherwise what was copied here is still good.

use gpui::{App, ClipboardItem, Task};
use std::cell::RefCell;

thread_local! {
    static COPIED: RefCell<Option<String>> = const { RefCell::new(None) };
}

pub fn write(text: String, cx: &App) {
    COPIED.set(Some(text.clone()));
    cx.write_to_clipboard(ClipboardItem::new_string(text));
}

pub fn read(cx: &App) -> Task<Option<String>> {
    #[cfg(not(target_arch = "wasm32"))]
    return Task::ready(cx.read_from_clipboard().and_then(|item| item.text()));
    #[cfg(target_arch = "wasm32")]
    {
        let read = cx.read_from_clipboard_async();
        cx.foreground_executor().spawn(async move {
            match read.await {
                Ok(item) => item.and_then(|item| item.text()),
                Err(_) => COPIED.with_borrow(Clone::clone),
            }
        })
    }
}
