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
        // In local/mock context, since Node URL is "mock", it should be "healthy" or fallback
        assert!(runtime_info.status == "healthy" || runtime_info.status == "unreachable");

        let simulate_res = adapter
            .simulate_contract(&[], serde_json::Value::Null)
            .unwrap();
        assert!(simulate_res["success"].as_bool().unwrap());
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
        let attestations = client.list_attestations(Some("bitcoin")).unwrap();
        assert_eq!(attestations[0]["chain_id"], "bitcoin");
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
}
