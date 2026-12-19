use agy_theme::cdp::{evaluate_once, fetch_targets, filter_antigravity_pages, CdpTarget};
use agy_theme::config::{read_config, save_config_merge};
use agy_theme::md5::{md5_file_streaming, md5_hex};
use agy_theme::media::{Md5Cache, MediaServer};
use agy_theme::paths::AppPaths;
use agy_theme::ws::compute_accept_key;
use serde_json::{json, Map, Value};
use std::collections::HashMap;
use std::fs;
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

static TEMP_SEQ: AtomicU64 = AtomicU64::new(1);

struct TempDirGuard {
    path: PathBuf,
}

impl TempDirGuard {
    fn new(prefix: &str) -> Self {
        let stamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap_or_default()
            .as_nanos();
        let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("{prefix}_{stamp}_{seq}"));
        fs::create_dir_all(&path).expect("create temp test directory");
        Self { path }
    }

    fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for TempDirGuard {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}

fn agy_theme_bin() -> &'static str {
    env!("CARGO_BIN_EXE_agy-theme")
}

fn repo_root() -> &'static Path {
    Path::new(env!("CARGO_MANIFEST_DIR"))
}

fn http_raw(port: u16, req_bytes: &[u8]) -> (u16, String, Vec<u8>) {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback HTTP");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .expect("set read timeout");
    stream.write_all(req_bytes).expect("write HTTP request");

    let mut resp = Vec::new();
    stream
        .read_to_end(&mut resp)
        .expect("read HTTP response");
    let hdr_end = resp
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header terminator");
    let headers = String::from_utf8_lossy(&resp[..hdr_end]).into_owned();
    let status: u16 = headers
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|code| code.parse().ok())
        .expect("HTTP status code");
    (status, headers, resp[hdr_end + 4..].to_vec())
}

#[test]
fn cli_help_version_and_themes_list() {
    let help_out = Command::new(agy_theme_bin())
        .arg("--help")
        .output()
        .expect("run agy-theme --help");
    assert!(help_out.status.success());
    let help_text = String::from_utf8_lossy(&help_out.stdout);
    assert!(help_text.contains("USAGE:"));
    assert!(help_text.contains("verify"));

    let ver_out = Command::new(agy_theme_bin())
        .arg("--version")
        .output()
        .expect("run agy-theme --version");
    assert!(ver_out.status.success());
    let ver_text = String::from_utf8_lossy(&ver_out.stdout);
    assert!(ver_text.contains("agy-theme"));

    let themes_out = Command::new(agy_theme_bin())
        .arg("--root")
        .arg(repo_root())
        .arg("themes")
        .output()
        .expect("run agy-theme themes");
    assert!(themes_out.status.success());
    let themes_text = String::from_utf8_lossy(&themes_out.stdout);
    for expected in [
        "Gemini-chan Live",
        "Furina Live",
        "WLOP Cosmic",
        "Midnight Obsidian",
    ] {
        assert!(
            themes_text.contains(expected),
            "Missing theme preset '{expected}' in output:\n{themes_text}"
        );
    }
}

#[test]
fn cli_build_lazy_http_payload_and_syntax_check() {
    let tmp = TempDirGuard::new("agy_int_build");
    let out_payload = tmp.path().join("theme_payload.js");

    let build_out = Command::new(agy_theme_bin())
        .arg("--root")
        .arg(repo_root())
        .arg("build")
        .arg("--out")
        .arg(&out_payload)
        .output()
        .expect("run agy-theme build");
    assert!(
        build_out.status.success(),
        "agy-theme build failed: {}",
        String::from_utf8_lossy(&build_out.stderr)
    );
    assert!(out_payload.is_file());

    let compiled = fs::read_to_string(&out_payload).expect("read built payload");
    assert!(
        compiled.len() < 120_000,
        "Split & compacted Lazy HTTP payload exceeded 120 KB: {} bytes",
        compiled.len()
    );
    assert!(!compiled.contains("/*__THEMES_PLACEHOLDER__*/{}"));
    assert!(!compiled.contains("/*__BOOT_ASSETS_PLACEHOLDER__*/{}"));
    assert!(!compiled.contains(r#"/*__BUILD_VER_PLACEHOLDER__*/"dev""#));
    assert!(compiled.contains("data:image/svg+xml,"));
    assert!(!compiled.contains("data:font/woff2;base64,"));
    assert!(compiled.contains("assets/fonts/mali-500-vi.woff2"));

    for rel_asset in [
        "assets/wlop_cosmic_2k.webp",
        "assets/wallpapergeminichan.mp4",
        "assets/furina-bg.mp4",
        "assets/voice/tawa_voice1.mp3",
    ] {
        assert!(
            compiled.contains(rel_asset),
            "Missing Lazy HTTP asset path '{rel_asset}'"
        );
    }

    assert!(
        !compiled.contains(":has("),
        "Built payload must contain zero :has() rules"
    );
    assert!(
        !compiled.contains("backdrop-filter: blur(")
            && !compiled.contains("backdrop-filter:blur("),
        "Built payload must contain zero live backdrop-filter blur rules"
    );
    assert!(
        !compiled.contains("will-change: transform"),
        "Built payload must contain zero will-change: transform rules"
    );

    for js_file in ["theme_payload.js", "studio.js", "boot.js", "reveal.js"] {
        let fp = tmp.path().join(js_file);
        assert!(fp.is_file(), "Missing emitted JS module: {js_file}");
        let node_check = Command::new("node")
            .arg("--check")
            .arg(&fp)
            .status()
            .expect("execute node --check");
        assert!(node_check.success(), "node --check failed on {js_file}");
    }
}

#[test]
fn media_server_full_http_contract() {
    let tmp = TempDirGuard::new("agy_int_media");
    let assets_dir = tmp.path().join("themes").join("assets");
    let user_media_dir = tmp.path().join("themes").join("user_media");
    fs::create_dir_all(&assets_dir).expect("create assets dir");
    fs::create_dir_all(&user_media_dir).expect("create user_media dir");

    let demo_bytes: Vec<u8> = (0..64u8).collect();
    fs::write(assets_dir.join("demo.mp4"), &demo_bytes).expect("write demo.mp4");
    fs::write(tmp.path().join("secret.txt"), b"top-secret").expect("write secret.txt");

    let paths = Arc::new(AppPaths::discover(Some(tmp.path())));
    let cache: Md5Cache = Arc::new(Mutex::new(HashMap::new()));
    let mut srv = MediaServer::start(Arc::clone(&paths), Arc::clone(&cache), 0)
        .expect("start MediaServer on ephemeral port");
    let port = srv.port();

    // 1. GET /assets/demo.mp4 -> 200 OK
    let (st, hdr, body) = http_raw(
        port,
        format!(
            "GET /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st, 200);
    assert!(hdr.contains("Content-Type: video/mp4"));
    assert!(hdr.contains("Accept-Ranges: bytes"));
    assert!(hdr.contains("Cache-Control: public, max-age=86400"));
    assert!(hdr.contains("ETag:"));
    assert_eq!(body, demo_bytes);
    let etag = hdr
        .lines()
        .find_map(|line| {
            let (k, v) = line.split_once(':')?;
            k.trim().eq_ignore_ascii_case("etag").then(|| v.trim().to_string())
        })
        .expect("ETag header on 200 OK");

    // 1b. GET /assets/demo.mp4 with matching If-None-Match -> 304 Not Modified (CORS + ETag, no Content-Length, empty body)
    let (st_304, hdr_304, body_304) = http_raw(
        port,
        format!(
            "GET /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nIf-None-Match: {etag}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_304, 304);
    assert!(hdr_304.contains("Access-Control-Allow-Origin: *"));
    assert!(hdr_304.contains(&format!("ETag: {etag}")));
    assert!(!hdr_304.to_ascii_lowercase().contains("content-length"));
    assert!(body_304.is_empty());

    // 1c. GET /assets/demo.mp4 with If-None-Match + Range: bytes=0-7 -> 206 Partial Content (exact 8 bytes)
    let (st_inm_r, hdr_inm_r, body_inm_r) = http_raw(
        port,
        format!(
            "GET /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nIf-None-Match: {etag}\r\nRange: bytes=0-7\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_inm_r, 206);
    assert!(hdr_inm_r.contains("Content-Range: bytes 0-7/64"));
    assert_eq!(body_inm_r, &demo_bytes[0..8]);

    // 2. HEAD /assets/demo.mp4 -> 200 OK, empty body
    let (st_head, hdr_head, body_head) = http_raw(
        port,
        format!(
            "HEAD /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_head, 200);
    assert!(hdr_head.contains("Content-Length: 64"));
    assert!(body_head.is_empty());

    // 3. Range: bytes=0-15 -> 206 Partial Content
    let (st_r1, hdr_r1, body_r1) = http_raw(
        port,
        format!(
            "GET /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=0-15\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_r1, 206);
    assert!(hdr_r1.contains("Content-Range: bytes 0-15/64"));
    assert_eq!(body_r1, &demo_bytes[0..16]);

    // 4. Suffix Range: bytes=-8 -> 206 Partial Content
    let (st_r2, hdr_r2, body_r2) = http_raw(
        port,
        format!(
            "GET /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=-8\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_r2, 206);
    assert!(hdr_r2.contains("Content-Range: bytes 56-63/64"));
    assert_eq!(body_r2, &demo_bytes[56..64]);

    // 5. Out-of-bounds Range -> 416
    let (st_416, _, _) = http_raw(
        port,
        format!(
            "GET /assets/demo.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nRange: bytes=9999-10050\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_416, 416);

    // 6. Traversal attempts & /engine allowlist
    for trav_path in [
        "/assets/../../secret.txt",
        "/user_media/%2e%2e/secret.txt",
        "/engine/core.js",
        "/engine/../Cargo.toml",
    ] {
        let (st_trav, _, _) = http_raw(
            port,
            format!(
                "GET {trav_path} HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
            )
            .as_bytes(),
        );
        assert_eq!(st_trav, 404, "Traversal/disallowed path must be blocked: {trav_path}");
    }

    let engine_dir = tmp.path().join("engine");
    fs::create_dir_all(&engine_dir).expect("create engine dir");
    fs::write(engine_dir.join("studio.js"), b"window.__AGY_LAZY_STUDIO__=function(){};")
        .expect("write studio.js");
    let (st_eng, hdr_eng, body_eng) = http_raw(
        port,
        format!(
            "GET /engine/studio.js?v=12345678 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_eng, 200);
    assert!(hdr_eng.contains("application/javascript"));
    assert!(hdr_eng.contains("Cache-Control: public, max-age=86400"));
    assert!(body_eng.starts_with(b"window.__AGY_LAZY_STUDIO__"));

    let dist_dir = tmp.path().join("dist");
    fs::create_dir_all(&dist_dir).expect("create dist dir");
    fs::write(
        dist_dir.join("studio.js"),
        b"window.__AGY_LAZY_STUDIO__=function(){/*dist*/};",
    )
    .expect("write dist/studio.js");
    let (st_dist, hdr_dist, body_dist) = http_raw(
        port,
        format!(
            "GET /engine/studio.js?v=12345678 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_dist, 200);
    assert!(hdr_dist.contains("Cache-Control: public, max-age=31536000, immutable"));
    assert!(body_dist.starts_with(b"window.__AGY_LAZY_STUDIO__=function(){/*dist*/};"));

    // 7. OPTIONS /upload -> 204 with CORS
    let (st_opt, hdr_opt, _) = http_raw(
        port,
        format!(
            "OPTIONS /upload HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_opt, 204);
    assert!(hdr_opt.contains("Access-Control-Allow-Origin: *"));

    // 8. POST /upload (Content-Length) + duplicate check
    let vid_payload = b"INTEGRATION_VIDEO_PAYLOAD_ABCDEF";
    let req_up1 = [
        format!(
            "POST /upload?name=clip%201.mp4 HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            vid_payload.len()
        )
        .into_bytes(),
        vid_payload.to_vec(),
    ]
    .concat();
    let (st_up1, _, body_up1) = http_raw(port, &req_up1);
    assert_eq!(st_up1, 200);
    let j_up1: Value = serde_json::from_slice(&body_up1).expect("parse upload JSON");
    assert_eq!(j_up1["ok"], true);
    assert_eq!(j_up1["duplicate"], false);
    assert_eq!(j_up1["kind"], "video");
    let uploaded_url = j_up1["url"].as_str().expect("uploaded url").to_string();

    let (st_up2, _, body_up2) = http_raw(port, &req_up1);
    assert_eq!(st_up2, 200);
    let j_up2: Value = serde_json::from_slice(&body_up2).expect("parse dup upload JSON");
    assert_eq!(j_up2["duplicate"], true);
    assert_eq!(j_up2["url"], uploaded_url);

    // 9. POST /upload with Transfer-Encoding: chunked
    let img_bytes = b"\x89PNG\r\n\x1a\nFAKE_CHUNKED_PNG";
    let chunked_body = format!("{:x}\r\n", img_bytes.len());
    let req_chunked = [
        format!(
            "POST /upload?name=clip_chunked.png HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n"
        )
        .into_bytes(),
        chunked_body.into_bytes(),
        img_bytes.to_vec(),
        b"\r\n0\r\n\r\n".to_vec(),
    ]
    .concat();
    let (st_chk, _, body_chk) = http_raw(port, &req_chunked);
    assert_eq!(st_chk, 200);
    let j_chk: Value = serde_json::from_slice(&body_chk).expect("parse chunked upload JSON");
    assert_eq!(j_chk["ok"], true);
    assert_eq!(j_chk["kind"], "image");

    // 10. GET /user_media_list lists both uploaded video & image
    let (st_list, _, body_list) = http_raw(
        port,
        format!(
            "GET /user_media_list HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nConnection: close\r\n\r\n"
        )
        .as_bytes(),
    );
    assert_eq!(st_list, 200);
    let j_list: Value = serde_json::from_slice(&body_list).expect("parse list JSON");
    assert_eq!(j_list["ok"], true);
    assert_eq!(j_list["videos"].as_array().unwrap().len(), 1);
    assert_eq!(j_list["images"].as_array().unwrap().len(), 1);

    // 11. POST /delete_media cleans disk + theme_config.json references
    let mut patch = Map::new();
    patch.insert("customVideo".into(), Value::String(uploaded_url.clone()));
    patch.insert(
        "savedVideos".into(),
        json!([{ "url": uploaded_url, "name": "clip 1.mp4" }]),
    );
    save_config_merge(&paths.config_json, &patch).expect("seed config before delete");

    let del_json = serde_json::to_vec(&json!({ "url": uploaded_url })).unwrap();
    let req_del = [
        format!(
            "POST /delete_media HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
            del_json.len()
        )
        .into_bytes(),
        del_json,
    ]
    .concat();
    let (st_del, _, body_del) = http_raw(port, &req_del);
    assert_eq!(st_del, 200);
    let j_del: Value = serde_json::from_slice(&body_del).expect("parse delete JSON");
    assert_eq!(j_del["ok"], true);
    assert_eq!(j_del["media"]["videos"].as_array().unwrap().len(), 0);
    assert_eq!(j_del["media"]["images"].as_array().unwrap().len(), 1);

    let cfg_after = read_config(&paths.config_json);
    assert_eq!(cfg_after.get("customVideo"), Some(&Value::String(String::new())));
    assert_eq!(
        cfg_after.get("savedVideos").and_then(Value::as_array).unwrap().len(),
        0
    );

    srv.stop();
}

#[test]
fn cdp_filter_and_loopback_evaluate_roundtrip() {
    let targets = vec![
        CdpTarget {
            id: "agy-https".into(),
            target_type: "page".into(),
            title: "Antigravity".into(),
            url: "https://127.0.0.1:53265/".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/1".into(),
        },
        CdpTarget {
            id: "agy-wb".into(),
            target_type: "page".into(),
            title: "Workbench".into(),
            url: "vscode-file://vscode-app/workbench.html".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/2".into(),
        },
        CdpTarget {
            id: "agy-lp".into(),
            target_type: "page".into(),
            title: "Launchpad".into(),
            url: "https://localhost/launchpad".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/3".into(),
        },
        CdpTarget {
            id: "dev-8787".into(),
            target_type: "page".into(),
            title: "DevServer".into(),
            url: "http://127.0.0.1:8787/".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/4".into(),
        },
        CdpTarget {
            id: "dev-8789".into(),
            target_type: "page".into(),
            title: "DevServer2".into(),
            url: "http://127.0.0.1:8789/".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/5".into(),
        },
        CdpTarget {
            id: "devtools".into(),
            target_type: "page".into(),
            title: "DevTools".into(),
            url: "devtools://devtools/bundled/inspector.html".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/6".into(),
        },
        CdpTarget {
            id: "ext".into(),
            target_type: "page".into(),
            title: "Ext".into(),
            url: "chrome-extension://abcdef/popup.html".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/7".into(),
        },
        CdpTarget {
            id: "data".into(),
            target_type: "page".into(),
            title: "Data".into(),
            url: "data:text/html,hi".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/8".into(),
        },
        CdpTarget {
            id: "worker".into(),
            target_type: "service_worker".into(),
            title: "SW".into(),
            url: "https://127.0.0.1:53265/sw.js".into(),
            web_socket_debugger_url: "ws://127.0.0.1:9999/devtools/page/9".into(),
        },
    ];
    let filtered = filter_antigravity_pages(targets);
    let ids: Vec<&str> = filtered.iter().map(|t| t.id.as_str()).collect();
    assert_eq!(ids, vec!["agy-https", "agy-wb", "agy-lp"]);

    // Loopback mock CDP /json + WS Runtime.evaluate
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind loopback mock CDP");
    let port = listener.local_addr().unwrap().port();
    let srv = thread::spawn(move || {
        // Handle GET /json
        {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 512];
            let _ = s.read(&mut buf);
            let body = format!(
                r#"[{{"id":"p1","type":"page","title":"AGY","url":"https://127.0.0.1:53265/","webSocketDebuggerUrl":"ws://127.0.0.1:{port}/devtools/page/p1"}}]"#
            );
            let resp = format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{}",
                body.len(),
                body
            );
            s.write_all(resp.as_bytes()).unwrap();
        }
        // Handle WS handshake + Runtime.evaluate
        {
            let (mut s, _) = listener.accept().unwrap();
            let mut buf = [0u8; 1024];
            let n = s.read(&mut buf).unwrap();
            let req = String::from_utf8_lossy(&buf[..n]);
            let key = req
                .lines()
                .find_map(|l| {
                    let (k, v) = l.split_once(':')?;
                    k.trim()
                        .eq_ignore_ascii_case("sec-websocket-key")
                        .then(|| v.trim().to_string())
                })
                .unwrap();
            let accept = compute_accept_key(&key);
            s.write_all(
                format!(
                    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\nConnection: Upgrade\r\nSec-WebSocket-Accept: {accept}\r\n\r\n"
                )
                .as_bytes(),
            )
            .unwrap();

            let mut h = [0u8; 2];
            s.read_exact(&mut h).unwrap();
            let len7 = (h[1] & 0x7F) as usize;
            let len = if len7 == 126 {
                let mut ext = [0u8; 2];
                s.read_exact(&mut ext).unwrap();
                u16::from_be_bytes(ext) as usize
            } else {
                len7
            };
            let mut mask = [0u8; 4];
            s.read_exact(&mut mask).unwrap();
            let mut data = vec![0u8; len];
            s.read_exact(&mut data).unwrap();

            let reply = br#"{"id":1,"result":{"result":{"value":{"themeActive":true,"hasSelectorCount":0}}}}"#;
            let mut frame = vec![0x81, reply.len() as u8];
            frame.extend_from_slice(reply);
            s.write_all(&frame).unwrap();
        }
    });

    let fetched = fetch_targets(port, Duration::from_secs(2)).expect("fetch_targets");
    assert_eq!(fetched.len(), 1);
    let eval = evaluate_once(
        &fetched[0].web_socket_debugger_url,
        "({themeActive:true})",
        true,
        false,
        Duration::from_secs(2),
    )
    .expect("evaluate_once");
    assert_eq!(eval["themeActive"], true);
    assert_eq!(eval["hasSelectorCount"], 0);
    srv.join().expect("mock CDP thread");
}

#[test]
fn config_atomic_merge_and_streaming_md5() {
    let tmp = TempDirGuard::new("agy_int_cfg_md5");
    let cfg_path = tmp.path().join("theme_config.json");

    let mut base = Map::new();
    base.insert("themeName".into(), json!("Gemini-chan Live"));
    base.insert("dimming".into(), json!(40));
    base.insert("bootIntro".into(), json!(false));
    save_config_merge(&cfg_path, &base).expect("initial save_config_merge");

    let mut patch = Map::new();
    patch.insert("dimming".into(), json!(55));
    let merged = save_config_merge(&cfg_path, &patch).expect("patch save_config_merge");
    assert_eq!(merged.get("themeName"), Some(&json!("Gemini-chan Live")));
    assert_eq!(merged.get("dimming"), Some(&json!(55)));
    assert_eq!(merged.get("bootIntro"), Some(&json!(false)));
    assert!(!tmp.path().join("theme_config.json.tmp").exists());

    // > 130 KiB payload across multiple 64 KiB streaming buffers
    let mut big = Vec::with_capacity(140_000);
    for i in 0..140_000u32 {
        big.push(((i.wrapping_mul(17) ^ (i >> 5)) & 0xff) as u8);
    }
    let bin_path = tmp.path().join("stream_sample.bin");
    fs::write(&bin_path, &big).expect("write stream_sample.bin");
    let streamed = md5_file_streaming(&bin_path).expect("md5_file_streaming");
    assert_eq!(streamed, md5_hex(&big));
}

#[test]
fn cli_status_isolated_root_reports_stopped() {
    let tmp = TempDirGuard::new("agy_int_status");
    let status_out = Command::new(agy_theme_bin())
        .arg("--root")
        .arg(tmp.path())
        .arg("status")
        .output()
        .expect("run agy-theme status on empty root");
    assert!(status_out.status.success());
    let text = String::from_utf8_lossy(&status_out.stdout);
    assert!(
        text.contains("Daemon:      STOPPED"),
        "Expected stopped daemon status, got:\n{text}"
    );
}

fn sha256_hex(data: &[u8]) -> String {
    const K: [u32; 64] = [
        0x428a2f98, 0x71374491, 0xb5c0fbcf, 0xe9b5dba5, 0x3956c25b, 0x59f111f1, 0x923f82a4,
        0xab1c5ed5, 0xd807aa98, 0x12835b01, 0x243185be, 0x550c7dc3, 0x72be5d74, 0x80deb1fe,
        0x9bdc06a7, 0xc19bf174, 0xe49b69c1, 0xefbe4786, 0x0fc19dc6, 0x240ca1cc, 0x2de92c6f,
        0x4a7484aa, 0x5cb0a9dc, 0x76f988da, 0x983e5152, 0xa831c66d, 0xb00327c8, 0xbf597fc7,
        0xc6e00bf3, 0xd5a79147, 0x06ca6351, 0x14292967, 0x27b70a85, 0x2e1b2138, 0x4d2c6dfc,
        0x53380d13, 0x650a7354, 0x766a0abb, 0x81c2c92e, 0x92722c85, 0xa2bfe8a1, 0xa81a664b,
        0xc24b8b70, 0xc76c51a3, 0xd192e819, 0xd6990624, 0xf40e3585, 0x106aa070, 0x19a4c116,
        0x1e376c08, 0x2748774c, 0x34b0bcb5, 0x391c0cb3, 0x4ed8aa4a, 0x5b9cca4f, 0x682e6ff3,
        0x748f82ee, 0x78a5636f, 0x84c87814, 0x8cc70208, 0x90befffa, 0xa4506ceb, 0xbef9a3f7,
        0xc67178f2,
    ];

    let mut h: [u32; 8] = [
        0x6a09e667, 0xbb67ae85, 0x3c6ef372, 0xa54ff53a, 0x510e527f, 0x9b05688c, 0x1f83d9ab,
        0x5be0cd19,
    ];

    let bit_len = (data.len() as u64) * 8;
    let mut msg = Vec::with_capacity((data.len() + 9).div_ceil(64) * 64);
    msg.extend_from_slice(data);
    msg.push(0x80);
    while msg.len() % 64 != 56 {
        msg.push(0);
    }
    msg.extend_from_slice(&bit_len.to_be_bytes());

    for chunk in msg.as_chunks::<64>().0 {
        let mut w = [0u32; 64];
        for (i, word) in chunk.as_chunks::<4>().0.iter().enumerate() {
            w[i] = u32::from_be_bytes(*word);
        }
        for i in 16..64 {
            let s0 = w[i - 15].rotate_right(7) ^ w[i - 15].rotate_right(18) ^ (w[i - 15] >> 3);
            let s1 = w[i - 2].rotate_right(17) ^ w[i - 2].rotate_right(19) ^ (w[i - 2] >> 10);
            w[i] = w[i - 16]
                .wrapping_add(s0)
                .wrapping_add(w[i - 7])
                .wrapping_add(s1);
        }

        let [mut a, mut b, mut c, mut d, mut e, mut f, mut g, mut hh] = h;
        for i in 0..64 {
            let s1 = e.rotate_right(6) ^ e.rotate_right(11) ^ e.rotate_right(25);
            let ch = (e & f) ^ ((!e) & g);
            let temp1 = hh
                .wrapping_add(s1)
                .wrapping_add(ch)
                .wrapping_add(K[i])
                .wrapping_add(w[i]);
            let s0 = a.rotate_right(2) ^ a.rotate_right(13) ^ a.rotate_right(22);
            let maj = (a & b) ^ (a & c) ^ (b & c);
            let temp2 = s0.wrapping_add(maj);

            hh = g;
            g = f;
            f = e;
            e = d.wrapping_add(temp1);
            d = c;
            c = b;
            b = a;
            a = temp1.wrapping_add(temp2);
        }

        h[0] = h[0].wrapping_add(a);
        h[1] = h[1].wrapping_add(b);
        h[2] = h[2].wrapping_add(c);
        h[3] = h[3].wrapping_add(d);
        h[4] = h[4].wrapping_add(e);
        h[5] = h[5].wrapping_add(f);
        h[6] = h[6].wrapping_add(g);
        h[7] = h[7].wrapping_add(hh);
    }

    let mut hex = String::with_capacity(64);
    for word in h {
        use std::fmt::Write as _;
        let _ = write!(hex, "{word:08x}");
    }
    hex
}

struct MockReleaseServer {
    port: u16,
    stop: Arc<AtomicBool>,
    handle: Option<thread::JoinHandle<()>>,
}

impl MockReleaseServer {
    fn start(routes: HashMap<String, (u16, Vec<u8>)>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind mock release HTTP server");
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = Arc::clone(&stop);

        let handle = thread::spawn(move || {
            for stream_res in listener.incoming() {
                if stop_bg.load(Ordering::Acquire) {
                    break;
                }
                let Ok(mut stream) = stream_res else {
                    continue;
                };
                let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                let mut buf = [0u8; 2048];
                let n = stream.read(&mut buf).unwrap_or(0);
                if n == 0 {
                    continue;
                }
                let req = String::from_utf8_lossy(&buf[..n]);
                let raw_target = req
                    .lines()
                    .next()
                    .and_then(|l| l.split_whitespace().nth(1))
                    .unwrap_or("/");
                let path = raw_target.split('?').next().unwrap_or("/");
                let (status, body) = routes
                    .get(path)
                    .cloned()
                    .unwrap_or_else(|| (404, b"Not Found".to_vec()));
                let reason = if status == 200 { "OK" } else { "Not Found" };
                let hdr = format!(
                    "HTTP/1.1 {status} {reason}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n",
                    body.len()
                );
                let _ = stream.write_all(hdr.as_bytes());
                let _ = stream.write_all(&body);
            }
        });

        Self {
            port,
            stop,
            handle: Some(handle),
        }
    }

    fn base_url(&self) -> String {
        format!("http://127.0.0.1:{}", self.port)
    }
}

impl Drop for MockReleaseServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Release);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(h) = self.handle.take() {
            let _ = h.join();
        }
    }
}

#[test]
fn installer_script_sha256_fail_closed_and_404_fallback() {
    assert_eq!(
        sha256_hex(b"abc"),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );

    #[cfg(all(target_os = "linux", target_arch = "x86_64"))]
    let target_info: Option<(&str, &str)> = Some(("linux-x86_64", ""));
    #[cfg(all(target_os = "macos", target_arch = "aarch64"))]
    let target_info: Option<(&str, &str)> = Some(("macos-arm64", ""));
    #[cfg(all(target_os = "macos", target_arch = "x86_64"))]
    let target_info: Option<(&str, &str)> = Some(("macos-x86_64", ""));
    #[cfg(all(target_os = "windows", target_arch = "x86_64"))]
    let target_info: Option<(&str, &str)> = Some(("windows-x86_64", ".exe"));
    #[cfg(not(any(
        all(target_os = "linux", target_arch = "x86_64"),
        all(target_os = "macos", target_arch = "aarch64"),
        all(target_os = "macos", target_arch = "x86_64"),
        all(target_os = "windows", target_arch = "x86_64"),
    )))]
    let target_info: Option<(&str, &str)> = None;

    let Some((slug, ext)) = target_info else {
        return;
    };

    let cli_asset = format!("agy-theme-{slug}{ext}");
    let daemon_asset = format!("agy-theme-daemon-{slug}{ext}");
    let cli_payload = b"#!/bin/sh\necho MOCK_PREBUILT_CLI_PAYLOAD_V1\n".to_vec();
    let daemon_payload = b"#!/bin/sh\necho MOCK_PREBUILT_DAEMON_PAYLOAD_V1\n".to_vec();
    let cli_hash = sha256_hex(&cli_payload);
    let daemon_hash = sha256_hex(&daemon_payload);

    let run_case = |routes: HashMap<String, (u16, Vec<u8>)>, case_name: &str| {
        let srv = MockReleaseServer::start(routes);
        let root_guard = TempDirGuard::new(&format!("agy_inst_{case_name} with space"));
        let fake_repo = root_guard.path().join("repo dir");
        let scripts_dir = fake_repo.join("scripts");
        let stub_bin = root_guard.path().join("stub_bin");
        let isolated_home = root_guard.path().join("isolated_home");
        fs::create_dir_all(&scripts_dir).expect("create fake scripts dir");
        fs::create_dir_all(&stub_bin).expect("create stub_bin dir");
        fs::create_dir_all(&isolated_home).expect("create isolated home dir");

        #[cfg(unix)]
        let output = {
            use std::os::unix::fs::PermissionsExt;
            let script_dst = scripts_dir.join("install-unix.sh");
            fs::copy(repo_root().join("scripts").join("install-unix.sh"), &script_dst)
                .expect("copy install-unix.sh");
            fs::set_permissions(&script_dst, fs::Permissions::from_mode(0o755))
                .expect("chmod install-unix.sh");

            let stub_cargo = stub_bin.join("cargo");
            fs::write(
                &stub_cargo,
                "#!/bin/sh\nmkdir -p target/release\nprintf 'STUB_CARGO_CLI' > target/release/agy-theme\nprintf 'STUB_CARGO_DAEMON' > target/release/agy-theme-daemon\nchmod +x target/release/agy-theme target/release/agy-theme-daemon\n",
            )
            .expect("write stub cargo");
            fs::set_permissions(&stub_cargo, fs::Permissions::from_mode(0o755))
                .expect("chmod stub cargo");

            let base_path = std::env::var("PATH").unwrap_or_else(|_| "/usr/bin:/bin".into());
            let test_path = format!("{}:{base_path}", stub_bin.display());

            Command::new("bash")
                .arg(&script_dst)
                .arg("--ensure-binaries-only")
                .env("AGY_RELEASE_BASE_URL", srv.base_url())
                .env("HOME", &isolated_home)
                .env("PATH", test_path)
                .env_remove("AGY_BUILD_FROM_SOURCE")
                .output()
                .expect("run install-unix.sh --ensure-binaries-only")
        };

        #[cfg(windows)]
        let output = {
            let script_dst = scripts_dir.join("install-win.ps1");
            fs::copy(repo_root().join("scripts").join("install-win.ps1"), &script_dst)
                .expect("copy install-win.ps1");

            let stub_cargo = stub_bin.join("cargo.cmd");
            fs::write(
                &stub_cargo,
                "@echo off\r\nif not exist target\\release mkdir target\\release\r\n<nul set /p =STUB_CARGO_CLI> target\\release\\agy-theme.exe\r\n<nul set /p =STUB_CARGO_DAEMON> target\\release\\agy-theme-daemon.exe\r\nexit /b 0\r\n",
            )
            .expect("write stub cargo.cmd");

            let base_path = std::env::var("PATH").unwrap_or_default();
            let test_path = format!("{};{base_path}", stub_bin.display());

            Command::new("powershell")
                .args([
                    "-NoProfile",
                    "-NonInteractive",
                    "-ExecutionPolicy",
                    "Bypass",
                    "-File",
                ])
                .arg(&script_dst)
                .arg("-EnsureBinariesOnly")
                .env("AGY_RELEASE_BASE_URL", srv.base_url())
                .env("USERPROFILE", &isolated_home)
                .env("PATH", test_path)
                .env_remove("AGY_BUILD_FROM_SOURCE")
                .output()
                .expect("run install-win.ps1 -EnsureBinariesOnly")
        };

        let combined = format!(
            "{}\n{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        );
        let cli_out = fake_repo.join("target").join("release").join(format!("agy-theme{ext}"));
        let daemon_out = fake_repo
            .join("target")
            .join("release")
            .join(format!("agy-theme-daemon{ext}"));
        (root_guard, output.status.success(), combined, cli_out, daemon_out)
    };

    // Case 1: Valid SHA256 -> exit 0, exact bytes installed & executable
    {
        let manifest = format!("{cli_hash}  {cli_asset}\n{daemon_hash}  {daemon_asset}\n");
        let mut routes = HashMap::new();
        routes.insert("/SHA256SUMS.txt".into(), (200, manifest.into_bytes()));
        routes.insert(format!("/{cli_asset}"), (200, cli_payload.clone()));
        routes.insert(format!("/{daemon_asset}"), (200, daemon_payload.clone()));

        let (_guard, ok, out, cli_out, daemon_out) = run_case(routes, "valid");
        assert!(ok, "Valid SHA256 case must succeed. Output:\n{out}");
        assert_eq!(fs::read(&cli_out).expect("read installed cli"), cli_payload);
        assert_eq!(
            fs::read(&daemon_out).expect("read installed daemon"),
            daemon_payload
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_ne!(fs::metadata(&cli_out).unwrap().permissions().mode() & 0o111, 0);
            assert_ne!(
                fs::metadata(&daemon_out).unwrap().permissions().mode() & 0o111,
                0
            );
        }
    }

    // Case 2: Tampered SHA256 -> fail-closed with SECURITY ERROR, target/release untouched
    {
        let flipped_first = if cli_hash.starts_with('0') { '1' } else { '0' };
        let bad_hash = format!("{flipped_first}{}", &cli_hash[1..]);
        let manifest = format!("{bad_hash}  {cli_asset}\n{daemon_hash}  {daemon_asset}\n");
        let mut routes = HashMap::new();
        routes.insert("/SHA256SUMS.txt".into(), (200, manifest.into_bytes()));
        routes.insert(format!("/{cli_asset}"), (200, cli_payload.clone()));
        routes.insert(format!("/{daemon_asset}"), (200, daemon_payload.clone()));

        let (_guard, ok, out, cli_out, daemon_out) = run_case(routes, "tampered");
        assert!(!ok, "Tampered SHA256 must fail-closed. Output:\n{out}");
        assert!(
            out.contains("SECURITY ERROR"),
            "Tampered SHA256 must print SECURITY ERROR. Output:\n{out}"
        );
        assert!(!cli_out.exists(), "target/release cli must not be written on mismatch");
        assert!(
            !daemon_out.exists(),
            "target/release daemon must not be written on mismatch"
        );
    }

    // Case 3: Missing manifest entry -> fail-closed with SECURITY ERROR, target/release untouched
    {
        let manifest = format!("{cli_hash}  {cli_asset}\n");
        let mut routes = HashMap::new();
        routes.insert("/SHA256SUMS.txt".into(), (200, manifest.into_bytes()));
        routes.insert(format!("/{cli_asset}"), (200, cli_payload.clone()));
        routes.insert(format!("/{daemon_asset}"), (200, daemon_payload.clone()));

        let (_guard, ok, out, cli_out, daemon_out) = run_case(routes, "missing");
        assert!(!ok, "Missing manifest entry must fail-closed. Output:\n{out}");
        assert!(
            out.contains("SECURITY ERROR"),
            "Missing manifest entry must print SECURITY ERROR. Output:\n{out}"
        );
        assert!(!cli_out.exists());
        assert!(!daemon_out.exists());
    }

    // Case 4: HTTP 404 -> falls back cleanly to stub cargo build --release
    {
        let routes = HashMap::new();
        let (_guard, ok, out, cli_out, daemon_out) = run_case(routes, "fallback404");
        assert!(ok, "HTTP 404 must fall back to stub cargo. Output:\n{out}");
        assert_eq!(fs::read(&cli_out).expect("read stub cli"), b"STUB_CARGO_CLI");
        assert_eq!(
            fs::read(&daemon_out).expect("read stub daemon"),
            b"STUB_CARGO_DAEMON"
        );
    }
}

#[cfg(unix)]
#[test]
fn unix_installer_zero_args_is_bash32_set_u_safe() {
    use std::os::unix::fs::PermissionsExt;

    let script_src = repo_root().join("scripts").join("install-unix.sh");
    let script_text = fs::read_to_string(&script_src).expect("read install-unix.sh");
    assert!(
        !script_text.contains(r#"for arg in "$@""#),
        "install-unix.sh must not use `for arg in \"$@\"` (breaks macOS Bash 3.2 under `set -u`)"
    );

    let root_guard = TempDirGuard::new("agy_unix_zero_args with space");
    let fake_repo = root_guard.path().join("repo dir");
    let scripts_dir = fake_repo.join("scripts");
    let release_dir = fake_repo.join("target").join("release");
    fs::create_dir_all(&scripts_dir).expect("create scripts dir");
    fs::create_dir_all(&release_dir).expect("create target/release dir");

    let script_dst = scripts_dir.join("install-unix.sh");
    fs::copy(&script_src, &script_dst).expect("copy install-unix.sh");
    fs::set_permissions(&script_dst, fs::Permissions::from_mode(0o755))
        .expect("chmod install-unix.sh");

    let stub_cli = release_dir.join("agy-theme");
    let stub_daemon = release_dir.join("agy-theme-daemon");
    fs::write(&stub_cli, "#!/bin/sh\nprintf 'STUB_INVOKED:%s\\n' \"$*\"\n")
        .expect("write stub agy-theme");
    fs::write(&stub_daemon, "#!/bin/sh\nexit 0\n").expect("write stub agy-theme-daemon");
    fs::set_permissions(&stub_cli, fs::Permissions::from_mode(0o755))
        .expect("chmod stub agy-theme");
    fs::set_permissions(&stub_daemon, fs::Permissions::from_mode(0o755))
        .expect("chmod stub agy-theme-daemon");

    let output = Command::new("bash")
        .arg(&script_dst)
        .env_remove("AGY_BUILD_FROM_SOURCE")
        .output()
        .expect("run install-unix.sh with 0 arguments");

    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "0-arg install-unix.sh must succeed without unbound variable.\nstdout:\n{stdout}\nstderr:\n{stderr}"
    );
    assert!(
        !stderr.to_ascii_lowercase().contains("unbound variable"),
        "stderr must not contain unbound variable error:\n{stderr}"
    );
    let expected_line = format!("STUB_INVOKED:--root {} install", fake_repo.display());
    assert_eq!(stdout.trim(), expected_line);
}
