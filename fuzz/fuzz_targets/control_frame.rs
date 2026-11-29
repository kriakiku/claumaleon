#![no_main]

use claumaleon_control::{decode_request, decode_response, encode_request, encode_response};
use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(request) = decode_request(data) {
        let line = encode_request(&request);
        assert_eq!(decode_request(&line[..line.len() - 1]), Ok(request));
    }
    if let Ok(response) = decode_response(data) {
        let line = encode_response(&response);
        assert_eq!(decode_response(&line[..line.len() - 1]), Ok(response));
    }
});
