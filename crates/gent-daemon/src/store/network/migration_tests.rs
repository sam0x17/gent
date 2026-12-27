use super::*;

fn op(action: Migration) -> OwnerOp {
    OwnerOp::Migrate {
        action: Box::new(action),
    }
}

#[tokio::test]
async fn migration_preserves_chat_board_and_one_schedule_and_fences_source() -> Result<()> {
    let mut p = Pair::new().await;
    let agent = p.agents[0].clone();
    let destination = p.stores[1].identity.node.id().to_owned();
    p.agent(
        0,
        AgentOp::DashboardPublish {
            expected_revision: 0,
            title: "Status".into(),
            file_id: None,
            html: Some("<p>Progress</p>".into()),
            actions: None,
        },
    )?;
    let job = p.agent(
        0,
        AgentOp::WakeSchedule {
            name: "refresh".into(),
            prompt: "Update status".into(),
            schedule: Default::default(),
            action: Default::default(),
        },
    )?;
    let snapshot = p.owner(
        0,
        op(Migration::Inspect {
            agent: agent.clone(),
            generation: 1,
        }),
    )?;
    let check = p.owner(
        1,
        op(Migration::Check {
            snapshot: snapshot["snapshot"].clone(),
        }),
    )?;
    assert_eq!(check["digest"], snapshot["digest"]);
    let mut invalid = snapshot["snapshot"].clone();
    invalid["jobs"][0]["name"] = json!("");
    assert!(
        p.owner(1, op(Migration::Check { snapshot: invalid }))
            .is_err()
    );
    assert!(
        !p.stores[1]
            .db
            .prepare("SELECT 1 FROM wake_jobs WHERE agent=?1")?
            .exists([&agent])?
    );
    assert_ne!(
        p.owner(
            1,
            OwnerOp::Agent {
                agent_id: agent.clone()
            }
        )?["node_id"],
        destination
    );
    let transfer = Uuid::new_v4();
    let release = p.owner(
        0,
        op(Migration::Release {
            agent: agent.clone(),
            destination: destination.clone(),
            transfer,
            digest: snapshot["digest"].as_str().unwrap().into(),
        }),
    )?;
    p.reopen(0);
    assert_eq!(
        p.owner(
            0,
            op(Migration::Recover {
                agent: agent.clone(),
                transfer: None
            })
        )?,
        release
    );
    assert_eq!(
        p.owner(
            0,
            op(Migration::Recover {
                agent: agent.clone(),
                transfer: Some(transfer)
            })
        )?,
        release
    );
    assert!(
        p.agent(
            0,
            AgentOp::Register {
                name: "duplicate".into(),
                provider: "test".into()
            }
        )
        .is_err()
    );
    let key = config::secret();
    let activate = |release| {
        op(Migration::Activate {
            release,
            credential_hash: hash(&key),
        })
    };
    let mut forged = release.clone();
    forged["step"]["generation"] = json!(900);
    assert!(p.owner(1, activate(forged)).is_err());
    let mut edited = release.clone();
    edited["snapshot"]["jobs"][0]["prompt"] = json!("changed");
    assert!(p.owner(1, activate(edited)).is_err());
    let done = p.owner(1, activate(release.clone()))?;
    assert_eq!(done, p.owner(1, activate(release))?);
    p.reopen(1);
    p.pump();
    let mut call = |action| {
        p.stores[1].execute(Request::Agent {
            credential: key.clone(),
            action,
        })
    };
    let identity = call(AgentOp::Identity)?;
    assert_eq!(identity["agent"]["id"], agent);
    assert_eq!(identity["registration_generation"], 2);
    assert_eq!(call(AgentOp::WakeSchedules)?["jobs"], json!([job]));
    assert_eq!(call(AgentOp::DashboardGet)?["revision"], 1);
    for i in 0..2 {
        assert_eq!(
            p.owner(
                i,
                OwnerOp::Agent {
                    agent_id: agent.clone()
                }
            )?["node_id"],
            destination
        );
        assert_eq!(
            p.stores[i].db.query_row(
                "SELECT count(*) FROM wake_jobs WHERE agent=?1",
                [&agent],
                |r| r.get::<_, usize>(0)
            )?,
            i
        );
    }
    p.owner(0, op(Migration::Finish { transfer }))?;
    assert!(
        p.owner(
            0,
            op(Migration::Recover {
                agent: agent.clone(),
                transfer: Some(transfer)
            })
        )
        .is_err()
    );

    // The moved sender must still be able to reach chats on its former host.
    let receiver = config::secret();
    let recipient = p.stores[0].execute(Request::Agent {
        credential: receiver.clone(),
        action: AgentOp::Register {
            name: "receiver".into(),
            provider: "test".into(),
        },
    })?["agent"]["id"]
        .as_str()
        .unwrap()
        .to_owned();
    p.agents[1] = recipient.clone();
    p.policy(true);
    p.pump();
    directory_push_tests::negotiate(&mut p);
    let send = |p: &mut Pair| {
        p.stores[1].execute(Request::Agent {
            credential: key.clone(),
            action: AgentOp::Send {
                file_ids: vec![],
                recipient: recipient.clone(),
                request_id: Uuid::now_v7().to_string(),
                text: "after the move".into(),
                files: vec![],
            },
        })
    };
    p.stores[1]
        .db
        .execute("UPDATE wire_peers SET version=27", [])?;
    assert!(send(&mut p).is_err());
    p.stores[1].db.execute(
        "UPDATE wire_peers SET version=?1",
        [messages::wire::CHAT_MOVE_CAPABILITY],
    )?;
    let sent = send(&mut p)?;
    p.pump();
    let inbox = p.stores[0].execute(Request::Agent {
        credential: receiver,
        action: AgentOp::Inbox,
    })?;
    assert_eq!(inbox[0]["id"], sent["message_id"]);
    assert_eq!(inbox[0]["sender"], agent);
    Ok(())
}

#[tokio::test]
async fn migration_conflicts_and_stale_generation_do_not_release_source() -> Result<()> {
    let mut p = Pair::new().await;
    let agent = p.agents[0].clone();
    let snapshot = p.owner(
        0,
        op(Migration::Inspect {
            agent: agent.clone(),
            generation: 1,
        }),
    )?;
    p.owner(
        1,
        OwnerOp::RenameAgent {
            agent_id: p.agents[1].clone(),
            name: "Agent-0".into(),
            expected_generation: 1,
        },
    )?;
    assert!(
        p.owner(
            1,
            op(Migration::Check {
                snapshot: snapshot["snapshot"].clone()
            })
        )
        .is_err()
    );
    p.owner(
        0,
        OwnerOp::RenameAgent {
            agent_id: agent.clone(),
            name: "new".into(),
            expected_generation: 1,
        },
    )?;
    assert!(
        p.owner(
            0,
            op(Migration::Release {
                agent: agent.clone(),
                destination: p.stores[1].identity.node.id().to_owned(),
                transfer: Uuid::new_v4(),
                digest: snapshot["digest"].as_str().unwrap().into()
            })
        )
        .is_err()
    );
    assert_eq!(p.agent(0, AgentOp::Identity)?["agent"]["id"], agent);
    Ok(())
}
