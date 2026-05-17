use std::io::{BufRead, BufReader, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::mpsc;
use std::thread;

use crate::protocol::{err, Request, RequestEnvelope, Response};

pub fn spawn_tcp_server(
    addr: &str,
    request_tx: mpsc::Sender<RequestEnvelope>,
) -> thread::JoinHandle<()> {
    let addr = addr.to_string();
    let listener = TcpListener::bind(&addr).unwrap_or_else(|err| {
        panic!("[lockbud] failed to bind {addr}: {err}");
    });

    thread::spawn(move || {
        eprintln!("[lockbud] TCP server listening on {addr}");

        for stream_result in listener.incoming() {
            let mut stream = match stream_result {
                Ok(stream) => stream,
                Err(err) => {
                    eprintln!("[lockbud] accept error: {err}");
                    continue;
                }
            };

            if handle_client(&mut stream, &request_tx) {
                return;
            }
        }
    })
}

fn handle_client(stream: &mut TcpStream, request_tx: &mpsc::Sender<RequestEnvelope>) -> bool {
    let reader_stream = match stream.try_clone() {
        Ok(stream) => stream,
        Err(err) => {
            eprintln!("[lockbud] stream clone error: {err}");
            return false;
        }
    };
    let reader = BufReader::new(reader_stream);

    for line_result in reader.lines() {
        let line = match line_result {
            Ok(line) => line,
            Err(err) => {
                eprintln!("[lockbud] socket read error: {err}");
                break;
            }
        };

        if line.trim().is_empty() {
            continue;
        }

        let request: Request = match serde_json::from_str(&line) {
            Ok(request) => request,
            Err(parse_err) => {
                write_response(
                    stream,
                    err(
                        0,
                        "invalid_params",
                        format!("invalid JSON request: {parse_err}"),
                        None,
                    ),
                );
                continue;
            }
        };
        let should_exit = request.method == "exit";
        let request_id = request.id;
        let (response_tx, response_rx) = mpsc::channel::<Response>();
        let envelope = RequestEnvelope {
            request,
            response_tx,
        };

        if request_tx.send(envelope).is_err() {
            write_response(
                stream,
                err(request_id, "internal_error", "compiler session is gone", None),
            );
            return true;
        }

        match response_rx.recv() {
            Ok(response) => write_response(stream, response),
            Err(recv_err) => {
                eprintln!("[lockbud] response receive error: {recv_err}");
                break;
            }
        }

        if should_exit {
            eprintln!("[lockbud] TCP server received exit");
            return true;
        }
    }

    false
}

fn write_response(stream: &mut TcpStream, response: Response) {
    match serde_json::to_string(&response) {
        Ok(line) => {
            let _ = writeln!(stream, "{line}");
            let _ = stream.flush();
        }
        Err(serialize_err) => {
            let fallback = err(
                response.id,
                "internal_error",
                format!("failed to serialize response: {serialize_err}"),
                None,
            );
            if let Ok(line) = serde_json::to_string(&fallback) {
                let _ = writeln!(stream, "{line}");
                let _ = stream.flush();
            }
        }
    }
}
