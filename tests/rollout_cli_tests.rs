use canvas_contracts::{
    artifact::hash::hash_bytes_prefixed,
    compiler::Compiler,
    config::Config,
    deployment::{RolloutState, ROLLOUT_RECEIPT_SCHEMA, ROLLOUT_STATE_SCHEMA},
    types::VisualGraph,
};
use serde_json::Value;
use std::{
    io::{ErrorKind, Read, Write},
    net::TcpListener,
    path::{Path, PathBuf},
    process::{Command, Output, Stdio},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

const DEPLOY_KEY_ENV: &str = "CANVAS_TEST_ROLLOUT_DEPLOY_KEY";
const TEST_PRIVATE_KEY: &str = "0303030303030303030303030303030303030303030303030303030303030303";

fn fixture_path(name: &str) -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("tests")
        .join("fixtures")
        .join(name)
}

fn run_cli(cwd: &Path, config: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(cwd)
        .arg("--config")
        .arg(config)
        .args(args)
        .output()
        .expect("canvas-contracts runs")
}

fn assert_success(output: &Output, operation: &str) {
    assert!(
        output.status.success(),
        "{operation} failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn rollout_cli_persists_state_and_rejects_invalid_switches_atomically() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config.toml");
    let state = temp.path().join("rollouts").join("state.json");
    let state_arg = state.to_str().unwrap();

    let create = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "create",
            "--id",
            "canary",
            "--name",
            "Canary CLI",
            "--mode",
            "canary",
            "--replicas",
            "2",
            "--min-replicas",
            "1",
            "--max-replicas",
            "4",
            "--state",
            state_arg,
            "--json",
        ],
    );
    assert_success(&create, "rollout create");
    let rollout: Value = serde_json::from_slice(&create.stdout).unwrap();
    assert_eq!(rollout["schema_version"], "canvas.rollout.v1");
    assert_eq!(rollout["id"], "canary");
    assert_eq!(rollout["mode"], "canary");
    assert_eq!(rollout["active_slot"], "stable");
    assert_eq!(rollout["config"]["replicas"], 2);
    assert_eq!(rollout["config"]["scaling"]["min_replicas"], 1);
    assert_eq!(rollout["config"]["scaling"]["max_replicas"], 4);
    assert_eq!(rollout["traffic_split"]["stable_percentage"], 100.0);
    assert_eq!(rollout["traffic_split"]["canary_percentage"], 0.0);
    assert!(rollout["slots"].as_object().unwrap().is_empty());

    let persisted: RolloutState =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(persisted.schema_version, ROLLOUT_STATE_SCHEMA);
    assert_eq!(persisted.rollouts.len(), 1);
    assert_eq!(persisted.rollouts[0].id, "canary");
    let unchanged = std::fs::read(&state).unwrap();

    let activate = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "activate",
            "--id",
            "canary",
            "--slot",
            "canary",
            "--state",
            state_arg,
        ],
    );
    assert!(!activate.status.success());
    assert!(
        String::from_utf8_lossy(&activate.stderr).contains("before it is deployed"),
        "{}",
        String::from_utf8_lossy(&activate.stderr)
    );
    assert_eq!(std::fs::read(&state).unwrap(), unchanged);

    let rollback = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "rollback",
            "--id",
            "canary",
            "--state",
            state_arg,
        ],
    );
    assert!(!rollback.status.success());
    assert!(String::from_utf8_lossy(&rollback.stderr).contains("not deployed"));
    assert_eq!(std::fs::read(&state).unwrap(), unchanged);

    let split = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "split",
            "--id",
            "canary",
            "--stable",
            "80",
            "--canary",
            "20",
            "--state",
            state_arg,
        ],
    );
    assert!(!split.status.success());
    assert!(String::from_utf8_lossy(&split.stderr).contains("before it is deployed"));
    assert_eq!(std::fs::read(&state).unwrap(), unchanged);

    let duplicate = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "create",
            "--id",
            "canary",
            "--name",
            "Duplicate",
            "--mode",
            "canary",
            "--state",
            state_arg,
        ],
    );
    assert!(!duplicate.status.success());
    assert!(String::from_utf8_lossy(&duplicate.stderr).contains("already exists"));
    assert_eq!(std::fs::read(&state).unwrap(), unchanged);

    let invalid_bounds = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "create",
            "--id",
            "bad",
            "--name",
            "Bad Bounds",
            "--mode",
            "blue-green",
            "--replicas",
            "3",
            "--min-replicas",
            "1",
            "--max-replicas",
            "2",
            "--state",
            state_arg,
        ],
    );
    assert!(!invalid_bounds.status.success());
    assert_eq!(std::fs::read(&state).unwrap(), unchanged);

    let list = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "list",
            "--state",
            state_arg,
            "--json",
        ],
    );
    assert_success(&list, "rollout list");
    let listed: Value = serde_json::from_slice(&list.stdout).unwrap();
    assert_eq!(listed.as_array().unwrap().len(), 1);
    assert_eq!(listed[0]["id"], "canary");

    let show = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "show",
            "--id",
            "canary",
            "--state",
            state_arg,
            "--json",
        ],
    );
    assert_success(&show, "rollout show");
    let shown: Value = serde_json::from_slice(&show.stdout).unwrap();
    assert_eq!(shown["id"], "canary");
    assert_eq!(shown["active_slot"], "stable");

    let create_blue_green = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "create",
            "--id",
            "bg",
            "--name",
            "Blue Green CLI",
            "--mode",
            "blue-green",
            "--replicas",
            "3",
            "--min-replicas",
            "1",
            "--max-replicas",
            "5",
            "--state",
            state_arg,
        ],
    );
    assert_success(&create_blue_green, "blue-green rollout create");
    assert!(String::from_utf8_lossy(&create_blue_green.stdout).contains("active slot: blue"));

    let list = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "list",
            "--state",
            state_arg,
            "--json",
        ],
    );
    assert_success(&list, "rollout list after second create");
    let listed: Value = serde_json::from_slice(&list.stdout).unwrap();
    let ids: Vec<&str> = listed
        .as_array()
        .unwrap()
        .iter()
        .map(|rollout| rollout["id"].as_str().unwrap())
        .collect();
    assert_eq!(ids, vec!["bg", "canary"]);

    let missing = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "show",
            "--id",
            "missing",
            "--state",
            state_arg,
        ],
    );
    assert!(!missing.status.success());
    assert!(String::from_utf8_lossy(&missing.stderr).contains("not found"));

    std::fs::write(
        &state,
        r#"{"schema_version":"canvas.rollout-state.v0","rollouts":[]}"#,
    )
    .unwrap();
    let corrupt = run_cli(
        temp.path(),
        &config,
        &["deployment", "rollout", "list", "--state", state_arg],
    );
    assert!(!corrupt.status.success());
    assert!(
        String::from_utf8_lossy(&corrupt.stderr).contains("Unsupported rollout state schema"),
        "{}",
        String::from_utf8_lossy(&corrupt.stderr)
    );
}

fn read_http_request(stream: &mut std::net::TcpStream) -> Vec<u8> {
    let mut buffer = Vec::new();
    let mut chunk = [0u8; 4096];
    loop {
        match stream.read(&mut chunk) {
            Ok(0) => break,
            Ok(n) => {
                buffer.extend_from_slice(&chunk[..n]);
                if let Some(header_end) = buffer.windows(4).position(|window| window == b"\r\n\r\n")
                {
                    let headers =
                        String::from_utf8_lossy(&buffer[..header_end]).to_ascii_lowercase();
                    let content_length = headers
                        .lines()
                        .find_map(|line| {
                            line.strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    if buffer.len() >= header_end + 4 + content_length {
                        break;
                    }
                }
            }
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(error) => panic!("failed to read deploy request: {error}"),
        }
        assert!(buffer.len() < 2 * 1024 * 1024, "deploy request too large");
    }
    buffer
}

fn write_json_response(stream: &mut std::net::TcpStream, status: &str, body: &str) {
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
        body.len(),
        body
    );
    stream.write_all(response.as_bytes()).unwrap();
    stream.flush().unwrap();
}

const SUBMIT: &str = "POST /api/v1/transactions ";

/// Hex hash of a submitted transaction (its JSON `hash` byte array).
fn submitted_hash(request: &str) -> String {
    let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
    let json: Value = serde_json::from_str(body).unwrap();
    let bytes: Vec<u8> = serde_json::from_value(json["hash"].clone()).unwrap();
    hex::encode(bytes)
}

/// Answers the fake node's reads: unknown accounts (nonce 0) and receipts
/// of submitted deploys, which carry the contract id assigned to each hash.
/// Returns `None` for anything else.
fn fake_node_read(text: &str, ids_by_hash: &[(String, String)]) -> Option<(String, String)> {
    if text.starts_with("GET /api/v1/accounts/") {
        return Some(("404 Not Found".into(), r#"{"error":"not found"}"#.into()));
    }
    let path = text.strip_prefix("GET /api/v1/transactions/")?;
    let hash = path.split('/').next()?;
    let Some((_, id)) = ids_by_hash.iter().find(|(h, _)| h == hash) else {
        return Some(("404 Not Found".into(), r#"{"error":"pending"}"#.into()));
    };
    let receipt = serde_json::json!({
        "success": true,
        "gas_used": 1234,
        "block_height": 7,
        "contract_address": {"id": hex::decode(id).unwrap()},
        "error_message": null,
    });
    Some(("200 OK".into(), receipt.to_string()))
}

/// A fake BaaLS node that accepts signed deploy transactions and serves
/// their receipts, assigning `contract_ids` in submission order. Stops once
/// every deploy's receipt has been served.
fn serve_mock_deploys(contract_ids: Vec<String>) -> (String, thread::JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        let mut ids_by_hash: Vec<(String, String)> = Vec::new();
        let mut receipts = 0usize;
        let deadline = Instant::now() + Duration::from_secs(20);
        while receipts < contract_ids.len() && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let request = read_http_request(&mut stream);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    let (status, body) = if text.starts_with(SUBMIT) {
                        let hash = submitted_hash(&text);
                        ids_by_hash.push((hash.clone(), contract_ids[ids_by_hash.len()].clone()));
                        (
                            "200 OK".to_string(),
                            format!(r#"{{"status":"ok","tx_hash":"{hash}"}}"#),
                        )
                    } else if let Some((status, body)) = fake_node_read(&text, &ids_by_hash) {
                        if status.starts_with("200") {
                            receipts += 1;
                        }
                        (status, body)
                    } else {
                        (
                            "404 Not Found".to_string(),
                            r#"{"error":"unexpected test request"}"#.to_string(),
                        )
                    };
                    write_json_response(&mut stream, &status, &body);
                    requests.push(text);
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("deploy test server accept failed: {error}"),
            }
        }
        requests
    });
    (format!("http://{address}"), handle)
}

/// Like `serve_mock_deploys`, but holds the response to the first deploy
/// submission until the returned sender fires, and reports each submission
/// through a channel. The accept loop keeps running while the first is held,
/// so a second deployment that bypassed the rollout state lock would reach
/// the server early.
fn serve_held_first_deploy(
    contract_ids: Vec<String>,
) -> (
    String,
    mpsc::Receiver<usize>,
    mpsc::Sender<()>,
    thread::JoinHandle<Vec<String>>,
) {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    listener.set_nonblocking(true).unwrap();
    let address = listener.local_addr().unwrap();
    let (arrival_tx, arrival_rx) = mpsc::channel();
    let (release_tx, release_rx) = mpsc::channel();
    let handle = thread::spawn(move || {
        let mut requests = Vec::new();
        let mut ids_by_hash: Vec<(String, String)> = Vec::new();
        let mut receipts = 0usize;
        let mut first_worker = None;
        let mut release_rx = Some(release_rx);
        let deadline = Instant::now() + Duration::from_secs(25);
        while receipts < contract_ids.len() && Instant::now() < deadline {
            match listener.accept() {
                Ok((mut stream, _)) => {
                    stream.set_nonblocking(false).unwrap();
                    stream
                        .set_read_timeout(Some(Duration::from_secs(5)))
                        .unwrap();
                    let request = read_http_request(&mut stream);
                    let text = String::from_utf8_lossy(&request).into_owned();
                    if text.starts_with(SUBMIT) {
                        let index = ids_by_hash.len();
                        let hash = submitted_hash(&text);
                        ids_by_hash.push((hash.clone(), contract_ids[index].clone()));
                        arrival_tx.send(index).unwrap();
                        requests.push(text);
                        let body = format!(r#"{{"status":"ok","tx_hash":"{hash}"}}"#);
                        if index == 0 {
                            let release = release_rx
                                .take()
                                .expect("first deploy holds the release receiver");
                            first_worker = Some(thread::spawn(move || {
                                let _ = release.recv_timeout(Duration::from_secs(20));
                                write_json_response(&mut stream, "200 OK", &body);
                            }));
                        } else {
                            write_json_response(&mut stream, "200 OK", &body);
                        }
                    } else {
                        let (status, body) = fake_node_read(&text, &ids_by_hash).unwrap_or((
                            "404 Not Found".to_string(),
                            r#"{"error":"unexpected test request"}"#.to_string(),
                        ));
                        if status.starts_with("200") {
                            receipts += 1;
                        }
                        write_json_response(&mut stream, &status, &body);
                        requests.push(text);
                    }
                }
                Err(error) if error.kind() == ErrorKind::WouldBlock => {
                    thread::sleep(Duration::from_millis(10))
                }
                Err(error) => panic!("held deploy test server accept failed: {error}"),
            }
        }
        if let Some(worker) = first_worker {
            worker.join().unwrap();
        }
        requests
    });
    (format!("http://{address}"), arrival_rx, release_tx, handle)
}

#[test]
fn deploy_records_the_node_it_used_even_with_a_config_file() {
    let contract_id = "7".repeat(64);
    let (node_url, server) = serve_mock_deploys(vec![contract_id.clone()]);
    let temp = tempfile::tempdir().unwrap();
    // An existing config file pointing elsewhere: the environment wins.
    let config = temp.path().join("config.toml");
    let mut file = canvas_contracts::config::Config::default();
    file.baals.node_url = "http://127.0.0.1:1".to_string();
    file.save_to_file(&config).unwrap();

    let out = temp.path().join("bundle");
    let build = run_cli(
        temp.path(),
        &config,
        &[
            "artifact",
            "build",
            "--input",
            fixture_path("storage_rw.json").to_str().unwrap(),
            "--out",
            out.to_str().unwrap(),
        ],
    );
    assert_success(&build, "artifact build");
    let manifest = out.join("canvas.contract.json");
    let key = temp.path().join("deployer.key");
    std::fs::write(&key, TEST_PRIVATE_KEY).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600)).unwrap();
    }
    let deploy = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", format!("{node_url}/"))
        .arg("--config")
        .arg(&config)
        .args([
            "deploy",
            "--manifest",
            manifest.to_str().unwrap(),
            "--key",
            key.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_success(&deploy, "deploy --manifest");
    server.join().unwrap();

    let receipt: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&manifest).unwrap()).unwrap();
    assert_eq!(receipt["deployment"]["network"], node_url);
    assert_eq!(receipt["deployment"]["contract_id"], contract_id);
    assert_eq!(
        receipt["deployment"]["transaction_hash"]
            .as_str()
            .unwrap()
            .len(),
        64
    );
    // The override was not written into the config file.
    let saved = std::fs::read_to_string(&config).unwrap();
    assert!(!saved.contains(&node_url), "{saved}");
}

#[test]
fn rollout_cli_deploys_via_http_baals_persists_receipts_and_switches_slots() {
    let first_id = "1".repeat(64);
    let second_id = "2".repeat(64);
    let (node_url, server) = serve_mock_deploys(vec![first_id.clone(), second_id.clone()]);
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config.toml");
    let state = temp.path().join("rollout-state.json");
    let state_arg = state.to_str().unwrap();
    let graph_path = fixture_path("simple_arithmetic.json");
    let graph_path_arg = graph_path.to_str().unwrap();

    let create = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", &node_url)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "create",
            "--id",
            "bg",
            "--name",
            "HTTP Rollout",
            "--mode",
            "blue-green",
            "--replicas",
            "2",
            "--min-replicas",
            "1",
            "--max-replicas",
            "4",
            "--state",
            state_arg,
            "--json",
        ])
        .output()
        .unwrap();
    assert_success(&create, "rollout create with live HTTP config");

    let deploy_blue = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", &node_url)
        .env(DEPLOY_KEY_ENV, TEST_PRIVATE_KEY)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "deploy",
            "--id",
            "bg",
            "--slot",
            "blue",
            "--input",
            graph_path_arg,
            "--args",
            r#"{"arg":1}"#,
            "--key-env",
            DEPLOY_KEY_ENV,
            "--state",
            state_arg,
            "--json",
        ])
        .output()
        .unwrap();
    assert_success(&deploy_blue, "deploy blue slot");
    let blue: Value = serde_json::from_slice(&deploy_blue.stdout).unwrap();
    let graph: VisualGraph =
        serde_json::from_str(&std::fs::read_to_string(&graph_path).unwrap()).unwrap();
    let expected = Compiler::new(&Config::default())
        .unwrap()
        .compile_with_coreir(&graph)
        .unwrap();
    assert_eq!(
        expected.metadata.get("backend").map(String::as_str),
        Some("coreir")
    );
    let expected_wasm = expected.wasm_bytes.clone();
    assert_eq!(blue["schema_version"], ROLLOUT_RECEIPT_SCHEMA);
    assert_eq!(blue["rollout_id"], "bg");
    assert_eq!(blue["slot"], "blue");
    assert_eq!(blue["backend"], "baals");
    assert_eq!(blue["graph_name"], graph.name);
    assert_eq!(blue["contract_id"], first_id);
    // Deploys are signed transactions, so receipts carry the real hash
    // and block.
    assert_eq!(blue["transaction_hash"].as_str().unwrap().len(), 64);
    assert_eq!(blue["block_height"], 7);
    assert_eq!(blue["wasm_hash"], hash_bytes_prefixed(&expected_wasm));
    assert_eq!(blue["wasm_size_bytes"], expected_wasm.len());
    assert_eq!(blue["compiler_backend"], "coreir");
    assert_eq!(
        blue["core_ir_hash"].as_str(),
        expected.metadata.get("core_ir_hash").map(String::as_str)
    );
    let core_ir_hash = blue["core_ir_hash"].as_str().unwrap();
    assert_eq!(core_ir_hash.len(), "sha256:".len() + 64);
    assert!(core_ir_hash.starts_with("sha256:"));
    assert_eq!(blue["gas_used"], 1234);
    assert!(blue["deployed_at"].as_u64().unwrap() > 0);

    let deploy_green = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", &node_url)
        .env(DEPLOY_KEY_ENV, TEST_PRIVATE_KEY)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "deploy",
            "--id",
            "bg",
            "--slot",
            "green",
            "--input",
            graph_path_arg,
            "--key-env",
            DEPLOY_KEY_ENV,
            "--state",
            state_arg,
            "--json",
        ])
        .output()
        .unwrap();
    assert_success(&deploy_green, "deploy green slot");
    let green: Value = serde_json::from_slice(&deploy_green.stdout).unwrap();
    assert_eq!(green["slot"], "green");
    assert_eq!(green["contract_id"], second_id);

    let persisted: RolloutState =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    assert_eq!(persisted.schema_version, ROLLOUT_STATE_SCHEMA);
    assert_eq!(persisted.rollouts.len(), 1);
    let rollout = &persisted.rollouts[0];
    assert_eq!(
        rollout.active_slot,
        canvas_contracts::deployment::RolloutSlot::Blue
    );
    assert_eq!(rollout.slots.len(), 2);
    assert_eq!(
        rollout.slots["blue"].contract_id, first_id,
        "persisted receipt keeps the backend contract id"
    );
    assert_eq!(rollout.slots["green"].contract_id, second_id);
    assert!(!std::fs::read_to_string(&state)
        .unwrap()
        .contains(TEST_PRIVATE_KEY));

    let activate = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "activate",
            "--id",
            "bg",
            "--slot",
            "green",
            "--state",
            state_arg,
            "--json",
        ])
        .output()
        .unwrap();
    assert_success(&activate, "activate green slot");
    let activated: Value = serde_json::from_slice(&activate.stdout).unwrap();
    assert_eq!(activated["active_slot"], "green");

    let rollback = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "rollback",
            "--id",
            "bg",
            "--state",
            state_arg,
            "--json",
        ],
    );
    assert_success(&rollback, "rollback to blue slot");
    let rolled_back: Value = serde_json::from_slice(&rollback.stdout).unwrap();
    assert_eq!(rolled_back["active_slot"], "blue");

    let invalid_slot = run_cli(
        temp.path(),
        &config,
        &[
            "deployment",
            "rollout",
            "activate",
            "--id",
            "bg",
            "--slot",
            "canary",
            "--state",
            state_arg,
        ],
    );
    assert!(!invalid_slot.status.success());
    assert!(
        String::from_utf8_lossy(&invalid_slot.stderr).contains("not valid for a BlueGreen rollout")
    );

    let requests = server.join().unwrap();
    let deploy_requests: Vec<&String> = requests
        .iter()
        .filter(|request| request.starts_with(SUBMIT))
        .collect();
    assert_eq!(deploy_requests.len(), 2);
    for request in deploy_requests {
        let lower = request.to_ascii_lowercase();
        assert!(
            !lower.contains("\r\nauthorization:"),
            "signed transactions carry no admin token"
        );
        let body = &request[request.find("\r\n\r\n").unwrap() + 4..];
        let json: Value = serde_json::from_str(body).unwrap();
        let wasm: Vec<u8> =
            serde_json::from_value(json["payload"]["ContractDeploy"]["wasm_bytes"].clone())
                .unwrap();
        assert_eq!(wasm, expected_wasm);
        assert_eq!(json["sender"].as_array().unwrap().len(), 32);
        assert_eq!(json["recipient"]["Wallet"], json["sender"]);
        assert_eq!(json["signature"].as_array().unwrap().len(), 64);
    }
}

#[test]
fn rollout_cli_serializes_concurrent_deploys_and_preserves_both_receipts() {
    let first_id = "a".repeat(64);
    let second_id = "b".repeat(64);
    let (node_url, arrivals, release_first, server) =
        serve_held_first_deploy(vec![first_id.clone(), second_id.clone()]);
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config.toml");
    let state = temp.path().join("rollout-state.json");
    let state_arg = state.to_str().unwrap();
    let graph_path = fixture_path("simple_arithmetic.json");
    let graph_arg = graph_path.to_str().unwrap();

    let create = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", &node_url)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "create",
            "--id",
            "locked",
            "--name",
            "Locked Rollout",
            "--mode",
            "blue-green",
            "--state",
            state_arg,
        ])
        .output()
        .unwrap();
    assert_success(&create, "create rollout for concurrent deploy test");

    let blue = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", &node_url)
        .env(DEPLOY_KEY_ENV, TEST_PRIVATE_KEY)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "deploy",
            "--id",
            "locked",
            "--slot",
            "blue",
            "--input",
            graph_arg,
            "--key-env",
            DEPLOY_KEY_ENV,
            "--state",
            state_arg,
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    assert_eq!(
        arrivals
            .recv_timeout(Duration::from_secs(20))
            .expect("blue deploy reached the mock node"),
        0
    );

    let mut green = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", &node_url)
        .env(DEPLOY_KEY_ENV, TEST_PRIVATE_KEY)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "deploy",
            "--id",
            "locked",
            "--slot",
            "green",
            "--input",
            graph_arg,
            "--key-env",
            DEPLOY_KEY_ENV,
            "--state",
            state_arg,
            "--json",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();

    let wait_until = Instant::now() + Duration::from_secs(2);
    let mut exited_early = None;
    while Instant::now() < wait_until {
        if let Some(status) = green.try_wait().unwrap() {
            exited_early = Some(status);
            break;
        }
        thread::sleep(Duration::from_millis(50));
    }
    assert!(
        exited_early.is_none(),
        "second deploy must wait for the rollout state lock; exited early with {exited_early:?}"
    );
    assert!(
        arrivals.try_recv().is_err(),
        "second deploy reached the node while the first held the rollout state lock"
    );

    release_first.send(()).unwrap();
    let blue_output = blue.wait_with_output().unwrap();
    assert_success(&blue_output, "concurrent blue deploy");
    let green_output = green.wait_with_output().unwrap();
    assert_success(&green_output, "concurrent green deploy");

    let persisted: RolloutState =
        serde_json::from_str(&std::fs::read_to_string(&state).unwrap()).unwrap();
    let rollout = &persisted.rollouts[0];
    assert_eq!(rollout.slots.len(), 2);
    assert_eq!(rollout.slots["blue"].contract_id, first_id);
    assert_eq!(rollout.slots["green"].contract_id, second_id);
    assert_eq!(
        rollout.slots["blue"].slot,
        canvas_contracts::deployment::RolloutSlot::Blue
    );
    assert_eq!(
        rollout.slots["green"].slot,
        canvas_contracts::deployment::RolloutSlot::Green
    );

    let second_arrival = arrivals
        .recv_timeout(Duration::from_secs(5))
        .expect("green deploy reached the node after the lock was released");
    assert_eq!(second_arrival, 1);
    let requests = server.join().unwrap();
    let deploy_requests = requests
        .iter()
        .filter(|request| request.starts_with(SUBMIT))
        .count();
    assert_eq!(deploy_requests, 2);
}

#[test]
fn rollout_cli_refuses_mock_deploy_and_leaves_the_state_file_unchanged() {
    let temp = tempfile::tempdir().unwrap();
    let config = temp.path().join("config.toml");
    let state = temp.path().join("rollout-state.json");
    let state_arg = state.to_str().unwrap();
    let graph_path = fixture_path("simple_arithmetic.json");

    let create = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", "mock")
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "create",
            "--id",
            "mock-rollout",
            "--name",
            "Mock Refusal",
            "--mode",
            "blue-green",
            "--state",
            state_arg,
        ])
        .output()
        .unwrap();
    assert_success(&create, "create rollout with mock config");
    let before = std::fs::read(&state).unwrap();
    let persisted: RolloutState = serde_json::from_slice(&before).unwrap();
    assert!(persisted.rollouts[0].slots.is_empty());

    let deploy = Command::new(env!("CARGO_BIN_EXE_canvas-contracts"))
        .current_dir(temp.path())
        .env("CANVAS_BAALS_NODE_URL", "mock")
        .env(DEPLOY_KEY_ENV, TEST_PRIVATE_KEY)
        .arg("--config")
        .arg(&config)
        .args([
            "deployment",
            "rollout",
            "deploy",
            "--id",
            "mock-rollout",
            "--slot",
            "blue",
            "--input",
            graph_path.to_str().unwrap(),
            "--key-env",
            DEPLOY_KEY_ENV,
            "--state",
            state_arg,
            "--json",
        ])
        .output()
        .unwrap();
    assert!(!deploy.status.success());
    assert!(
        String::from_utf8_lossy(&deploy.stderr).contains("mock backend"),
        "{}",
        String::from_utf8_lossy(&deploy.stderr)
    );
    assert_eq!(
        std::fs::read(&state).unwrap(),
        before,
        "refused mock deploy must not add a receipt to state"
    );
    let after: RolloutState = serde_json::from_slice(&std::fs::read(&state).unwrap()).unwrap();
    assert!(after.rollouts[0].slots.is_empty());
}
