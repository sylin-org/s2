//! Mounted as Koi protected/tests.rs by test-koi-members.ps1, in a disposable
//! offline Linux container. Both endpoints use real Certmesh membership.
use super::*;
use crate::certmesh::{AdmitBatchRequest, FoundSpaceRequest, JoinSpaceRequest};
use crate::kernel::Kernel;
use crate::network::tls_front::{TlsFrontDoor, TlsRouteTable};
use crate::surfaces::https::{HttpsInfoResponse, IngressRouteRow, MeshRouteRow};
use koi_roster::RosterMode;

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2_auto_member_interop() {
    let addr: SocketAddr = "127.0.0.1:0".parse().unwrap();
    let garden = CertmeshNode::start(addr, "garden", Kernel::new(), None).unwrap();
    let desk = CertmeshNode::start(addr, "desk", Kernel::new(), None).unwrap();
    garden
        .found_space(FoundSpaceRequest {
            name: "Lab".into(),
            suffix: "lab.internal".into(),
            mode: RosterMode::Automatic,
            recovery_words: None,
            machine_name: None,
        })
        .unwrap();
    let joined = desk
        .join_and_knock(JoinSpaceRequest {
            join_string: garden.open_invite(vec![]).unwrap().join_string,
            machine_name: None,
            address_hint: None,
        })
        .await
        .unwrap();
    garden
        .admit_batch(AdmitBatchRequest {
            request_ids: vec![joined.request.request_id],
        })
        .unwrap();
    desk.sync_with_peer(garden.peer_addr()).await.unwrap();
    let fqdn = "s2.garden.lab.internal".to_string();
    let url = format!("https://{fqdn}");
    let (_target_tx, target_rx) = watch::channel(HttpsInfoResponse {
        active: true,
        routes: vec![IngressRouteRow {
            prefix: "s2".into(),
            fqdn: fqdn.clone(),
            url: url.clone(),
            upstream: "127.0.0.1:1".into(),
            source: "operator".into(),
            loopback_only: false,
            service_id: None,
            endpoint_id: None,
        }],
        ..Default::default()
    });
    let target = mesh::Router::new(garden.clone(), target_rx, "/run".into());
    let leaf = garden
        .issue_member_leaf("garden", std::slice::from_ref(&fqdn), 2)
        .unwrap();
    let front = TlsFrontDoor::bind_with_mesh(
        addr,
        &leaf.full_chain_pem,
        &leaf.key_pem,
        TlsRouteTable::new(),
        Some(target),
    )
    .await
    .unwrap();
    let (_viewer_tx, viewer_rx) = watch::channel(HttpsInfoResponse {
        active: true,
        mesh_routes: vec![MeshRouteRow {
            prefix: "s2".into(),
            machine: "garden".into(),
            address: "127.0.0.1".into(),
            fqdn,
            url,
            port: front.local_addr().port(),
            service_id: None,
            endpoint_id: None,
        }],
        ..Default::default()
    });
    let caller = mesh::Router::new(desk.clone(), viewer_rx, "/run".into());
    let _ipc = caller.listen().unwrap();
    let ok = std::process::Command::new("python3")
        .arg("/member.py")
        .arg(&garden.local_key_id().0)
        .arg(&desk.local_key_id().0)
        .status()
        .unwrap();
    assert!(ok.success());
    drop(front);
    desk.shutdown().await;
    garden.shutdown().await;
}
