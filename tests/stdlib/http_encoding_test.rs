//! The HTTP client undoes a response's `Content-Encoding`.

use olang::{Interpreter, Parser, Value};
use std::io::{Read, Write};

/// Serve one response with this `Content-Encoding` and body, and answer
/// what `src` makes of it, where `URL` is the server's address.
fn with_response(encoding: &str, body: Vec<u8>, src: &str) -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let url = format!("http://{}/", listener.local_addr().unwrap());
    let encoding = encoding.to_string();
    let server = std::thread::spawn(move || {
        let (mut stream, _) = listener.accept().unwrap();
        let mut seen = Vec::new();
        let mut buf = [0u8; 1024];
        while !seen.windows(4).any(|w| w == b"\r\n\r\n") {
            let n = stream.read(&mut buf).unwrap();
            assert!(n > 0, "request cut short");
            seen.extend_from_slice(&buf[..n]);
        }
        let head = format!(
            "HTTP/1.1 200 OK\r\nContent-Encoding: {encoding}\r\nX-Kept: yes\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            body.len()
        );
        stream.write_all(head.as_bytes()).unwrap();
        stream.write_all(&body).unwrap();
    });
    let program = Parser::new()
        .parse(&src.replace("URL", &format!("{url:?}")))
        .expect("parse");
    let got = Interpreter::new()
        .eval_program(program)
        .map(|v| match v {
            Value::String(ref s) => s.to_string(),
            other => other.to_string(),
        })
        .unwrap_or_else(|e| format!("raised: {e}"));
    server.join().unwrap();
    got
}

fn gzip(text: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(text).unwrap();
    e.finish().unwrap()
}

fn zlib(text: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(text).unwrap();
    e.finish().unwrap()
}

fn raw_deflate(text: &[u8]) -> Vec<u8> {
    let mut e = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
    e.write_all(text).unwrap();
    e.finish().unwrap()
}

fn brotli(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::new();
    brotli::CompressorWriter::new(&mut out, 4096, 5, 22)
        .write_all(text)
        .unwrap();
    out
}

const TEXT: &[u8] = "héllo, compressed".as_bytes();

#[test]
fn a_compressed_body_arrives_as_its_text() {
    for (encoding, body) in [
        ("gzip", gzip(TEXT)),
        ("x-gzip", gzip(TEXT)),
        ("GZIP", gzip(TEXT)),
        ("deflate", zlib(TEXT)),
        ("deflate", raw_deflate(TEXT)),
        ("br", brotli(TEXT)),
        ("deflate, gzip", gzip(&zlib(TEXT))),
        ("identity", TEXT.to_vec()),
    ] {
        let got = with_response(encoding, body, "unwrap(http.get(URL)).body");
        assert_eq!(got, "héllo, compressed", "{encoding}");
    }
}

#[test]
fn bytes_are_decompressed_too_and_the_headers_say_so() {
    let got = with_response(
        "gzip",
        gzip(TEXT),
        "let r = unwrap(http.get(URL, #{ \"bytes\": true }))\n\
         show([unwrap(bytes.to_string(r.body)), r.headers[\"x-kept\"], \
         show(r.headers[\"content-encoding\"]), show(r.headers[\"content-length\"])])",
    );
    assert_eq!(got, r#"["héllo, compressed", "yes", "()", "()"]"#);
}

#[test]
fn an_encoding_it_does_not_know_is_left_as_sent() {
    let got = with_response(
        "zstd",
        b"as sent".to_vec(),
        "let r = unwrap(http.get(URL))\nr.headers[\"content-encoding\"] + \": \" + r.body",
    );
    assert_eq!(got, "zstd: as sent");
}

#[test]
fn a_body_that_does_not_decompress_is_an_err() {
    let mut cut = gzip(TEXT);
    cut.truncate(cut.len() / 2);
    for body in [b"not gzip at all".to_vec(), cut] {
        let got = with_response("gzip", body, "show(http.get(URL))");
        assert!(
            got.starts_with("Err(") && got.contains("Failed to read response body"),
            "{got}"
        );
    }
}
