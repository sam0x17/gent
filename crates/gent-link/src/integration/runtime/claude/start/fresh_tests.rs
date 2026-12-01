use super::{super::fresh, test_support::Running, *};
use crate::integration::scheduled_spawn::Launch;
use sha2::{Digest, Sha256};

#[tokio::test]
async fn fresh_chat_requires_verified_binding_and_new_native_launch_receipt() -> Result<()> {
    let r = Running::new().await;
    let home = &r.fixture.home;
    let cfg = config::load(home)?;
    let bound = binding(home, &r.session).await?;
    let tag = gent_daemon::store::wake_binding_tag(&format!(
        "{:x}",
        Sha256::digest(bound.credential.as_bytes())
    ));
    let child = uuid::Uuid::new_v4().to_string();
    let first = r.row(Some(23));
    let mut second = first.clone();
    second["sessionId"] = json!(child);
    second["id"] = json!(&child[..8]);
    let script = format!(
        r#"if [ "$1" = agents ]; then cat "$0.reply"; exit; fi
[ "$#" = 5 ] && [ "$1" = --bg ] && [ "$2" = --inherit-permission-mode ] && [ "$3" = default ] && [ "$4" = -- ] || exit 1
printf '%s' "$5" > "$0.prompt"
pwd > "$0.cwd"
cp "$0.after" "$0.reply"
printf 'backgrounded · {}\n'
"#,
        &child[..8]
    );
    r.fixture.script(&script);
    std::fs::write(
        format!("{}.after", r.fixture.binary.display()),
        json!([&first, &second]).to_string(),
    )?;
    assert!(
        fresh::prepare(home, &cfg, &r.fixture.binary, &r.agent, "wrong-tag")
            .await
            .is_err()
    );
    assert!(
        fresh::prepare(
            home,
            &cfg,
            &r.fixture.binary,
            &uuid::Uuid::new_v4().to_string(),
            &tag
        )
        .await
        .is_err()
    );
    let chat = fresh::prepare(home, &cfg, &r.fixture.binary, &r.agent, &tag)
        .await
        .map_err(anyhow::Error::msg)?;
    let prompt = "--dangerously-skip-permissions\n$(false)\nactual literal prompt";
    let project = r.fixture.directory.join("projects/fixture");
    config::private_dir(&project)?;
    config::write_private(&project.join(format!("{child}.jsonl")), format!("{}\n",json!({"type":"user","sessionId":child,"cwd":r.fixture.directory,"isSidechain":false,"parentUuid":null,"turnPosition":{"promptIndex":1},"message":{"role":"user","content":prompt}})).as_bytes())?;
    assert!(matches!(chat.launch(prompt).await?, Launch::Started(id) if id==child));
    assert_eq!(
        std::fs::read_to_string(format!("{}.prompt", r.fixture.binary.display()))?,
        prompt
    );
    assert_eq!(
        std::fs::read_to_string(format!("{}.cwd", r.fixture.binary.display()))?.trim(),
        r.fixture.directory.to_str().unwrap()
    );
    // A replayed receipt for a pre-existing session cannot prove new work.
    let chat = fresh::prepare(home, &cfg, &r.fixture.binary, &r.agent, &tag)
        .await
        .map_err(anyhow::Error::msg)?;
    assert!(chat.launch(prompt).await.is_err());
    // The same short handle may refer to two newly observed full UUIDs.
    r.inventory(first.clone(), "reply");
    let chat = fresh::prepare(home, &cfg, &r.fixture.binary, &r.agent, &tag)
        .await
        .map_err(anyhow::Error::msg)?;
    let mut collision = second.clone();
    let mut bytes = *uuid::Uuid::new_v4().as_bytes();
    bytes[..4].copy_from_slice(&uuid::Uuid::parse_str(&child)?.as_bytes()[..4]);
    collision["sessionId"] = json!(uuid::Uuid::from_bytes(bytes));
    std::fs::write(
        format!("{}.after", r.fixture.binary.display()),
        json!([first, second, collision]).to_string(),
    )?;
    assert!(chat.launch(prompt).await.is_err());
    Ok(())
}
