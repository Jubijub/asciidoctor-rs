//! The interface of the WebAssembly build (`wasm32-wasip1`, a library): the host (a web worker)
//! gives each message and gets the answers. It has the files of the workspace through WASI, from
//! a file system in memory (`editors/vscode/src/web`).

use std::cell::RefCell;

use lsp_server::{Message, Response};
use serde_json::Value;

use crate::Session;

thread_local! {
    static SESSION: RefCell<Option<Session>> = const { RefCell::new(None) };
    static ANSWER: RefCell<Vec<u8>> = const { RefCell::new(Vec::new()) };
}

/// Room for a message of `length` bytes, which [`answer`] takes back.
#[unsafe(no_mangle)]
pub extern "C" fn room(length: usize) -> *mut u8 {
    Box::into_raw(vec![0u8; length].into_boxed_slice()).cast()
}

/// Handles the message (JSON) at `message`, a room of `length` bytes. Returns how long the
/// answers are, a JSON array, which are at [`answers`] until the next message.
///
/// # Safety
///
/// `message` comes from [`room`], with the same `length`, once.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn answer(message: *mut u8, length: usize) -> usize {
    // SAFETY: as this function asks
    let message = unsafe { Box::from_raw(std::ptr::slice_from_raw_parts_mut(message, length)) };
    let answers = match serde_json::from_slice(&message) {
        Ok(message) => handle(message),
        Err(_) => Vec::new(),
    };
    let json = serde_json::to_vec(&answers).unwrap_or_default();
    let length = json.len();
    ANSWER.replace(json);
    length
}

/// Where the last answers are.
#[unsafe(no_mangle)]
pub extern "C" fn answers() -> *const u8 {
    ANSWER.with_borrow(|answer| answer.as_ptr())
}

fn handle(message: Message) -> Vec<Message> {
    SESSION.with_borrow_mut(|session| match (&message, session.as_mut()) {
        (Message::Request(request), _) if request.method == "initialize" => {
            let (new, result) = Session::new(&request.params);
            *session = Some(new);
            vec![Response::new_ok(request.id.clone(), result).into()]
        }
        (Message::Request(request), _) if request.method == "shutdown" => {
            vec![Response::new_ok(request.id.clone(), Value::Null).into()]
        }
        // files it looked for are there now
        (Message::Notification(n), Some(session)) if n.method == "asciidocrs/forget" => {
            session.server.workspace.changed();
            Vec::new()
        }
        (_, Some(session)) => session.handle(message),
        (_, None) => Vec::new(),
    })
}
