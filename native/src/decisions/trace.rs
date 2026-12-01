// free signals: https://194-242-56-10.sslip.io/m/gh
// SPDX-License-Identifier: GPL-3.0-or-later
// Copyright (C) 2026 Quarkboy

//! One opt-in JSONL stream per process. Callers supply values already decided this tic.

use serde::Serialize;
use std::fs::File;
use std::io::Write;
use std::sync::{Mutex, OnceLock};

fn output() -> Option<&'static Mutex<Option<File>>> {
    static FILE: OnceLock<Option<Mutex<Option<File>>>> = OnceLock::new();
    FILE.get_or_init(|| {
        let path = std::env::var_os("EVIL_DECISION_TRACE")?;
        match File::create_new(&path) {
            Ok(file) => Some(Mutex::new(Some(file))),
            Err(e) => {
                eprintln!("cannot create decision trace {path:?}: {e}");
                None
            }
        }
    })
    .as_ref()
}

pub(crate) fn enabled() -> bool {
    output().is_some()
}

#[derive(Serialize)]
struct Event<T> {
    tic: i64,
    seat: usize,
    kind: &'static str,
    data: T,
}

pub(crate) fn event<T: Serialize>(
    tic: i64,
    seat: usize,
    kind: &'static str,
    data: impl FnOnce() -> T,
) {
    let Some(output) = output() else { return };
    let mut slot = output.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(file) = slot.as_mut() {
        let record = Event {
            tic,
            seat,
            kind,
            data: data(),
        };
        let line = serde_json::to_vec(&record).map_err(std::io::Error::from);
        if let Err(e) = line.and_then(|mut bytes| {
            bytes.push(b'\n');
            file.write_all(&bytes)
        }) {
            eprintln!("decision trace interrupted: {e}");
            *slot = None;
        }
    }
}
