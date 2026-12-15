//! Pull-based C ABI. Each turn owns its Rust state. Host calls are serialized per handle.
//! All input strings are borrowed for the call and every returned string is released here.
mod completion;
mod execution;

use serde::de::DeserializeOwned;
use serde_json::{Value, json};
use std::{
    ffi::{CStr, CString, c_char},
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{Mutex, OnceLock, mpsc},
};
use tokio::{runtime::Runtime, sync::oneshot};
use tokio_util::sync::CancellationToken;

enum Event {
    Request(Value, oneshot::Sender<Value>),
    Finished(Value),
}

#[derive(Clone)]
struct Host {
    events: mpsc::Sender<Event>,
    cancel: CancellationToken,
}

impl Host {
    async fn request<T: DeserializeOwned>(&self, request: Value) -> Result<T, ()> {
        let (send, recv) = oneshot::channel();
        self.events
            .send(Event::Request(request, send))
            .map_err(|_| ())?;
        tokio::select! {
            biased;
            _ = self.cancel.cancelled() => Err(()),
            reply = recv => serde_json::from_value(reply.map_err(|_| ())?).map_err(|_| ()),
        }
    }
}

pub struct Turn {
    cursor: Mutex<Cursor>,
    cancel: CancellationToken,
}

struct Cursor {
    events: mpsc::Receiver<Event>,
    reply: Option<oneshot::Sender<Value>>,
}

#[allow(unsafe_code)]
unsafe fn from_c<T: DeserializeOwned>(data: *const c_char) -> Option<T> {
    if data.is_null() {
        return None;
    }
    // The host keeps the NUL-terminated input alive until this ABI call returns.
    serde_json::from_slice(unsafe { CStr::from_ptr(data) }.to_bytes()).ok()
}

/// # Safety
/// A non-null input must address a readable NUL-terminated UTF-8 JSON string.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ez_agent_v1_start(input: *const c_char) -> *mut Turn {
    catch_unwind(|| {
        let options = unsafe { from_c(input) }?;
        spawn(move |host| async move {
            match execution::run(options, host).await {
                Ok(true) => json!({"op":"done"}),
                Ok(false) => json!({"op":"error", "error":"execution did not complete"}),
                Err(err) => json!({"op":"error","error":err.to_string()}),
            }
        })
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// Input must be a readable NUL-terminated JSON string for one model request.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ez_agent_v1_complete(input: *const c_char) -> *mut Turn {
    catch_unwind(|| {
        let request = unsafe { from_c(input) }?;
        spawn(move |host| async move {
            match completion::run(request, host).await {
                Ok(message) => json!({"op":"done","message":message}),
                Err(error) => json!({"op":"error","error":error.to_string()}),
            }
        })
    })
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

fn spawn<F, Fut>(worker: F) -> Option<*mut Turn>
where
    F: FnOnce(Host) -> Fut + Send + 'static,
    Fut: std::future::Future<Output = Value> + Send + 'static,
{
    static RUNTIME: OnceLock<Result<Runtime, std::io::Error>> = OnceLock::new();
    let rt = RUNTIME
        .get_or_init(|| {
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
        })
        .as_ref()
        .ok()?;
    let (send, events) = mpsc::channel();
    let cancel = CancellationToken::new();
    let host = Host {
        events: send.clone(),
        cancel: cancel.clone(),
    };
    rt.spawn(async move {
        let success = worker(host).await;
        let _ = send.send(Event::Finished(success));
    });
    Some(Box::into_raw(Box::new(Turn {
        cursor: Mutex::new(Cursor {
            events,
            reply: None,
        }),
        cancel,
    })))
}

/// # Safety
/// May overlap next. The caller must keep the handle live until both calls return.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ez_agent_v1_cancel(turn: *const Turn) {
    if let Some(turn) = unsafe { turn.as_ref() } {
        turn.cancel.cancel();
    }
}

/// # Safety
/// The handle must be live and advanced by only one caller at a time. Pass null for
/// the first response, then a readable NUL-terminated JSON string for each reply.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ez_agent_v1_next(turn: *mut Turn, response: *const c_char) -> *mut c_char {
    catch_unwind(AssertUnwindSafe(|| {
        let mut turn = unsafe { turn.as_ref() }?.cursor.lock().ok()?;
        if let Some(send) = turn.reply.take() {
            send.send(unsafe { from_c(response) }?).ok()?;
        } else if !response.is_null() {
            return None;
        }
        let frame = match turn.events.recv().ok()? {
            Event::Request(frame, send) => {
                turn.reply = Some(send);
                frame
            }
            Event::Finished(frame) => frame,
        };
        Some(CString::new(frame.to_string()).ok()?.into_raw())
    }))
    .ok()
    .flatten()
    .unwrap_or(std::ptr::null_mut())
}

/// # Safety
/// The value must be null or an outstanding string returned by this library.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ez_agent_v1_string_free(value: *mut c_char) {
    if !value.is_null() {
        drop(unsafe { CString::from_raw(value) });
    }
}

/// # Safety
/// The handle must be null or a live handle from start, with no call in progress.
#[allow(unsafe_code)]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn ez_agent_v1_close(turn: *mut Turn) {
    if !turn.is_null() {
        let turn = unsafe { Box::from_raw(turn) };
        turn.cancel.cancel();
    }
}
