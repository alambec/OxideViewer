//! Reading drafts kept in the browser (IndexedDB): database `oxideviewer`,
//! version 1, store `drafts` without key path. Each value is
//! `{ savedAt: number (ms), meta: string (JSON of a `DraftRecord`),
//! layers: Array<Uint8Array> }` under the key `drafts::record_key`.
//!
//! Every request is awaited through a `Promise` resolved by its `onsuccess`
//! and rejected by its `onerror`; writes also wait for their transaction to
//! complete (a full quota aborts it only then).

use std::cell::RefCell;

use js_sys::{Array, Object, Promise, Reflect, Uint8Array};
use wasm_bindgen::JsCast;
use wasm_bindgen::prelude::*;
use wasm_bindgen_futures::JsFuture;
use web_sys::{
    IdbCursorWithValue, IdbDatabase, IdbObjectStore, IdbOpenDbRequest, IdbRequest, IdbTransaction,
    IdbTransactionMode, IdbVersionChangeEvent,
};

use crate::drafts::is_expired;

const DB_NAME: &str = "oxideviewer";
const DB_VERSION: u32 = 1;
const STORE: &str = "drafts";

thread_local! {
    /// The open database, opened on first use.
    static DB: RefCell<Option<IdbDatabase>> = const { RefCell::new(None) };
}

fn js_text(e: JsValue) -> String {
    if let Some(e) = e.dyn_ref::<js_sys::Error>() {
        return String::from(e.message());
    }
    e.as_string().unwrap_or_else(|| format!("{e:?}"))
}

/// Result of `request` once it succeeds, its error otherwise.
async fn wait(request: &IdbRequest) -> Result<JsValue, String> {
    let promise = Promise::new(&mut |resolve, reject| {
        request.set_onsuccess(Some(&resolve));
        request.set_onerror(Some(&reject));
    });
    let outcome = JsFuture::from(promise).await;
    request.set_onsuccess(None);
    request.set_onerror(None);
    match outcome {
        Ok(_) => request.result().map_err(js_text),
        Err(_) => Err(request
            .error()
            .ok()
            .flatten()
            .map(|e| format!("{} : {}", e.name(), e.message()))
            .unwrap_or_else(|| "erreur IndexedDB".to_owned())),
    }
}

/// Resolves when `tx` is committed, fails when it aborts (quota…).
fn committed(tx: &IdbTransaction) -> JsFuture {
    let promise = Promise::new(&mut |resolve, reject| {
        tx.set_oncomplete(Some(&resolve));
        tx.set_onabort(Some(&reject));
        tx.set_onerror(Some(&reject));
    });
    JsFuture::from(promise)
}

async fn done(tx: &IdbTransaction, pending: JsFuture) -> Result<(), String> {
    match pending.await {
        Ok(_) => Ok(()),
        Err(_) => Err(tx
            .error()
            .map(|e| format!("{} : {}", e.name(), e.message()))
            .unwrap_or_else(|| "transaction IndexedDB interrompue".to_owned())),
    }
}

async fn open() -> Result<IdbDatabase, String> {
    let factory = web_sys::window()
        .ok_or("pas de fenêtre")?
        .indexed_db()
        .map_err(js_text)?
        .ok_or("IndexedDB indisponible")?;
    let request: IdbOpenDbRequest = factory
        .open_with_u32(DB_NAME, DB_VERSION)
        .map_err(js_text)?;
    let upgrade = {
        let request = request.clone();
        Closure::<dyn FnMut(IdbVersionChangeEvent)>::new(move |_| {
            let Ok(db) = request.result() else { return };
            let db: IdbDatabase = db.unchecked_into();
            if !db.object_store_names().contains(STORE) {
                let _ = db.create_object_store(STORE);
            }
        })
    };
    request.set_onupgradeneeded(Some(upgrade.as_ref().unchecked_ref()));
    let result = wait(&request).await;
    request.set_onupgradeneeded(None);
    drop(upgrade);
    let db: IdbDatabase = result?.unchecked_into();
    // Another tab upgrading the database: let it, and reopen next time.
    let close = Closure::<dyn FnMut()>::new({
        let db = db.clone();
        move || {
            db.close();
            DB.with_borrow_mut(|d| *d = None);
        }
    });
    db.set_onversionchange(Some(close.as_ref().unchecked_ref()));
    close.forget();
    Ok(db)
}

/// A transaction on the store, the database opened (or reopened, once it
/// was closed by the browser) as needed.
async fn transaction(mode: IdbTransactionMode) -> Result<(IdbTransaction, IdbObjectStore), String> {
    for _ in 0..2 {
        let db = match DB.with_borrow(Clone::clone) {
            Some(db) => db,
            None => {
                let db = open().await?;
                DB.with_borrow_mut(|d| *d = Some(db.clone()));
                db
            }
        };
        match db.transaction_with_str_and_mode(STORE, mode) {
            Ok(tx) => {
                let store = tx.object_store(STORE).map_err(js_text)?;
                return Ok((tx, store));
            }
            // Closed meanwhile (storage cleared…): reopen it once.
            Err(_) => DB.with_borrow_mut(|d| *d = None),
        }
    }
    Err("base IndexedDB inaccessible".to_owned())
}

/// Writes the draft `key`, replacing the previous one.
pub async fn put(
    key: &str,
    saved_at_ms: f64,
    meta: &str,
    layers: &[Vec<u8>],
) -> Result<(), String> {
    let value = Object::new();
    let set =
        |name: &str, v: &JsValue| Reflect::set(&value, &JsValue::from_str(name), v).map(|_| ());
    set("savedAt", &JsValue::from_f64(saved_at_ms)).map_err(js_text)?;
    set("meta", &JsValue::from_str(meta)).map_err(js_text)?;
    let array = Array::new();
    for bytes in layers {
        array.push(&Uint8Array::from(bytes.as_slice()));
    }
    set("layers", &array).map_err(js_text)?;
    let (tx, store) = transaction(IdbTransactionMode::Readwrite).await?;
    let pending = committed(&tx);
    let request = store
        .put_with_key(&value, &JsValue::from_str(key))
        .map_err(js_text)?;
    wait(&request).await?;
    done(&tx, pending).await
}

/// The draft `key`: its meta (empty when missing) and its layers, `None`
/// when there is none.
pub async fn get(key: &str) -> Result<Option<(String, Vec<Vec<u8>>)>, String> {
    let (_tx, store) = transaction(IdbTransactionMode::Readonly).await?;
    let request = store.get(&JsValue::from_str(key)).map_err(js_text)?;
    let value = wait(&request).await?;
    if value.is_undefined() || value.is_null() {
        return Ok(None);
    }
    let field =
        |name: &str| Reflect::get(&value, &JsValue::from_str(name)).unwrap_or(JsValue::UNDEFINED);
    // A value of another shape is read as an unreadable draft (empty meta).
    let meta = field("meta").as_string().unwrap_or_default();
    let layers = field("layers")
        .dyn_into::<Array>()
        .map(|a| {
            a.iter()
                .filter_map(|l| l.dyn_into::<Uint8Array>().ok())
                .map(|l| l.to_vec())
                .collect()
        })
        .unwrap_or_default();
    Ok(Some((meta, layers)))
}

/// Removes the draft `key`.
pub async fn delete(key: &str) -> Result<(), String> {
    let (tx, store) = transaction(IdbTransactionMode::Readwrite).await?;
    let pending = committed(&tx);
    let request = store.delete(&JsValue::from_str(key)).map_err(js_text)?;
    wait(&request).await?;
    done(&tx, pending).await
}

/// Removes the drafts saved more than `DRAFT_MAX_AGE_DAYS` before
/// `now_ms` (and those without a date); how many were removed.
pub async fn purge(now_ms: f64) -> Result<usize, String> {
    let (tx, store) = transaction(IdbTransactionMode::Readwrite).await?;
    let pending = committed(&tx);
    let request = store.open_cursor().map_err(js_text)?;
    let mut removed = 0;
    loop {
        let result = wait(&request).await?;
        if result.is_null() || result.is_undefined() {
            break;
        }
        let cursor: IdbCursorWithValue = result.unchecked_into();
        let saved_at = cursor
            .value()
            .ok()
            .and_then(|v| Reflect::get(&v, &JsValue::from_str("savedAt")).ok())
            .and_then(|v| v.as_f64());
        if saved_at.is_none_or(|t| is_expired(t, now_ms)) {
            cursor.delete().map_err(js_text)?;
            removed += 1;
        }
        cursor.continue_().map_err(js_text)?;
    }
    done(&tx, pending).await?;
    Ok(removed)
}
