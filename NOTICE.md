# Third-Party Notices and Acknowledgements

Newborg Win Utils is licensed under the MIT License (see [LICENSE](LICENSE)).

## Adapted Code

- **Screenshot aspect ratio, window size presets, and window frame calculation**  
  Adapted from [MacScreenshot](https://github.com/knybbe/MacScreenshot) (commit `cf35b00`) via
  [Newborg Mac Utils](https://github.com/knybbe/newborg-mac-utils).  
  Copyright (c) 2026 knybbe — MIT License.

## Open-Source Dependencies

Newborg Win Utils is built with Rust and open-source crates governed solely by permissive
licences (MIT, Apache-2.0, BSD-2-Clause, BSD-3-Clause, ISC, Zlib, Unicode-3.0, BSL-1.0, CC0-1.0),
enforced via `deny.toml` and `cargo deny check licenses`.

Key direct dependencies:
- `windows`, `windows-core`, `windows-reactor` — Copyright (c) Microsoft Corporation (MIT OR Apache-2.0)
- `serde`, `serde_json` — MIT OR Apache-2.0
- `uuid` — Apache-2.0 OR MIT
- `log` — MIT OR Apache-2.0
- `embed-resource` — MIT
- `proptest` (dev-dependency only) — MIT OR Apache-2.0
