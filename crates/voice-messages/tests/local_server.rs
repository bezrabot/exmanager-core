use std::{
    fs,
    net::Ipv4Addr,
    sync::{Arc, mpsc},
    thread::{self, JoinHandle},
    time::Duration,
};

use tiny_http::{Header, Request, Response, Server};
use voice_messages::{Settings, TranscriptionError, transcribe};

const RECORDING: &[u8] = b"OggS\x00\xff\r\nOpusHead\x00";

fn serve(server: &Arc<Server>, reply: impl FnOnce(Request) + Send + 'static) -> JoinHandle<()> {
    let server = Arc::clone(server);
    thread::spawn(move || {
        let request = server
            .recv_timeout(Duration::from_secs(5))
            .unwrap()
            .expect("client did not send a request");
        reply(request);
    })
}

fn header<'a>(request: &'a Request, name: &'static str) -> &'a str {
    request
        .headers()
        .iter()
        .find(|header| header.field.equiv(name))
        .expect("missing header")
        .value
        .as_str()
}

#[tokio::test]
async fn transcribes_only_at_the_configured_address_and_reports_failures() {
    let first = Arc::new(Server::http((Ipv4Addr::LOCALHOST, 0)).unwrap());
    let second = Arc::new(Server::http((Ipv4Addr::LOCALHOST, 0)).unwrap());
    let temp = tempfile::tempdir().unwrap();
    let key_file = temp.path().join("key");
    fs::write(&key_file, "invented-token\n").unwrap();
    let mut settings = Settings {
        base_address: format!("http://{}/test-api/", first.server_addr()),
        model: "invented-model".into(),
        key_file,
        longest_wait: Duration::from_secs(5),
        largest_file: RECORDING.len(),
    };

    let reply = serve(&first, |mut request| {
        assert_eq!(request.method(), &tiny_http::Method::Post);
        assert_eq!(request.url(), "/test-api/audio/transcriptions");
        assert_eq!(header(&request, "Authorization"), "Bearer invented-token");
        let boundary = header(&request, "Content-Type")
            .strip_prefix("multipart/form-data; boundary=")
            .unwrap()
            .to_owned();
        let expected = format!(
            "--{boundary}\r\nContent-Disposition: form-data; name=\"model\"\r\n\r\ninvented-model\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"response_format\"\r\n\r\njson\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"language\"\r\n\r\nru\r\n\
             --{boundary}\r\nContent-Disposition: form-data; name=\"file\"; filename=\"sample.ogg\"\r\n\
             Content-Type: audio/ogg\r\n\r\n"
        );
        let mut expected = expected.into_bytes();
        expected.extend_from_slice(RECORDING);
        expected.extend_from_slice(format!("\r\n--{boundary}--\r\n").as_bytes());
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        let matches = body == expected;
        request
            .respond(Response::from_string(r#"{"text":" first sample "}"#))
            .unwrap();
        assert!(matches, "unexpected multipart form");
    });
    let result = transcribe(&settings, RECORDING, "sample.ogg", Some("ru")).await;
    reply.join().unwrap();
    assert_eq!(result, Ok("first sample".into()));

    settings.base_address = format!("http://{}", second.server_addr());
    let reply = serve(&second, |mut request| {
        assert_eq!(request.url(), "/audio/transcriptions");
        let mut body = Vec::new();
        request.as_reader().read_to_end(&mut body).unwrap();
        assert!(
            !body
                .windows(b"name=\"language\"".len())
                .any(|part| part == b"name=\"language\"")
        );
        request
            .respond(Response::from_string(r#"{"text":"second sample"}"#))
            .unwrap();
    });
    let result = transcribe(&settings, RECORDING, "sample.ogg", None).await;
    reply.join().unwrap();
    assert_eq!(result, Ok("second sample".into()));

    let reply = serve(&second, |request| {
        request
            .respond(Response::from_string("untrusted error body").with_status_code(503))
            .unwrap();
    });
    let result = transcribe(&settings, RECORDING, "sample.ogg", Some("ru")).await;
    reply.join().unwrap();
    assert_eq!(result, Err(TranscriptionError::Http(503)));

    let reply = serve(&second, |request| {
        request
            .respond(Response::from_string(r#"{"text":"  "}"#))
            .unwrap();
    });
    let result = transcribe(&settings, RECORDING, "sample.ogg", Some("ru")).await;
    reply.join().unwrap();
    assert_eq!(result, Err(TranscriptionError::EmptyText));

    let target = format!("http://{}/elsewhere", first.server_addr());
    let reply = serve(&second, move |request| {
        request
            .respond(
                Response::empty(303).with_header(Header::from_bytes("Location", target).unwrap()),
            )
            .unwrap();
    });
    let result = transcribe(&settings, RECORDING, "sample.ogg", Some("ru")).await;
    reply.join().unwrap();
    assert_eq!(result, Err(TranscriptionError::Http(303)));
    assert!(first.try_recv().unwrap().is_none());

    settings.longest_wait = Duration::from_millis(300);
    let (finished, waiting) = mpsc::channel();
    let reply = serve(&second, move |_request| {
        waiting.recv_timeout(Duration::from_secs(3)).unwrap();
    });
    let result = transcribe(&settings, RECORDING, "sample.ogg", Some("ru")).await;
    finished.send(()).unwrap();
    reply.join().unwrap();
    assert_eq!(result, Err(TranscriptionError::Timeout));
}
