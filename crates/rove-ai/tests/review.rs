//! The judge of the auto mode: what it is shown, and when its word replaces the user's.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use async_trait::async_trait;
use rove_ai::host::LocalHost;
use rove_ai::review::{ReviewRequest, Reviewer, Verdict};
use rove_ai::session::{AiEvent, AiSession, SessionSettings};
use rove_ai::{Answer, Mode};
use tokio::sync::mpsc;

/// Allows non-dangerous operations with a fixed confidence, declines dangerous ones,
/// and counts everything it is shown.
struct Agreeable {
    confidence: f64,
    seen: Arc<AtomicUsize>,
}

#[async_trait]
impl Reviewer for Agreeable {
    fn name(&self) -> &'static str {
        "test"
    }

    async fn review(&self, request: &ReviewRequest) -> Result<Verdict, String> {
        self.seen.fetch_add(1, Ordering::SeqCst);
        let dangerous = request.reasons.iter().any(|r| r == "risk: dangerous");
        Ok(Verdict {
            allow: !dangerous,
            confidence: Some(self.confidence),
            risk: None,
            reason: None,
        })
    }
}

/// A session in `mode` whose asked approvals are denied; returns it, how many approvals were
/// asked, and the reviewer's count.
fn session_in(mode: Mode, confidence: f64) -> (Arc<AiSession>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    let (events, mut received) = mpsc::unbounded_channel::<AiEvent>();
    let session = Arc::new(AiSession::new(
        Arc::new(LocalHost),
        SessionSettings {
            mode,
            ..SessionSettings::default()
        },
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    ));
    let seen = Arc::new(AtomicUsize::new(0));
    session.set_reviewer(Some((
        Arc::new(Agreeable {
            confidence,
            seen: seen.clone(),
        }),
        0.8,
    )));
    let asked = Arc::new(AtomicUsize::new(0));
    let counter = asked.clone();
    let denier = Arc::downgrade(&session);
    tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            if let (AiEvent::Approval { request_id, .. }, Some(session)) =
                (&event, denier.upgrade())
            {
                counter.fetch_add(1, Ordering::SeqCst);
                session.answer(*request_id, Answer::Deny).await;
            }
        }
    });
    (session, asked, seen)
}

fn session(confidence: f64) -> (Arc<AiSession>, Arc<AtomicUsize>, Arc<AtomicUsize>) {
    session_in(Mode::Auto, confidence)
}

#[tokio::test]
async fn a_sure_reviewer_lets_ordinary_changes_run() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.conf");
    let path = path.to_str().unwrap();
    let (session, asked, seen) = session(0.9);
    session.write_file(path, "port 80\n").await.unwrap();
    assert_eq!(std::fs::read_to_string(path).unwrap(), "port 80\n");
    assert_eq!(
        (asked.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)),
        (0, 1)
    );

    // Static rules do not block before review: dangerous operations reach the reviewer with
    // `risk: dangerous`, and when declined fall back to the user.
    assert!(session.run_command("rm -rf /", None, None).await.is_err());
    assert_eq!(
        (asked.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)),
        (1, 2)
    );
}

#[tokio::test]
async fn an_unsure_reviewer_leaves_it_to_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.conf");
    let (session, asked, seen) = session(0.5);
    assert!(
        session
            .write_file(path.to_str().unwrap(), "x")
            .await
            .is_err()
    );
    assert!(!path.exists());
    assert_eq!(
        (asked.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)),
        (1, 1)
    );
}

#[tokio::test]
async fn jev_is_asked_a_choice_and_its_confidence_is_kept() {
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/v1/systemone", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let (read, mut write) = stream.into_split();
        let mut reader = BufReader::new(read);
        let (mut length, mut auth) = (0usize, String::new());
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).await.unwrap();
            let line = line.trim_end().to_owned();
            if line.is_empty() {
                break;
            }
            let lower = line.to_ascii_lowercase();
            if let Some(value) = lower.strip_prefix("content-length:") {
                length = value.trim().parse().unwrap();
            }
            if lower.starts_with("authorization:") {
                auth = line["authorization:".len()..].trim().to_owned();
            }
        }
        let mut body = vec![0u8; length];
        reader.read_exact(&mut body).await.unwrap();
        let reply = r#"{"model":"jev-1.13.0","answers":{"decision":{"type":"choice","choice":"allow","confidence":0.91,"probabilities":{"allow":0.93,"ask":0.07}}},"usage":{"input_tokens":50,"output_tokens":0}}"#;
        write
            .write_all(format!("HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{reply}", reply.len()).as_bytes())
            .await
            .unwrap();
        (
            auth,
            serde_json::from_slice::<serde_json::Value>(&body).unwrap(),
        )
    });
    let reviewer = rove_ai::review::JevReviewer::new(&url, "jk").unwrap();
    let request = ReviewRequest {
        host: "web".into(),
        mode: "auto".into(),
        operation: "run the shell command: systemctl restart nginx".into(),
        reasons: vec!["unknown_program: systemctl".into()],
        history: Vec::new(),
    };
    let verdict = reviewer.review(&request).await.unwrap();
    assert!(verdict.allow);
    assert!((verdict.confidence.unwrap() - 0.91).abs() < 1e-9);
    let (auth, body) = server.await.unwrap();
    assert_eq!(auth, "Bearer jk");
    assert_eq!(body["model"], "jev-latest");
    assert_eq!(body["questions"]["decision"]["type"], "choice");
    assert!(
        body["state"]
            .as_str()
            .unwrap()
            .contains("systemctl restart nginx")
    );
}

#[tokio::test]
async fn the_review_mode_leaves_every_change_to_the_user() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.conf");
    let (session, asked, seen) = session_in(Mode::AskByRisk, 0.99);
    assert!(
        session
            .write_file(path.to_str().unwrap(), "x")
            .await
            .is_err()
    );
    assert_eq!(
        (asked.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)),
        (1, 0)
    );
}

#[tokio::test]
async fn unattended_runs_never_wait_and_note_what_they_refused() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.conf");
    let path = path.to_str().unwrap();
    // An unsure judge: the change is refused without asking, and noted.
    let (session, asked, seen) = session_in(Mode::Unattended, 0.5);
    assert!(session.write_file(path, "x").await.is_err());
    assert!(session.run_command("rm -rf /", None, None).await.is_err());
    assert_eq!(
        (asked.load(Ordering::SeqCst), seen.load(Ordering::SeqCst)),
        (0, 2)
    );
    let deferred = session.take_deferred();
    assert_eq!(deferred.len(), 2);
    assert!(deferred[1].contains("rm -rf /"));
    assert!(session.take_deferred().is_empty());
    // A sure judge lets the ordinary change run.
    let (session, asked, _) = session_in(Mode::Unattended, 0.95);
    session.write_file(path, "y").await.unwrap();
    assert_eq!(asked.load(Ordering::SeqCst), 0);
}

/// The note on each approval a session in `mode` asks (all denied), with or without a reviewer
/// of `confidence`.
async fn notes_of(
    mode: Mode,
    confidence: Option<f64>,
    run: impl AsyncFnOnce(&AiSession),
) -> Vec<Option<rove_ai::session::ReviewNote>> {
    let (events, mut received) = mpsc::unbounded_channel::<AiEvent>();
    let session = Arc::new(AiSession::new(
        Arc::new(LocalHost),
        SessionSettings {
            mode,
            ..SessionSettings::default()
        },
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    ));
    if let Some(confidence) = confidence {
        session.set_reviewer(Some((
            Arc::new(Agreeable {
                confidence,
                seen: Arc::new(AtomicUsize::new(0)),
            }),
            0.8,
        )));
    }
    let notes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = notes.clone();
    let denier = Arc::downgrade(&session);
    let listener = tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            if let (AiEvent::Approval { request_id, review, .. }, Some(session)) =
                (&event, denier.upgrade())
            {
                kept.lock().unwrap().push(review.clone());
                session.answer(*request_id, Answer::Deny).await;
            }
        }
    });
    run(&session).await;
    drop(session);
    let _ = listener.await;
    Arc::try_unwrap(notes).unwrap().into_inner().unwrap()
}

#[tokio::test]
async fn approvals_say_why_the_judge_did_not_decide() {
    use rove_ai::session::ReviewNote;
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("a.conf");
    let path = path.to_str().unwrap().to_owned();
    let write = |path: String| async move |session: &AiSession| {
        let _ = session.write_file(&path, "x").await;
    };
    assert_eq!(
        notes_of(Mode::Auto, Some(0.5), write(path.clone())).await,
        [Some(ReviewNote::Declined {
            reviewer: "test".into(),
            confidence: Some(0.5),
            low_confidence: true,
            reason: None,
        })]
    );
    assert_eq!(
        notes_of(Mode::Auto, None, write(path.clone())).await,
        [Some(ReviewNote::NoJudge)]
    );
    assert_eq!(
        notes_of(Mode::Auto, Some(0.9), async |session: &AiSession| {
            let _ = session.run_command("rm -rf /", None, None).await;
        })
        .await,
        [Some(ReviewNote::Declined {
            reviewer: "test".into(),
            confidence: Some(0.9),
            low_confidence: false,
            reason: None,
        })]
    );
    // The review mode leaves every change to the user: nothing to explain.
    assert_eq!(
        notes_of(Mode::AskByRisk, Some(0.9), write(path)).await,
        [None]
    );
}

#[tokio::test]
async fn model_reviewer_forwards_trusted_context_and_surfaces_denial_reason_without_fake_confidence() {
    use rove_ai::llm::{Client, Endpoint, Format};
    use rove_ai::review::ModelReviewer;
    use rove_ai::session::ReviewNote;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base_url = format!("http://{}/v1", listener.local_addr().unwrap());
    let server = tokio::spawn(async move {
        let replies = [
            r#"{"risk":"low","decision":"allow"}"#,
            r#"{"risk":"medium","decision":"deny","reason":"Needs explicit permission to restart nginx."}"#,
            "ask",
        ];
        let mut bodies = Vec::new();
        for reply_text in replies {
            let (stream, _) = listener.accept().await.unwrap();
            let (read, mut write) = stream.into_split();
            let mut reader = BufReader::new(read);
            let mut length = 0usize;
            loop {
                let mut line = String::new();
                reader.read_line(&mut line).await.unwrap();
                let line = line.trim_end().to_owned();
                if line.is_empty() {
                    break;
                }
                if let Some(value) = line.to_ascii_lowercase().strip_prefix("content-length:") {
                    length = value.trim().parse().unwrap();
                }
            }
            let mut body = vec![0u8; length];
            reader.read_exact(&mut body).await.unwrap();
            bodies.push(serde_json::from_slice::<serde_json::Value>(&body).unwrap());
            let sse = format!(
                "data: {}\n\ndata: [DONE]\n\n",
                serde_json::json!({
                    "choices": [{
                        "delta": { "content": reply_text },
                        "finish_reason": "stop"
                    }]
                })
            );
            write
                .write_all(
                    format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{sse}",
                        sse.len()
                    )
                    .as_bytes(),
                )
                .await
                .unwrap();
        }
        bodies
    });

    let client = Client::new(
        Endpoint {
            format: Format::Chat,
            base_url,
            model: "test-model".into(),
            max_tokens: None,
            effort: None,
        },
        "k",
        std::time::Duration::from_secs(5),
    )
    .unwrap();
    let (events, mut received) = mpsc::unbounded_channel::<AiEvent>();
    let session = Arc::new(AiSession::new(
        Arc::new(LocalHost),
        SessionSettings {
            mode: Mode::Auto,
            ..SessionSettings::default()
        },
        Arc::new(move |event| {
            let _ = events.send(event);
        }),
    ));
    session.set_reviewer(Some((Arc::new(ModelReviewer::new(client)), 0.85)));
    session.record_user_instruction("Inspect aria2 config without printing secrets");

    // 1. Read-only redacting inline script is allowed with no fake confidence score.
    let output = session
        .run_command("python3 - <<'PY'\nprint('redacted')\nPY", None, None)
        .await
        .unwrap();
    assert_eq!(output.exit_code, Some(0));

    let notes = Arc::new(std::sync::Mutex::new(Vec::new()));
    let kept = notes.clone();
    let denier = Arc::downgrade(&session);
    let responder = tokio::spawn(async move {
        while let Some(event) = received.recv().await {
            if let (AiEvent::Approval { request_id, review, .. }, Some(session)) =
                (&event, denier.upgrade())
            {
                kept.lock().unwrap().push(review.clone());
                session.answer(*request_id, Answer::Deny).await;
            }
        }
    });

    // 2. Denied call carries the reviewer's real reason and `confidence: None`, `low_confidence: false`.
    assert!(session.run_command("systemctl restart nginx", None, None).await.is_err());
    // 3. Out-of-protocol plain "ask" fails closed as ReviewNote::Failed (never fake 100%).
    assert!(session.run_command("systemctl reload nginx", None, None).await.is_err());

    drop(session);
    let _ = responder.await;
    let recorded = Arc::try_unwrap(notes).unwrap().into_inner().unwrap();
    assert_eq!(recorded.len(), 2);
    assert_eq!(
        recorded[0],
        Some(ReviewNote::Declined {
            reviewer: "model".into(),
            confidence: None,
            low_confidence: false,
            reason: Some("Needs explicit permission to restart nginx.".into()),
        })
    );
    assert!(matches!(
        recorded[1],
        Some(ReviewNote::Failed { ref reviewer, reason: Some(_) }) if reviewer == "model"
    ));

    let bodies = server.await.unwrap();
    let first_user = bodies[0]["messages"][1]["content"].as_str().unwrap();
    assert!(first_user.contains("Inspect aria2 config without printing secrets"));
    assert!(first_user.contains("\"role\": \"user-instruction\""));
    // Second review includes the first executed command as a `fact` (without stdout).
    let second_user = bodies[1]["messages"][1]["content"].as_str().unwrap();
    assert!(second_user.contains("\"kind\": \"tool-call\""));
    assert!(second_user.contains("\"role\": \"fact\""));
    assert!(!second_user.contains("stdout"));
}
