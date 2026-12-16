use super::*;
use gent_protocol::Response;
use serde_json::json;
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::UnixListener,
};

async fn answer(listener: &UnixListener, op: &str, response: Option<Response>) {
    let (stream, _) = listener.accept().await.unwrap();
    let mut stream = BufReader::new(stream);
    let mut frame = String::new();
    stream.read_line(&mut frame).await.unwrap();
    let frame: Value = serde_json::from_str(&frame).unwrap();
    assert_eq!(frame["action"]["op"], op);
    if let Some(response) = response {
        let mut bytes = serde_json::to_vec(&response).unwrap();
        bytes.push(b'\n');
        stream.get_mut().write_all(&bytes).await.unwrap();
    }
}

#[tokio::test]
async fn direct_file_checkins_inbox_keeps_message_array_and_retries_only_unsupported_calls() {
    let fixture = tempfile::tempdir().unwrap();
    let reader = || inbox(fixture.path(), "native-fixture".into(), None);
    let listener = UnixListener::bind(fixture.path().join("daemon.sock")).unwrap();
    let messages = json!([{"id":"notice","text":"same text"},{"id":"ordinary","text":"same text"}]);
    let current = json!({"messages":messages,"file_checkin_ids":["notice"]});
    let (page, ()) = tokio::join!(
        reader(),
        answer(&listener, "inbox_with_hints", Some(Response::Ok(current)))
    );
    let page = page.unwrap();
    assert_eq!(page.messages, messages);
    let hints =
        serde_json::to_string(&reminders("inbox", &page.messages, &page.file_checkin_ids)).unwrap();
    assert!(hints.contains("call gent_reply with message_id ordinary"));
    assert!(!hints.contains("message_id notice"));

    let (legacy, ()) = tokio::join!(reader(), async {
        answer(
            &listener,
            "inbox_with_hints",
            Some(Response::Error("invalid request".into())),
        )
        .await;
        answer(&listener, "inbox", Some(Response::Ok(messages.clone()))).await;
    });
    assert_eq!(legacy.as_ref().unwrap().messages, messages);
    assert!(legacy.unwrap().file_checkin_ids.is_empty());

    let id = json!(uuid::Uuid::new_v4());
    let (scoped, ()) = tokio::join!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            inbox(fixture.path(), "native-fixture".into(), Some(&id))
        ),
        answer(
            &listener,
            "inbox_message_with_hints",
            Some(Response::Error("invalid request".into()))
        )
    );
    assert!(
        scoped
            .expect("scoped inbox fell back to a full inbox read")
            .is_err()
    );

    // A failed response may follow an actual read. Repeating it could mark
    // newly arrived notices observed before the adapter displayed anything.
    let (lost, ()) = tokio::join!(
        tokio::time::timeout(std::time::Duration::from_secs(2), reader()),
        answer(&listener, "inbox_with_hints", None)
    );
    assert!(
        lost.expect("adapter repeated ambiguous inbox read")
            .is_err()
    );
}

#[tokio::test]
async fn attachments_retry_only_an_explicit_wait_for_content() {
    let fixture = tempfile::tempdir().unwrap();
    let listener = UnixListener::bind(fixture.path().join("daemon.sock")).unwrap();
    let id = uuid::Uuid::new_v4().to_string();
    let read = AgentOp::FileRead {
        file_id: id.clone(),
        chunk_index: 0,
    };
    let export = AgentOp::FileExport {
        file_id: id.clone(),
    };
    let retrieve = |action| file(fixture.path(), "native-fixture".into(), action, None);
    for (op, action, message) in [
        ("file_read", read.clone(), "file object incomplete"),
        (
            "file_view",
            AgentOp::FileView {
                file_id: id.clone(),
            },
            "file object incomplete",
        ),
        ("file_export", export.clone(), "file is not ready"),
    ] {
        let (result, ()) = tokio::join!(retrieve(action), async {
            answer(&listener, op, Some(Response::Error(message.into()))).await;
            answer(&listener, op, Some(Response::Ok(json!({"file":{"id":id}})))).await;
        });
        assert_eq!(result.unwrap()["file"]["id"], id);
    }
    for (op, action, error) in [
        (
            "file_read",
            read,
            Some(Response::Error("file unavailable".into())),
        ),
        (
            "file_export",
            export.clone(),
            Some(Response::Error("file object incomplete".into())),
        ),
        ("file_export", export, None),
    ] {
        let (result, ()) = tokio::join!(
            tokio::time::timeout(std::time::Duration::from_secs(2), retrieve(action)),
            answer(&listener, op, error),
        );
        assert!(
            result
                .expect("repeated an unauthorized or uncertain operation")
                .is_err()
        );
    }
}
