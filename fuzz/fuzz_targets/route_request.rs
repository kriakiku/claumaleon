#![no_main]

use claumaleon_route::{AdvisorMode, AuthScheme, Provider, request_model, route};
use http::{HeaderMap, HeaderValue, header};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|input: &[u8]| {
    let Some((&mode, data)) = input.split_first() else {
        return;
    };
    let _ = request_model(data);
    let advisor = match mode % 3 {
        0 => AdvisorMode::Pass,
        1 => AdvisorMode::Emulate,
        _ => AdvisorMode::Drop,
    };
    let provider = Provider {
        url: "https://relay.example.com".into(),
        auth: AuthScheme::Bearer,
        models: [("claude-opus-5-5".to_owned(), "vendor/opus".to_owned())].into(),
        drop_tools: vec!["advisor_".into()],
        drop_betas: vec!["advisor-tool-".into()],
        advisor,
        price_percent: 100,
    };
    let mut headers = HeaderMap::new();
    headers.insert(
        header::AUTHORIZATION,
        HeaderValue::from_static("Bearer sk-ant-oat01-fuzz"),
    );
    if let Ok(r) = route(&provider, "pk-fuzz", "/v1/messages", &headers, data) {
        assert!(
            r.headers
                .values()
                .all(|v| v.as_bytes() != b"Bearer sk-ant-oat01-fuzz")
        );
        if !r.body.is_empty() {
            let v: serde_json::Value = serde_json::from_slice(&r.body).expect("output is JSON");
            assert!(v.get("data_flow").is_none() && v.get("diagnostics").is_none());
        }
    }
});
