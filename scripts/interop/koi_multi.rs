// Integration harness mounted as Koi's protected/tests.rs in a disposable Linux container.
// See docs/epics/multi-target-viewers.md. No LAN access or real desktop adapters.
use super::*;
use crate::certmesh::{
    AdmitBatchRequest, FoundSpaceRequest, JoinSpaceRequest, RemoveMemberRequest,
};
use crate::kernel::{Kernel, grant::CallerContext};
use crate::platform::install::sha256_hex;
use crate::surfaces::{
    http::{HttpProviders, bind_and_serve_with_providers},
    https::HttpsPondHandle,
};
use koi_roster::RosterMode;
use serde_json::{Value, json};
use std::os::{linux::net::SocketAddrExt, unix::fs::PermissionsExt};
use std::process::{Command, Stdio};

fn addr() -> SocketAddr {
    "127.0.0.1:0".parse().unwrap()
}
async fn join(root: &CertmeshNode, peer: &CertmeshNode) {
    let invite = root.open_invite(vec![]).unwrap();
    let joined = peer
        .join_and_knock(JoinSpaceRequest {
            join_string: invite.join_string,
            machine_name: None,
            address_hint: None,
        })
        .await
        .unwrap();
    root.admit_batch(AdmitBatchRequest {
        request_ids: vec![joined.request.request_id],
    })
    .unwrap();
}
async fn wait_until(condition: impl Fn() -> bool) {
    timeout(Duration::from_secs(8), async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(25)).await;
        }
    })
    .await
    .expect("ready deadline");
}
fn save(path: &Path, object: &Value) {
    std::fs::write(path, serde_json::to_vec(object).unwrap()).unwrap();
}
fn response(out: std::process::Output, tokens: &[String]) -> Value {
    let data = String::from_utf8(out.stdout).unwrap();
    let err = String::from_utf8(out.stderr).unwrap();
    assert!(
        tokens
            .iter()
            .all(|token| !data.contains(token) && !err.contains(token))
    );
    assert!(out.status.success(), "CLI execution failed");
    let r: Value = serde_json::from_str(&data).unwrap();
    assert_eq!(r["kind"], "fleet_result");
    for f in r["failures"].as_array().unwrap() {
        println!("{} {}", f["host"], f["kind"]);
    }
    r
}
fn check_metrics(r: &Value, expected: &[(&str, f64)], failed: &[&str]) {
    let results = r["results"].as_array().unwrap();
    assert_eq!(results.len(), expected.len());
    for &(name, value) in expected {
        let row = &results.iter().find(|v| v["host"] == name).unwrap()["response"]["rows"][0];
        assert_eq!(row["id"], "cpu.total");
        assert_eq!(row["current_value"], value);
    }
    let failures = r["failures"].as_array().unwrap();
    assert_eq!(failures.len(), failed.len());
    for &name in failed {
        assert!(failures.iter().any(|f| f["host"] == name));
    }
    assert_eq!(
        r["queried_hosts"].as_array().unwrap().len(),
        expected.len() + failed.len()
    );
    assert_eq!(r["skipped_hosts"], json!([]));
}
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn s2_multi_viewer_interop() {
    let tmp = tempfile::tempdir_in("/tmp").unwrap();
    let dir = tmp.path();
    let k = Kernel::new();
    let desk = CertmeshNode::start(addr(), "desk", k.clone(), None).unwrap();
    let nodes = [
        CertmeshNode::start(addr(), "node-zero", Kernel::new(), None).unwrap(),
        CertmeshNode::start(addr(), "node-one", Kernel::new(), None).unwrap(),
    ];
    nodes[0]
        .found_space(FoundSpaceRequest {
            name: "Lab".into(),
            suffix: "lab.internal".into(),
            mode: RosterMode::Automatic,
            recovery_words: None,
            machine_name: None,
        })
        .unwrap();
    join(&nodes[0], &nodes[1]).await;
    join(&nodes[0], &desk).await;
    // These roster members have no active consumer. Any connection to their
    // shared address means a dormant viewer dialed without an authorized query.
    let dormant = TcpListener::bind(addr()).await.unwrap();
    let remote = dormant.local_addr().unwrap();
    let shared = TcpListener::bind(addr()).await.unwrap();
    let local = shared.local_addr().unwrap();
    let invite = nodes[0].open_invite(vec![]).unwrap().join_string;
    let mut request_ids = Vec::new();
    let mut extra = Vec::new();
    let mut entries = Vec::new();
    // Put more than a default page of members in the roster.
    for index in 0..65 {
        let name = format!("idle-{index:02}");
        let peer = CertmeshNode::start(addr(), &name, Kernel::new(), None).unwrap();
        let join = peer
            .join_and_knock(JoinSpaceRequest {
                join_string: invite.clone(),
                machine_name: None,
                address_hint: None,
            })
            .await
            .unwrap();
        request_ids.push(join.request.request_id);
        let pin = peer.local_key_id().0;
        let viewer = dir.join(format!("viewer-{name}.json"));
        let token = hex_encode(&rand::random::<[u8; 32]>());
        save(
            &viewer,
            &json!({"version":1,"prefix":"s2","listen":local,"endpoint":{
                "role":"viewer","target":name,"target_id":pin,"address":remote,"access_sha256":sha256_hex(token.as_bytes())
            }}),
        );
        extra.push(json!({"viewer_id":name,"target":name,"target_id":pin,
            "browser_url":format!("https://s2.{name}.via.desk.lab.internal:{}/",local.port()),
            "token_file":dir.join(format!("missing-{name}"))}));
        entries.push((name, viewer));
        peer.shutdown().await;
    }
    nodes[0]
        .admit_batch(AdmitBatchRequest { request_ids })
        .unwrap();
    for peer in [&nodes[1], &desk] {
        peer.sync_with_peer(nodes[0].peer_addr()).await.unwrap();
        peer.space_summary().unwrap();
    }
    let mut targets = Vec::new();
    let mut apps = Vec::new();
    let mut tokens = Vec::new();
    let mut bindings = Vec::new();
    for (index, (name, id)) in [("node-zero", "violet"), ("node-one", "amber")]
        .into_iter()
        .enumerate()
    {
        let uid = 1234 + index;
        let home = format!("/run/s2-{index}");
        let socket = format!("{home}/consumer.sock");
        let fqdn = format!("s2.protected.{name}.lab.internal");
        let mut app = Command::new("setpriv");
        app.args([
            &format!("--reuid={uid}"),
            &format!("--regid={uid}"),
            "--clear-groups",
            "/fixture",
            &socket,
            &fqdn,
            "0",
        ])
        .env("HOME", &home);
        if index == 1 {
            app.arg("--second").stdout(Stdio::piped());
        }
        apps.push(app.spawn().unwrap());
        wait_until(|| Path::new(&socket).exists()).await;
        let target_path = dir.join(format!("target-{id}.json"));
        let viewer_path = dir.join(format!("viewer-{id}.json"));
        let cred = dir.join(format!("token-{id}"));
        let a = TcpListener::bind(addr()).await.unwrap();
        let remote = a.local_addr().unwrap();
        let token = hex_encode(&rand::random::<[u8; 32]>());
        let pin = nodes[index].local_key_id().0;
        save(
            &target_path,
            &json!({"version":1,"prefix":"s2","listen":remote,"endpoint":{"role":"target","socket":socket,"consumer_uid":uid,"local_uid":(index==0).then_some(0)}}),
        );
        save(
            &viewer_path,
            &json!({"version":1,"prefix":"s2","listen":local,"endpoint":{"role":"viewer","target":name,"target_id":pin,"address":remote,"access_sha256":sha256_hex(token.as_bytes())}}),
        );
        std::fs::write(&cred, &token).unwrap();
        std::fs::set_permissions(&cred, std::fs::Permissions::from_mode(0o600)).unwrap();
        tokens.push(token);
        bindings.push(json!({"viewer_id":id,"target":name,"target_id":pin,"browser_url":format!("https://s2.{name}.via.desk.lab.internal:{}/",local.port()),"token_file":cred}));
        drop(a);
        let route = ProtectedRoute::start(target_path, nodes[index].clone()).unwrap();
        wait_until(|| route.status().state == "active").await;
        targets.push(route);
        entries.push((id.to_string(), viewer_path));
    }
    drop(shared);
    let hp = HttpsPondHandle::new();
    hp.enable_protected_viewers(entries, desk.clone()).unwrap();
    hp.arm(
        None,
        None,
        desk.clone(),
        crate::network::dns::DnsZone::new("lab.internal", k.clone()),
        k.clone(),
    );
    let control = bind_and_serve_with_providers(
        addr(),
        k.clone(),
        HttpProviders {
            certmesh_node: Some(desk.clone()),
            https_pond: Some(hp.clone()),
            ..Default::default()
        },
        CallerContext::local_operator(),
    )
    .await
    .unwrap();
    wait_until(|| {
        hp.protected_viewers()
            .iter()
            .filter(|v| v.route.state == "listening")
            .count()
            == 2 + extra.len()
            && hp.info().machine_name.is_some()
    })
    .await;
    let config = dir.join("bindings.json");
    save(&config, &json!({"version":1,"viewers":bindings}));
    let query = |args: &[&str]| {
        let mut cmd = Command::new("/outbound");
        cmd.env("S2_KOI_URL", format!("http://{}", control.addr))
            .env("S2_KOI_VIEWERS_FILE", &config)
            .env("S2_MDNS_TIMEOUT_MS", "0")
            .args(args)
            .arg("--json");
        cmd
    };
    let metrics = ["lan/all", "metrics", "select", "id,current_value"];
    let both = [("node-zero", 14.0), ("node-one", 27.0)];
    let ask = |args: &[&str]| response(query(args).output().unwrap(), &tokens);
    let mut all = extra.clone();
    all.extend(bindings.clone());
    save(&config, &json!({"version":1,"viewers":all}));
    check_metrics(&ask(&["lan/node-one", "metrics"]), &both[1..], &[]);
    let failed: Vec<_> = extra
        .iter()
        .map(|v| v["target"].as_str().unwrap())
        .collect();
    let mixed = ask(&metrics);
    check_metrics(&mixed, &both, &failed);
    assert!(
        mixed["failures"]
            .as_array()
            .unwrap()
            .iter()
            .all(|f| f["error"].as_str().unwrap().contains("TOKEN_FILE"))
    );
    assert!(
        timeout(Duration::from_millis(100), dormant.accept())
            .await
            .is_err()
    );
    println!(
        "67 viewers on one listener, two live results, 65 isolated missing credentials, zero idle dials"
    );
    save(&config, &json!({"version":1,"viewers":bindings}));
    check_metrics(&ask(&metrics), &both, &[]);
    let absent = response(
        query(&metrics)
            .env("PATH", "/nonexistent")
            .output()
            .unwrap(),
        &tokens,
    );
    check_metrics(&absent, &[], &["node-zero", "node-one"]);
    for failure in absent["failures"].as_array().unwrap() {
        assert_eq!(failure["kind"], "capability_unavailable");
        assert!(failure["error"].as_str().unwrap().contains("curl"));
    }
    let single = response(
        query(&["lan/node-zero", "metrics"])
            .env_remove("S2_KOI_VIEWERS_FILE")
            .env(
                "S2_KOI_VIEWER_URL",
                bindings[0]["browser_url"].as_str().unwrap(),
            )
            .env("S2_KOI_VIEWER_TOKEN_FILE", dir.join("token-violet"))
            .output()
            .unwrap(),
        &tokens,
    );
    check_metrics(&single, &[], &["node-zero"]);
    println!("Absent curl classified locally, no implicit single-viewer selection");
    check_metrics(&ask(&["lan/node-one", "metrics"]), &both[1..], &[]);
    let doctor = ask(&["lan/all", "doctor"]);
    assert_eq!(doctor["results"].as_array().unwrap().len(), 2);
    println!("Both pinned targets, reversed inventory order, and targeted query passed");
    let preview = ["lan/all", "display.preview"];
    let denied = ask(&preview);
    assert_eq!(denied["results"], json!([]));
    assert_eq!(denied["failures"].as_array().unwrap().len(), 2);
    let local_addr = std::os::unix::net::SocketAddr::from_abstract_name(b"koi-v1-s2").unwrap();
    let socket = std::os::unix::net::UnixStream::connect_addr(&local_addr).unwrap();
    socket.set_nonblocking(true).unwrap();
    let mut local = tokio::net::UnixStream::from_std(socket).unwrap();
    let body = r#"{"namespace":"system.display.preview","read":"mesh","stream":"mesh"}"#;
    local.write_all(format!("PUT /api/v1/policy HTTP/1.1\r\nHost: localhost\r\nContent-Type: application/json\r\nConnection: close\r\nContent-Length: {}\r\n\r\n{body}",body.len()).as_bytes()).await.unwrap();
    let mut buf = vec![];
    timeout(Duration::from_secs(3), local.read_to_end(&mut buf))
        .await
        .unwrap()
        .unwrap();
    assert!(buf.starts_with(b"HTTP/1.1 200"));
    let allowed = ask(&preview);
    assert_eq!(allowed["results"][0]["host"], "node-zero");
    assert_eq!(
        allowed["results"][0]["response"]["value"]["mime"],
        "image/png"
    );
    assert_eq!(allowed["failures"][0]["host"], "node-one");
    println!("Independent Local and Mesh preview policies passed");
    let token_file = dir.join("token-amber");
    std::fs::write(&token_file, "0".repeat(64)).unwrap();
    let wrong = ask(&metrics);
    check_metrics(&wrong, &both[..1], &["node-one"]);
    assert!(
        wrong["failures"][0]["error"]
            .as_str()
            .unwrap()
            .contains("401")
    );
    std::fs::write(&token_file, &tokens[1]).unwrap();
    let mut bad = bindings.clone();
    bad[1]["target_id"] = json!("0".repeat(64));
    save(&config, &json!({"version":1,"viewers":bad}));
    check_metrics(&ask(&metrics), &both[..1], &["node-one"]);
    save(&config, &json!({"version":1,"viewers":bindings}));
    println!("Wrong credential and pin isolated");
    let generation = || {
        hp.protected_viewers()
            .iter()
            .find(|v| v.viewer_id == "violet")
            .unwrap()
            .route
            .generation
            .clone()
    };
    let before = generation();
    let marker = Path::new("/run/s2-1/hold-metrics");
    std::fs::write(marker, b"").unwrap();
    let running = query(&metrics)
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let pipe = apps[1].stdout.take().unwrap();
    let signaled = tokio::task::spawn_blocking(move || {
        let reader = std::io::BufReader::new(pipe);
        std::io::BufRead::lines(reader).any(|s| s.unwrap().contains("fixture waiting"))
    });
    assert!(
        timeout(Duration::from_secs(7), signaled)
            .await
            .unwrap()
            .unwrap()
    );
    let clock = std::time::Instant::now();
    let amber = dir.join("viewer-amber.json");
    let mut original: Value = serde_json::from_slice(&std::fs::read(&amber).unwrap()).unwrap();
    std::fs::remove_file(&amber).unwrap();
    let partial = response(running.wait_with_output().unwrap(), &tokens);
    check_metrics(&partial, &both[..1], &["node-one"]);
    assert_eq!(before, generation());
    assert!(
        clock.elapsed() < Duration::from_secs(3),
        "held request ran to completion"
    );
    println!(
        "Withdrawal mid-query, surviving generation unchanged in {:?}",
        clock.elapsed()
    );
    std::fs::remove_file(marker).unwrap();
    check_metrics(&ask(&metrics), &both[..1], &["node-one"]);
    let new_token = hex_encode(&rand::random::<[u8; 32]>());
    original["endpoint"]["access_sha256"] = json!(sha256_hex(new_token.as_bytes()));
    save(&amber, &original);
    wait_until(|| {
        hp.protected_viewers()
            .iter()
            .all(|v| v.route.state == "listening")
    })
    .await;
    let rejected = ask(&metrics);
    check_metrics(&rejected, &both[..1], &["node-one"]);
    assert!(
        rejected["failures"][0]["error"]
            .as_str()
            .unwrap()
            .contains("401")
    );
    std::fs::write(&token_file, &new_token).unwrap();
    check_metrics(&ask(&metrics), &both, &[]);
    assert_eq!(generation(), before);
    println!("Credential rotation and recovery passed");
    nodes[0]
        .remove_member(RemoveMemberRequest {
            machine_key_id: nodes[1].local_key_id().0,
        })
        .unwrap();
    desk.sync_with_peer(nodes[0].peer_addr()).await.unwrap();
    wait_until(|| {
        hp.protected_viewers()
            .iter()
            .any(|v| v.viewer_id == "amber" && v.route.state != "listening")
    })
    .await;
    wait_until(|| {
        targets[0].status().state == "active"
            && hp
                .protected_viewers()
                .iter()
                .any(|v| v.viewer_id == "violet" && v.route.state == "listening")
    })
    .await;
    check_metrics(&ask(&metrics), &both[..1], &["node-one"]);
    println!("Removed member refused, surviving target reconnected after roster change");
    for mut app in apps {
        app.kill().unwrap();
        app.wait().unwrap();
    }
    hp.shutdown().await;
    control.shutdown().await;
    drop(targets);
}
