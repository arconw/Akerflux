//! Pushes run in the current Git workspace and its normal credential context.

use super::short::show;
use super::*;
use crate::main_push;
use std::io::Write;
use std::process::Stdio;

pub(super) fn command(globals: &Globals, args: &[String]) -> Result<i32, CliError> {
    match args {
        [action] if matches!(action.as_str(), "subscribe" | "unsubscribe") => {
            let value = call(globals, &format!("main.{action}"), json!({}))?;
            show(globals, &value, |value| {
                if value["subscribed"] == true {
                    println!("Subscribed to changes to origin/main");
                } else {
                    println!("Unsubscribed from changes to origin/main");
                }
            });
            Ok(0)
        }
        [action] if action == "push" => push(globals),
        _ => Err(CliError::Usage("Use `af main subscribe`, `af main unsubscribe`, or `af main push`.".into())),
    }
}

fn push(globals: &Globals) -> Result<i32, CliError> {
    let workspace = current_directory_path().canonicalize().map_err(|error| CliError::Usage(error.to_string()))?;
    let mut params = json!({ "workspace": workspace });
    call(globals, "main.push_receipt", params.clone())?;
    let tip = main_push::resolve(&workspace, "HEAD^{commit}").map_err(CliError::Usage)?;
    let output = std::process::Command::new("git")
        .current_dir(&workspace)
        .args(["push", "--porcelain", "--", "origin", &format!("{tip}:{}", main_push::REF)])
        .stdin(Stdio::inherit())
        .stderr(Stdio::inherit())
        .output().map_err(|error| CliError::Usage(error.to_string()))?;
    if !globals.json || !output.status.success() {
        std::io::stdout().write_all(&output.stdout).map_err(|error| CliError::Usage(error.to_string()))?;
    }
    if !output.status.success() {
        return Ok(output.status.code().unwrap_or(1));
    }
    let porcelain = String::from_utf8_lossy(&output.stdout);
    let value = match main_push::receipt(&porcelain, Some(&tip)) {
        Some(receipt) => {
            if let Some(before) = receipt.before {
                params["before"] = json!(before);
            }
            params["after"] = json!(receipt.after);
            call(globals, "main.push_receipt", params)?
        }
        None => json!({ "recorded": false }),
    };
    if globals.json {
        print_value(globals, "main.push_receipt", &value);
    }
    Ok(0)
}
