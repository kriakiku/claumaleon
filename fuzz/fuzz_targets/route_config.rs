#![no_main]

use libfuzzer_sys::fuzz_target;

fuzz_target!(|data: &[u8]| {
    if let Ok(text) = std::str::from_utf8(data)
        && let Ok(config) = claumaleon_route::Config::parse(text)
    {
        assert_eq!(
            claumaleon_route::Config::parse(&config.to_toml()).as_ref(),
            Ok(&config)
        );
        for model in text.lines().take(16) {
            let _ = claumaleon_route::resolve(&config, Some(model));
        }
    }
});
