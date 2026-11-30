use std::io::{BufRead, BufReader, Read, Write};
use std::process::{Command, Stdio};

/// Opens `script` in `http-nu --lsp`, shuts the server down, and returns the
/// messages of the diagnostics it published for the script.
fn lsp_diagnostics(script: &str) -> Vec<String> {
    let mut child = Command::new(assert_cmd::cargo::cargo_bin!("http-nu"))
        .arg("--lsp")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();

    let uri = "file:///tmp/lsp-test.nu";
    let messages = [
        serde_json::json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
            "params": {"processId": null, "rootUri": null, "capabilities": {}}}),
        serde_json::json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
        serde_json::json!({"jsonrpc": "2.0", "method": "textDocument/didOpen",
            "params": {"textDocument": {"uri": uri, "languageId": "nushell", "version": 1, "text": script}}}),
        serde_json::json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown", "params": null}),
        serde_json::json!({"jsonrpc": "2.0", "method": "exit", "params": null}),
    ];
    let mut stdin = child.stdin.take().unwrap();
    for m in messages {
        let body = m.to_string();
        write!(stdin, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }
    stdin.flush().unwrap();

    drop(stdin);
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    assert!(child.wait().unwrap().success());

    // The replies, each a `Content-Length` header, a blank line and the JSON.
    let mut reader = BufReader::new(out.as_slice());
    let mut diagnostics = None;
    loop {
        let mut len = None;
        loop {
            let mut line = String::new();
            if reader.read_line(&mut line).unwrap() == 0 {
                return diagnostics.expect("no diagnostics published");
            }
            if line == "\r\n" {
                break;
            }
            if let Some(n) = line.strip_prefix("Content-Length: ") {
                len = Some(n.trim().parse::<usize>().unwrap());
            }
        }
        let mut body = vec![0; len.unwrap()];
        reader.read_exact(&mut body).unwrap();
        let m: serde_json::Value = serde_json::from_slice(&body).unwrap();
        if m["method"] == "textDocument/publishDiagnostics" && m["params"]["uri"] == uri {
            diagnostics = Some(
                m["params"]["diagnostics"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .map(|d| d["message"].as_str().unwrap().to_string())
                    .collect(),
            );
        }
    }
}

#[test]
fn test_lsp_knows_embedded_modules_and_commands() {
    let script = r#"use http-nu/html *
use http-nu/datastar *

{|req|
  let signals = $in | from datastar-signals $req
  .static "./www" $req.path
}
"#;
    assert_eq!(lsp_diagnostics(script), Vec::<String>::new());
}

#[test]
fn test_lsp_reports_errors() {
    let script = "{|req| .static \"./www\" $req.path --fallback }\n";
    assert_eq!(lsp_diagnostics(script), vec!["Missing flag argument."]);
}
