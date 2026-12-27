//! Linux-only debug driver for exercising the real core from the browser tests.
//! No listening socket. Only the test process can issue calls over stdin.
use crate::{core::Core, media::Tools};
use anyhow::{bail, Result};
use base64::{engine::general_purpose::STANDARD, Engine};
use serde_json::{json, Value};
use std::{
    io::{self, BufRead, Write},
    path::PathBuf,
    sync::Arc,
    thread,
};
fn emit(v: Value) {
    let mut out = io::stdout().lock();
    let _ = writeln!(out, "{}", v);
}
pub fn start() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    if args.next().is_none_or(|x| x != "--qa") {
        bail!("Use Windows for the desktop app.")
    }
    let root = PathBuf::from(args.next().unwrap());
    let sample = PathBuf::from(args.next().unwrap());
    let app = Core::new(
        root.join("data"),
        root.join("videos"),
        Tools::from_dir(std::path::Path::new("")),
        Arc::new(|topic, value| emit(json!({"event":topic,"value":value}))),
    )?;
    app.start_background();
    for line in io::stdin().lock().lines() {
        let req: Value = serde_json::from_str(&line?)?;
        let a = app.clone();
        let sample = sample.clone();
        thread::spawn(move || {
            let result = (|| -> Result<Value> {
                let v = req["value"].clone();
                match req["op"].as_str().unwrap_or_default() {
                    "import" => Ok(json!(a.ingest(vec![sample], false, "")?)),
                    "recordingFixture" => {
                        a.ingest_recording(sample.clone(), "Test run", vec![1.50, 5.75, 10.25])?;
                        Ok(a.model())
                    }
                    "addFixture" => Ok(json!(a.ingest(
                        serde_json::from_value(v)?,
                        false,
                        "Test run"
                    )?)),
                    "copy" => {
                        (a.event)("clipboard", v);
                        Ok(Value::Null)
                    }
                    "serve" => {
                        let res = a.serve(v["path"].as_str().unwrap(), v["range"].as_str())?;
                        Ok(
                            json!({"status":res.status,"headers":res.headers,"base64":STANDARD.encode(res.body)}),
                        )
                    }
                    op => a.handle(op, v),
                }
            })();
            match result {
                Ok(data) => emit(json!({"id":req["id"],"data":data})),
                Err(e) => emit(json!({"id":req["id"],"error":format!("{e:#}")})),
            }
        });
    }
    Ok(())
}
