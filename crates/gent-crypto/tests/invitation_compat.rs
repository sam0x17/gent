//! scripts/test_invitation_compat.sh exchanges these fixtures with the pinned Stable build.
#![cfg(feature = "invitation")]

use anyhow::{Result, ensure};
use gent_crypto::{
    NodeIdentity, OwnerKey, TrustAnchor, VerifiedState,
    invitation::{Invitation, Options, OwnerInvitation, Purpose, ServiceBinding},
    pairing::Code,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::{env, fs};

const NOW: u64 = 1_800_000_000;
const ACCOUNT: &str = "47cd630b-abab-4a7a-a5e2-f7a52ec7111d";
const CLUSTER: &str = "test cluster";
const NODE: &str = "laptop";

#[derive(Serialize, Deserialize)]
struct Fixture {
    anchor: TrustAnchor,
    generation: u64,
    code: String,
    capsule: String,
}

fn issue(owner: &OwnerKey, issuer: &NodeIdentity, state: &VerifiedState) -> Result<Fixture> {
    let options = Options {
        service: ServiceBinding {
            account_id: ACCOUNT.into(),
            account_origin: "https://accounts.example.test".into(),
            relay_origin: "https://relay.example.test".into(),
        },
        purpose: Purpose::NamedNode {
            name: NODE.into(),
            inviter: issuer.id().into(),
            continuation: None,
        },
        can_configure: true,
        replaces: None,
    };
    let issued = OwnerInvitation::issue(owner, state, issuer, options, NOW)?;
    let code = Code::named(CLUSTER, NODE)?;
    Ok(Fixture {
        anchor: state.anchor().clone(),
        generation: state.state().suspension_generation,
        code: code.expose().to_string(),
        capsule: code.seal(
            ACCOUNT,
            &state.anchor().cluster_id,
            NOW,
            true,
            &issued.invitation().encode()?,
        )?,
    })
}

fn generate() -> Result<[Fixture; 2]> {
    let owner = OwnerKey::generate()?;
    let issuer = NodeIdentity::generate()?;
    let mut state = owner.create_cluster(CLUSTER, &issuer, "owner", NOW)?;
    let zero = issue(&owner, &issuer, &state)?;
    let other = NodeIdentity::generate()?;
    let request = other.request_enrollment(state.anchor(), state.checkpoint(), "other", NOW)?;
    let enrolled = state.enroll(&owner, &request, request.fingerprint()?, NOW)?;
    state.apply_chain(&[enrolled], NOW)?;
    let suspended = state.set_node_suspended(&owner, other.id(), true, NOW)?;
    state.apply_chain(&[suspended], NOW)?;
    Ok([zero, issue(&owner, &issuer, &state)?])
}

fn verify([zero, suspended]: &[Fixture; 2]) -> Result<()> {
    ensure!(
        zero.generation == 0 && suspended.generation > 0,
        "expected both suspension cases"
    );
    for case in [zero, suspended] {
        let code = Code::parse(&case.code)?;
        assert_eq!(code.names(), Some((CLUSTER, NODE)));
        let bytes = code.open(ACCOUNT, &case.anchor.cluster_id, NOW, true, &case.capsule)?;
        let invite = Invitation::decode(&bytes)?;
        let signed = invite.offer();
        signed.verify(&case.anchor, NOW)?;
        assert_eq!(signed.offer.suspension_generation, case.generation);
        assert!(matches!(&signed.offer.purpose, Purpose::NamedNode { name, .. } if name == NODE));
        assert!(
            invite.encode()?.as_slice() == bytes.as_slice(),
            "reader changed the invitation bytes"
        );

        // Mutate a separate copy after verifying the untouched writer output.
        let mut altered: Value = serde_json::from_slice(&bytes)?;
        assert!(serde_jcs::to_vec(&altered)? == *bytes);
        if case.generation > 0 {
            let offer = altered["offer"]["offer"].as_object_mut().unwrap();
            assert_eq!(
                offer.remove("suspension_generation"),
                Some(json!(case.generation))
            );
            assert!(Invitation::decode(&serde_jcs::to_vec(&altered)?).is_err());
        }
        altered["offer"]["offer"]["suspension_generation"] = json!(case.generation + 1);
        assert!(Invitation::decode(&serde_jcs::to_vec(&altered)?).is_err());
    }
    Ok(())
}

#[test]
fn named_invitation_wire_compatibility() -> Result<()> {
    let generated = generate()?;
    verify(&generated)?;
    if let Some(path) = env::var_os("GENT_TEST_INVITATION_EXPORT") {
        serde_json::to_writer(fs::File::create_new(path)?, &generated)?;
    }
    if let Some(path) = env::var_os("GENT_TEST_INVITATION_IMPORT") {
        verify(&serde_json::from_slice(&fs::read(path)?)?)?;
    }
    Ok(())
}
