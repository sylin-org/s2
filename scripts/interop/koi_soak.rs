//! Linux-only disposable Certmesh harness. Build as a Koi example, outside
//! the installed service. Commands and replies travel over private SSH pipes.
use koi::certmesh::{AdmitBatchRequest, CertmeshNode, FoundSpaceRequest, JoinSpaceRequest};
use koi::kernel::Kernel;
use koi::surfaces::{https::HttpsPondHandle, protected::ProtectedRoute};
use koi_roster::RosterMode;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    io::{self, Write},
    net::{IpAddr, SocketAddr, TcpListener},
    path::Path,
    time::Duration,
};

fn input() -> Value {
    let mut line = String::new();
    assert!(io::stdin().read_line(&mut line).unwrap() > 0);
    serde_json::from_str(&line).expect("invalid command")
}
fn output(v: Value) {
    println!("{v}");
    io::stdout().flush().unwrap();
}
fn save(path: &Path, data: Value) {
    std::fs::write(path, serde_json::to_vec(&data).unwrap()).unwrap();
}

#[tokio::main(worker_threads = 2)]
async fn main() {
    let init = input();
    let name = init["name"].as_str().unwrap();
    let ip: IpAddr = init["ip"].as_str().unwrap().parse().unwrap();
    let desk = name == "desk";
    let bind = if desk {
        SocketAddr::new(ip, 0)
    } else {
        "127.0.0.1:0".parse().unwrap()
    };
    let node = CertmeshNode::start(bind, name, Kernel::new(), None).unwrap();
    if desk {
        node.found_space(FoundSpaceRequest {
            name: "Soak".into(),
            suffix: "soak.internal".into(),
            mode: RosterMode::Automatic,
            recovery_words: None,
            machine_name: None,
        })
        .unwrap();
        output(
            json!({"invite":node.open_invite(vec![]).unwrap().join_string,"peer":node.peer_addr()}),
        );
        let joins = input();
        let ids = joins
            .as_array()
            .unwrap()
            .iter()
            .map(|row| row["id"].as_str().unwrap().to_owned())
            .collect();
        assert_eq!(
            node.admit_batch(AdmitBatchRequest { request_ids: ids })
                .unwrap()
                .admitted,
            2
        );
        output(json!(true));
        let remotes = input();
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let listen = listener.local_addr().unwrap();
        let mut entries = vec![];
        let mut clients = vec![];
        for (i, peer) in joins.as_array().unwrap().iter().enumerate() {
            let target = peer["name"].as_str().unwrap();
            let token = koi_roster::crypto::hex_encode(&rand::random::<[u8; 32]>());
            let digest = koi_roster::crypto::hex_encode(&Sha256::digest(token.as_bytes()));
            let path = std::env::current_dir()
                .unwrap()
                .join(format!("viewer-{i}.json"));
            save(
                &path,
                json!({"version":1,"prefix":"s2","listen":listen,"endpoint":{"role":"viewer",
                "target":target,"target_id":peer["pin"],"address":remotes[i],"access_sha256":digest}}),
            );
            entries.push((target.to_owned(), path));
            clients.push(json!({"name":target,"token":token,"host":format!("s2.{target}.via.desk.soak.internal")}));
        }
        drop(listener);
        let hp = HttpsPondHandle::new();
        hp.enable_protected_viewers(entries, node.clone()).unwrap();
        for _ in 0..150 {
            if hp
                .protected_viewers()
                .iter()
                .filter(|x| x.route.state == "listening")
                .count()
                == 2
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(
            hp.protected_viewers()
                .iter()
                .all(|x| x.route.state == "listening")
        );
        save(
            Path::new("clients.json"),
            json!({"clients":clients,"port":listen.port(),"ca":node.web_root_pem().unwrap()}),
        );
        output(json!({"pid":std::process::id(),"port":listen.port()}));
        let _ = input();
        hp.shutdown().await;
    } else {
        let joined = node
            .join_and_knock(JoinSpaceRequest {
                join_string: init["invite"].as_str().unwrap().into(),
                machine_name: None,
                address_hint: None,
            })
            .await
            .unwrap();
        output(json!({"id":joined.request.request_id,"pin":node.local_key_id().0,"name":name}));
        let _ = input();
        node.sync_with_peer(init["peer"].as_str().unwrap().parse().unwrap())
            .await
            .unwrap();
        let tmp = TcpListener::bind(SocketAddr::new(ip, 0)).unwrap();
        let listen = tmp.local_addr().unwrap();
        let file = std::env::current_dir().unwrap().join("target.json");
        save(
            &file,
            json!({"version":1,"prefix":"s2","listen":listen,"endpoint":{
            "role":"target","socket":init["socket"],"consumer_uid":init["uid"],"local_uid":(name=="frames").then_some(0)}}),
        );
        drop(tmp);
        let route = ProtectedRoute::start(file, node.clone()).unwrap();
        for _ in 0..150 {
            if route.status().state == "active" {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(route.status().state, "active");
        output(json!({"pid":std::process::id(),"addr":listen}));
        let _ = input();
        drop(route);
    }
    node.shutdown().await;
}
