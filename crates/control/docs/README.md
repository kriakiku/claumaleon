# claumaleon-control

The control protocol between the daemon and its clients (the menu bar app and the CLI): one JSON object per line over a Unix socket, `"v": 1` in every frame.

Requests (`Request`, field `op`): `status`, `switch {target}`, `put_provider {id, provider}`, `remove_provider {id}`, `set_routes {routes}`, `set_key {id, key}`, `delete_key {id}`, `connect_claude {enabled}`, `usage {since_ms}` (read-only).

Responses: `{"v":1,"ok":true,"status":{active, routes, providers:[{id, url, auth, models?, drop_tools?, drop_betas?, advisor?, price_percent?, has_key}], proxy_url, ca_cert, claude:{connected, conflicts, problem?}, version}}` or, for `usage`, `{"v":1,"ok":true,"usage":{…claumaleon_usage::Report}}`, or `{"v":1,"ok":false,"error":{code, message}}`, codes `bad_request`, `invalid_config`, `unknown_provider`, `in_use`, `no_key`, `secrets`, `storage`, `busy`, `claude_settings`.

Guarantees: requests over `MAX_FRAME` (64 KiB) and responses over `MAX_RESPONSE_FRAME` (4 MiB) are refused before parsing; another version is `ControlError::Version`; ids, targets and patterns are validated by `claumaleon-route` while decoding; `ApiKey` is 1 to 4096 bytes of visible ASCII, wiped on drop, hidden from `Debug`; no response carries a key.

The Swift side is `apps/menubar/Sources/Claumaleon/Control.swift`; change both together. Fuzz target: `control_frame`.
