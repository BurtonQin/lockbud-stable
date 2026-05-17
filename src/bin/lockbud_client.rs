use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::env;
use std::io::{BufRead, BufReader, Write};
use std::net::TcpStream;
use std::process::ExitCode;

#[derive(Debug, Serialize, Deserialize)]
struct Request {
    id: u64,
    method: String,

    #[serde(default)]
    params: Value,
}

#[derive(Debug, Deserialize, Serialize)]
struct Response {
    id: u64,
    ok: bool,

    #[serde(default)]
    result: Option<Value>,

    #[serde(default)]
    error: Option<ProtocolError>,
}

#[derive(Debug, Deserialize, Serialize)]
struct ProtocolError {
    code: String,
    message: String,

    #[serde(default)]
    details: Option<Value>,
}

fn main() -> ExitCode {
    let args: Vec<String> = env::args().collect();

    let addr = args
        .get(1)
        .cloned()
        .unwrap_or_else(|| "127.0.0.1:7878".to_string());

    let method = args.get(2).cloned().unwrap_or_else(|| "ping".to_string());

    let params = match args.get(3) {
        Some(raw) => match serde_json::from_str::<Value>(raw) {
            Ok(v) => v,
            Err(err) => {
                eprintln!("invalid params JSON: {err}");
                return ExitCode::FAILURE;
            }
        },
        None => Value::Object(Default::default()),
    };

    match send_request(&addr, 1, &method, params) {
        Ok(response) => {
            println!("{}", serde_json::to_string_pretty(&response).unwrap());

            if response.ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
        Err(err) => {
            eprintln!("client error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn send_request(addr: &str, id: u64, method: &str, params: Value) -> anyhow::Result<Response> {
    let mut stream = TcpStream::connect(addr)?;

    let request = Request {
        id,
        method: method.to_string(),
        params,
    };

    let request_line = serde_json::to_string(&request)?;
    writeln!(stream, "{request_line}")?;
    stream.flush()?;

    let mut reader = BufReader::new(stream);
    let mut response_line = String::new();
    reader.read_line(&mut response_line)?;

    if response_line.trim().is_empty() {
        anyhow::bail!("empty response from server");
    }

    let response: Response = serde_json::from_str(&response_line)?;
    Ok(response)
}
