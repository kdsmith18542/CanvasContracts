#[cfg(test)]
mod adapter_tests {
    use canvas_contracts::{
        adapter::{
            create_chrononode_client, BaaLSAdapter, ChronoNodeClient, HttpChronoNodeClient,
            LedgerAdapter, MockChronoNodeClient,
        },
        config::Config,
    };
    use std::io::{Read, Write};
    use std::net::TcpListener;

    /// Serves one HTTP response and returns the raw request.
    fn one_shot_server(response_body: &'static str) -> (String, std::thread::JoinHandle<String>) {
        one_shot_response("200 OK", response_body)
    }

    fn one_shot_response(
        status: &'static str,
        response_body: &'static str,
    ) -> (String, std::thread::JoinHandle<String>) {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let handle = std::thread::spawn(move || {
            let (mut stream, _) = listener.accept().unwrap();
            let mut buffer = Vec::new();
            let mut chunk = [0u8; 1024];
            loop {
                let n = stream.read(&mut chunk).unwrap_or(0);
                if n == 0 {
                    break;
                }
                buffer.extend_from_slice(&chunk[..n]);
                if buffer.windows(4).any(|window| window == b"\r\n\r\n") {
                    let text = String::from_utf8_lossy(&buffer).to_string();
                    let headers_end = text.find("\r\n\r\n").map(|i| i + 4).unwrap_or(text.len());
                    let content_length = text[..headers_end]
                        .lines()
                        .find_map(|line| {
                            let lower = line.to_ascii_lowercase();
                            lower
                                .strip_prefix("content-length:")
                                .and_then(|value| value.trim().parse::<usize>().ok())
                        })
                        .unwrap_or(0);
                    while buffer.len() < headers_end + content_length {
                        let n = stream.read(&mut chunk).unwrap_or(0);
                        if n == 0 {
                            break;
                        }
                        buffer.extend_from_slice(&chunk[..n]);
                    }
                    break;
                }
            }
            let response = format!(
                "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{}",
                response_body.len(),
                response_body
            );
            stream.write_all(response.as_bytes()).unwrap();
            String::from_utf8_lossy(&buffer).to_string()
        });
        (format!("http://{}", addr), handle)
    }

    #[test]
    fn test_baals_adapter_creation_and_routing() {
        let mut config = Config::default();
        config.baals.node_url = "mock".to_string();

        let adapter = BaaLSAdapter::new(&config).unwrap();
        let runtime_info = adapter.validate_runtime().unwrap();
        assert_eq!(runtime_info.name, "BaaLS");
        // The in-memory mock talks to no node, so it is never reported healthy.
        assert_eq!(runtime_info.status, "mock");

        // Local simulation runs the real sandbox: an empty module is refused.
        assert!(adapter
            .simulate_contract(&[], serde_json::Value::Null)
            .is_err());

        // Operations the BaaLS HTTP API lacks fail instead of reporting success.
        assert!(adapter
            .query_contract("contract", "balance_of", vec![serde_json::json!("alice")])
            .is_err());
        assert!(adapter
            .subscribe_events(vec!["events".to_string()])
            .is_err());
    }

    #[test]
    fn test_baals_adapter_simulates_compiled_contract() {
        let mut config = Config::default();
        config.baals.node_url = "mock".to_string();
        let adapter = BaaLSAdapter::new(&config).unwrap();

        let graph: canvas_contracts::types::VisualGraph = serde_json::from_str(
            &std::fs::read_to_string("tests/fixtures/storage_rw.json").unwrap(),
        )
        .unwrap();
        let wasm = canvas_contracts::compiler::Compiler::new(&config)
            .unwrap()
            .compile(&graph)
            .unwrap()
            .wasm_bytes;

        let result = adapter
            .simulate_contract(&wasm, serde_json::json!({}))
            .unwrap();
        assert_eq!(result["success"], true);
        assert_eq!(result["local_simulation"], true);
        assert!(result["gas_used"].as_u64().unwrap() > 0);
    }

    #[test]
    fn test_chrononode_mock_client() {
        let client = MockChronoNodeClient;

        let block = client.get_block("test-chain", 10).unwrap();
        assert_eq!(block["chain_id"], "test-chain");
        assert_eq!(block["height"], 10);

        let range = client.get_block_range("test-chain", 1, 5).unwrap();
        assert!(range.is_array());
        assert_eq!(range[0]["height"], 1);

        let proof = client.get_proof("test-chain", 10).unwrap();
        assert_eq!(proof["height"], 10);
        assert_eq!(proof["root"], "0xroot");

        let is_valid = client.verify_proof(serde_json::json!({})).unwrap();
        assert!(is_valid);

        let txs_sender = client.get_tx_by_sender("test-chain", "0xsender").unwrap();
        assert!(txs_sender.is_array());
        assert_eq!(txs_sender[0]["sender"], "0xsender");

        let txs_recipient = client
            .get_tx_by_recipient("test-chain", "0xrecipient")
            .unwrap();
        assert!(txs_recipient.is_array());
        assert_eq!(txs_recipient[0]["recipient"], "0xrecipient");

        let events = client.get_events("test-chain", "Transfer").unwrap();
        assert!(events.is_array());
        assert_eq!(events[0]["type"], "Transfer");

        let checkpoint = client.get_checkpoint("mock-0-999").unwrap();
        assert_eq!(checkpoint["checkpoint_id"], "mock-0-999");
        let last_seen = client
            .get_address_last_seen("bitcoin", "bc1qexample")
            .unwrap();
        assert_eq!(last_seen["address"], "bc1qexample");
        let dormancy = client
            .get_address_dormancy("bitcoin", "bc1qexample")
            .unwrap();
        assert_eq!(dormancy["status"], "active");
        let evidence = client
            .get_address_evidence("bitcoin", "bc1qexample")
            .unwrap();
        assert!(evidence["evidence"].is_array());
        let attestations = client.list_attestations("bitcoin").unwrap();
        assert_eq!(attestations[0]["chain_id"], "bitcoin");
        let chains = client.list_chains(None, None).unwrap();
        assert_eq!(chains[0]["chain_id"], "mock");
        let by_hash = client.get_block_by_hash("bitcoin", "00abc").unwrap();
        assert_eq!(by_hash["block_hash"], "00abc");
        let anchor = client.get_checkpoint_anchor("bitcoin", 7).unwrap();
        assert_eq!(anchor["arweave_tx_id"], "mock-anchor-7");
        let submitted = client
            .submit_attestation("bitcoin", "bc1qexample", Some("0xabc"), Some("key"))
            .unwrap();
        assert_eq!(submitted["status"], "mock");
        let sp1 = client
            .get_sp1_proof("bc1qexample", Some("0xabc"), false, Some("key"))
            .unwrap();
        assert_eq!(sp1["proof_type"], "sp1_groth16");
        assert!(client
            .verify_sp1_proof("proof", "inputs", false, Some("key"))
            .unwrap());
        let proof = client
            .get_dormancy_proof("bitcoin", "bc1qexample", Some("0xabc"), Some("key"))
            .unwrap();
        assert_eq!(proof["address"], "bc1qexample");
    }

    #[test]
    fn http_chrononode_verify_proof_wraps_proof_json_and_checks_payload() {
        let (url, handle) = one_shot_server(r#"{"valid":true}"#);
        let client = HttpChronoNodeClient::new(url);
        let valid = client
            .verify_proof(serde_json::json!({"height": 7, "root": "abc"}))
            .unwrap();
        assert!(valid);
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /v1/proofs/verify "), "{request}");
        assert!(request.contains("\"proof_json\""), "{request}");
        assert!(request.contains("\"height\":7"), "{request}");

        let (url, handle) = one_shot_server(r#"{"valid":false}"#);
        let client = HttpChronoNodeClient::new(format!("{url}/"));
        assert!(!client.verify_proof(serde_json::json!({})).unwrap());
        let request = handle.join().unwrap();
        assert!(request.starts_with("POST /v1/proofs/verify "), "{request}");
    }

    #[test]
    fn http_chrononode_dormancy_proof_sends_wallet_and_api_key() {
        let (url, handle) = one_shot_server(r#"{"chain_id":"bitcoin","address":"bc1qexample"}"#);
        let client = HttpChronoNodeClient::new(url);
        let proof = client
            .get_dormancy_proof("bitcoin", "bc1qexample", Some("0xabc"), Some("secret"))
            .unwrap();
        assert_eq!(proof["chain_id"], "bitcoin");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with(
                "GET /v1/chains/bitcoin/addresses/bc1qexample/dormancy/proof?evm_wallet=0xabc "
            ),
            "{request}"
        );
        assert!(
            request.to_ascii_lowercase().contains("x-api-key: secret"),
            "{request}"
        );
    }

    #[test]
    fn http_chrononode_reports_transport_and_http_errors() {
        let (url, handle) = one_shot_response("404 Not Found", r#"{"error":"not found"}"#);
        let client = HttpChronoNodeClient::new(url);
        let error = client.get_checkpoint("missing").unwrap_err().to_string();
        assert!(error.contains("returned HTTP 404"), "{error}");
        assert!(error.contains("not found"), "{error}");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/checkpoints/missing "),
            "{request}"
        );

        let unreachable = HttpChronoNodeClient::new("http://127.0.0.1:1".to_string());
        let error = unreachable.get_checkpoint("none").unwrap_err().to_string();
        assert!(error.contains("checkpoint query failed"), "{error}");
    }

    #[test]
    fn test_create_chrononode_client_routing() {
        let mut config = Config::default();
        config.baals.node_url = "mock".to_string();

        let client = create_chrononode_client(&config).unwrap();
        let block = client.get_block("local-chain", 42).unwrap();
        assert_eq!(block["height"], 42);

        // When node URL is not mock/empty, it should create HttpChronoNodeClient
        config.baals.node_url = "http://127.0.0.1:8080".to_string();
        let client = create_chrononode_client(&config).unwrap();
        // Since we aren't running a live server in test, we don't execute query but check routing
        assert!(client.get_block("local-chain", 42).is_err());

        // An explicit ChronoNode API URL takes precedence over baals.node_url.
        config.chrononode.api_url = Some("mock".to_string());
        let client = create_chrononode_client(&config).unwrap();
        assert_eq!(client.get_block("local-chain", 42).unwrap()["height"], 42);

        let (url, handle) = one_shot_server(r#"{"chain_id":"local-chain","height":42}"#);
        config.chrononode.api_url = Some(url);
        let client = create_chrononode_client(&config).unwrap();
        let block = client.get_block("local-chain", 42).unwrap();
        assert_eq!(block["height"], 42);
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/chains/local-chain/blocks/42 "),
            "{request}"
        );
    }

    #[test]
    fn http_chrononode_unwraps_proof_envelopes() {
        let (url, handle) = one_shot_server(
            r#"{"proof":{"version":"chrononode-proof-v1","chain_id":"luckylode","height":0}}"#,
        );
        let client = HttpChronoNodeClient::new(url);
        let proof = client.get_proof("luckylode", 0).unwrap();
        assert_eq!(proof["height"], 0);
        assert_eq!(proof["chain_id"], "luckylode");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/chains/luckylode/proofs/block/0 "),
            "{request}"
        );

        let (url, handle) = one_shot_server(
            r#"{"proof":{"version":"chrononode:dormancy:v1","chain_id":"bitcoin","address":"bc1qexample","dormant_since_block":1,"current_block":2,"threshold_blocks":1}}"#,
        );
        let client = HttpChronoNodeClient::new(url);
        let proof = client
            .get_dormancy_proof("bitcoin", "bc1qexample", Some("0xabc"), Some("secret"))
            .unwrap();
        assert_eq!(proof["address"], "bc1qexample");
        assert_eq!(proof["threshold_blocks"], 1);
        let request = handle.join().unwrap();
        assert!(
            request.starts_with(
                "GET /v1/chains/bitcoin/addresses/bc1qexample/dormancy/proof?evm_wallet=0xabc "
            ),
            "{request}"
        );
        assert!(request.to_ascii_lowercase().contains("x-api-key: secret"));

        let (url, handle) = one_shot_server(
            r#"{"proof":{"version":"chrononode:dormancy:v1","proof_type":"sp1_groth16","zk_proof":"abc","public_inputs":"def"}}"#,
        );
        let client = HttpChronoNodeClient::new(url);
        let proof = client
            .get_sp1_proof("bc1qexample", Some("0xabc"), true, Some("secret"))
            .unwrap();
        assert_eq!(proof["zk_proof"], "abc");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/proofs/bc1qexample/sp1?recipient=0xabc&mock=true "),
            "{request}"
        );
        assert!(request.to_ascii_lowercase().contains("x-api-key: secret"));
    }

    #[test]
    fn http_chrononode_new_query_endpoints_match_api_routes() {
        let (url, handle) = one_shot_server(r#"[{"chain_id":"luckylode"}]"#);
        let client = HttpChronoNodeClient::new(url);
        let chains = client.list_chains(Some(2), Some(5)).unwrap();
        assert_eq!(chains[0]["chain_id"], "luckylode");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/chains?page=2&per_page=5 "),
            "{request}"
        );

        let (url, handle) = one_shot_server(r#"{"block_hash":"abc"}"#);
        let client = HttpChronoNodeClient::new(url);
        let block = client.get_block_by_hash("bitcoin", "0000abc").unwrap();
        assert_eq!(block["block_hash"], "abc");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/chains/bitcoin/blocks/hash/0000abc "),
            "{request}"
        );

        let (url, handle) =
            one_shot_server(r#"{"chain_id":"bitcoin","height":10,"arweave_tx_id":"anchor"}"#);
        let client = HttpChronoNodeClient::new(url);
        let anchor = client.get_checkpoint_anchor("bitcoin", 10).unwrap();
        assert_eq!(anchor["arweave_tx_id"], "anchor");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/chains/bitcoin/checkpoints/10/anchor "),
            "{request}"
        );

        let (url, handle) = one_shot_server(r#"[{"chain_id":"bitcoin","status":"pending"}]"#);
        let client = HttpChronoNodeClient::new(url);
        let attestations = client.list_attestations("bitcoin").unwrap();
        assert_eq!(attestations[0]["status"], "pending");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/attestations?chain_id=bitcoin "),
            "{request}"
        );
    }

    #[test]
    fn http_chrononode_submit_attestation_and_verify_sp1() {
        let (url, handle) =
            one_shot_server(r#"{"status":"submitted","tx_hash":"0xdead","message":"ok"}"#);
        let client = HttpChronoNodeClient::new(url);
        let result = client
            .submit_attestation("bitcoin", "bc1qexample", Some("0xabc"), Some("secret"))
            .unwrap();
        assert_eq!(result["status"], "submitted");
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("POST /v1/attestations/submit "),
            "{request}"
        );
        assert!(request.to_ascii_lowercase().contains("x-api-key: secret"));
        assert!(request.contains("\"chain_id\":\"bitcoin\""));
        assert!(request.contains("\"evm_wallet\":\"0xabc\""));

        let (url, handle) = one_shot_server(r#"{"valid":true}"#);
        let client = HttpChronoNodeClient::new(url);
        let valid = client
            .verify_sp1_proof("proof", "inputs", true, Some("secret"))
            .unwrap();
        assert!(valid);
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("POST /v1/proofs/verify/sp1 "),
            "{request}"
        );
        assert!(request.to_ascii_lowercase().contains("x-api-key: secret"));
        assert!(request.contains("\"mock\":true"));
    }

    #[test]
    fn http_chrononode_encodes_special_path_and_query_characters() {
        let (url, handle) = one_shot_server(r#"{"chain_id":"a b/c"}"#);
        let client = HttpChronoNodeClient::new(url);
        let _ = client.get_block("a b/c", 1).unwrap();
        let request = handle.join().unwrap();
        assert!(
            request.starts_with("GET /v1/chains/a%20b%2Fc/blocks/1 "),
            "{request}"
        );

        let (url, handle) = one_shot_server(r#"{"ok":true}"#);
        let client = HttpChronoNodeClient::new(url);
        let _ = client
            .get_dormancy_proof("bitcoin", "bc1qexample", Some("0xabc&evil=1"), Some("k"))
            .unwrap();
        let request = handle.join().unwrap();
        assert!(request.contains("evm_wallet=0xabc%26evil%3D1"), "{request}");
    }
}
