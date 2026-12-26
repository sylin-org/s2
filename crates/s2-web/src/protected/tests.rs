use super::*;
use s2_engine::FixtureAdapter;
use tokio::time::sleep;

const HOST: &str = "s2.protected.garden.lab.internal";
const GEN: &str = "0123456789abcdef0123456789abcdef";
const PREVIEW: &str = "/api/v1/s2?c=display.preview&format=raw";
const CAPTURE: &str = "/api/v1/s2?c=watch%20display.capture%20width=256%20every%20500ms";

fn fixture() -> (Arc<S2Engine>, Channel) {
    let engine = Arc::new(S2Engine::new(Arc::new(FixtureAdapter)));
    let app = build_router_with_options(engine.clone(), ServeOptions::default());
    let channel = Channel {
        fqdn: HOST.into(),
        koi_uid: UnixStream::pair().unwrap().0.peer_cred().unwrap().uid(),
        active: watch::Sender::new(None),
        app,
    };
    (engine, channel)
}

impl Channel {
    fn connect(&self) -> UnixStream {
        let (client, server) = UnixStream::pair().unwrap();
        let channel = self.clone();
        tokio::spawn(async move {
            let _ = channel.handle(server).await;
        });
        client
    }

    async fn open(&self, class: &str) -> UnixStream {
        let mut client = self.connect();
        let line = format!("KOI/1 {class} {HOST} {GEN}\n");
        client.write_all(line.as_bytes()).await.unwrap();
        let ack = timeout(DEADLINE, preface(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(ack, format!("READY {line}"));
        client
    }

    async fn reject(&self, data: &str) {
        let mut client = self.connect();
        let _ = client.write_all(data.as_bytes()).await;
        assert!(timeout(DEADLINE, client.read_u8()).await.unwrap().is_err());
    }

    async fn request(
        &self,
        class: &str,
        method: &str,
        path: &str,
        body: &str,
        status: u16,
    ) -> String {
        let mut client = self.open(class).await;
        let req = format!(
            "{method} {path} HTTP/1.1\r\nHost: {HOST}\r\nConnection: close\r\nX-Koi-Caller: local\r\nX-Forwarded-For: 127.0.0.1\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
            body.len(),
        );
        client.write_all(req.as_bytes()).await.unwrap();
        let mut bytes = Vec::new();
        timeout(DEADLINE, client.read_to_end(&mut bytes))
            .await
            .unwrap()
            .unwrap();
        let result = String::from_utf8_lossy(&bytes);
        assert!(
            result.starts_with(&format!("HTTP/1.1 {status} ")),
            "{path}: {:?}",
            result.lines().next()
        );
        result.into_owned()
    }
}

#[tokio::test]
async fn preface_rejects_wrong_identity_stale_generation_and_raw_http() {
    let (_, mut channel) = fixture();
    let valid = format!("KOI/1 member {HOST} {GEN}\n");
    channel.reject(&valid).await;
    let _probe = channel.open("probe").await;
    for bad in [
        "GET / HTTP/1.1\r\n".into(),
        valid.replace("member", "probe"),
        valid.replace("member", "admin"),
        valid.replace("KOI/1", "KOI/2"),
        valid.replace("garden", "other"),
        valid.replace(GEN, &"a".repeat(32)),
        valid.replace(GEN, &GEN.to_uppercase()),
        valid.replace('\n', " extra\n"),
        "x".repeat(MAX_LINE),
    ] {
        channel.reject(&bad).await;
    }
    channel.koi_uid += 1;
    channel.reject(&valid).await;
    assert!(valid_name(HOST));
    for name in [
        "s2.garden.lab.internal",
        "a.protected.b.",
        "a.protected.b..lab",
        "a.protected.b.lab\n",
    ] {
        assert!(!valid_name(name));
    }
}

#[tokio::test]
async fn protected_requests_keep_their_class_across_handlers() {
    let (engine, channel) = fixture();
    let _probe = channel.open("probe").await;
    let info = channel
        .request("member", "GET", "/api/v1/policy", "", 200)
        .await;
    assert!(info.contains(r#""caller_ring":"mesh""#));
    channel
        .request("member", "PUT", "/api/v1/policy", r#"{"locked":true}"#, 403)
        .await;
    let local = channel.request("local", "GET", PREVIEW, "", 200).await;
    assert!(local.contains("image/png"));
    channel.request("member", "GET", PREVIEW, "", 403).await;
    channel.request("member", "GET", CAPTURE, "", 403).await;
    channel
        .request(
            "member",
            "POST",
            "/api/v1/s2",
            r#"{"c":"display.preview"}"#,
            403,
        )
        .await;
    let tool = r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"s2_exec","arguments":{"cmd":"display.preview"}}}"#;
    let denied = channel.request("member", "POST", "/mcp", tool, 200).await;
    assert!(denied.contains("policy_denied"));
    let tile = channel
        .request("member", "GET", "/api/v1/tile/this", "", 200)
        .await;
    assert!(!tile.contains("data:image/"));
    let mut policy = engine.policy();
    policy
        .overrides
        .get_mut("system.display.preview")
        .unwrap()
        .read = Some(TrustRing::Mesh);
    engine.set_policy(policy);
    channel.request("member", "GET", PREVIEW, "", 200).await;
    channel
        .request(
            "member",
            "POST",
            "/api/v1/s2",
            r#"{"c":"display.preview"}"#,
            200,
        )
        .await;
    let tile = channel
        .request("member", "GET", "/api/v1/tile/this", "", 200)
        .await;
    assert!(tile.contains("data:image/"));
    // Granting a preview alone must not authorize a continuous capture.
    channel.request("member", "GET", CAPTURE, "", 403).await;
    let mut client = channel.open("member").await;
    client
        .write_all(
            format!("GET / HTTP/1.1\r\nHost: {HOST}\r\nOrigin: https://other.invalid\r\n\r\n")
                .as_bytes(),
        )
        .await
        .unwrap();
    assert!(
        preface(&mut client)
            .await
            .unwrap()
            .starts_with("HTTP/1.1 403")
    );
}

#[tokio::test]
async fn disconnect_and_probe_loss_release_capture_workers() {
    let (engine, channel) = fixture();
    let probe = channel.open("probe").await;
    let mut policy = engine.policy();
    policy
        .overrides
        .get_mut("system.display.capture")
        .unwrap()
        .stream = Some(TrustRing::Mesh);
    engine.set_policy(policy);
    let mut probe = Some(probe);
    for suffix in ["", "%20as%20mjpeg"] {
        let mut client = channel.open("member").await;
        client
            .write_all(format!("GET {CAPTURE}{suffix} HTTP/1.1\r\nHost: {HOST}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let status = timeout(DEADLINE, preface(&mut client))
            .await
            .unwrap()
            .unwrap();
        assert!(status.starts_with("HTTP/1.1 200"), "{status}");
        assert_eq!(engine.active_tap_summary().display_streams, 1);
        if suffix.is_empty() {
            drop(client);
        } else {
            drop(probe.take());
            let mut bytes = Vec::new();
            timeout(Duration::from_secs(1), client.read_to_end(&mut bytes))
                .await
                .unwrap()
                .unwrap();
        }
        timeout(Duration::from_secs(1), async {
            while engine.active_tap_summary().total != 0 {
                sleep(Duration::from_millis(10)).await;
            }
        })
        .await
        .expect("capture worker did not stop");
    }
    channel
        .reject(&format!("KOI/1 member {HOST} {GEN}\n"))
        .await;
}
