//! Exercise RGP0 through the Windows host and the actual platform worker route.
#[cfg(windows)]
mod suite {
    use rigpanel_platform::plugin_management::{
        LogLevel, OfflineOptions, OfflineResult, OfflineSnapshot,
    };
    use rigpanel_plugin_host::{self as host, HostError};
    use serde_json::{Value, json};
    use std::{fs, process::ExitCode, time::Duration};

    const DEADLINE: Duration = Duration::from_secs(8);
    const DEMO: &[u8] = include_bytes!("../../../plugins/examples/pureaural-demo.rgp.luau");
    const FIXTURE: &[u8] = include_bytes!("../../../plugins/examples/pureaural-demo.fixture.json");

    fn request(prefix: [u8; 5], package: &[u8], fixture: &[u8]) -> Vec<u8> {
        let mut body = prefix.to_vec();
        body.extend_from_slice(&u32::try_from(package.len()).unwrap().to_le_bytes());
        body.extend_from_slice(package);
        body.extend_from_slice(fixture);
        body
    }

    fn reply(body: &[u8]) -> Value {
        let text = host::offline(body, DEADLINE).unwrap();
        assert!(text.len() <= 32_768);
        let result: Value = serde_json::from_str(&text).unwrap();
        assert_eq!(result["version"], 2);
        result
    }

    fn v2_and_legacy() {
        let result = reply(&request([2, 0, 0, 2, 0], DEMO, &[]));
        assert!(result["result"]["checked"]["plugin_id"].is_string());
        assert!(result["diagnostics"].is_object());
        for (mode, fixture) in [(0, &b""[..]), (1, &b"{}"[..])] {
            let mut legacy = vec![mode, 0];
            legacy.extend_from_slice(&u32::try_from(DEMO.len()).unwrap().to_le_bytes());
            legacy.extend_from_slice(DEMO);
            legacy.extend_from_slice(fixture);
            assert!(
                matches!(
                    host::offline(&legacy, DEADLINE),
                    Err(HostError::OperationFailed)
                ),
                "legacy mode {mode} accepted"
            );
        }
    }

    fn rejects_invalid_headers_and_sections() {
        for prefix in [
            [3, 0, 0, 2, 0],    // unsupported version
            [2, 2, 0, 2, 0],    // bad mode
            [2, 0, 2, 2, 0],    // bad format
            [2, 0, 0, 5, 0],    // bad level
            [2, 0, 0, 2, 1],    // Trace in check mode
            [2, 1, 0, 2, 2],    // reserved options bit
            [2, 1, 0, 2, 0xff], // known and reserved bits combined
        ] {
            assert!(matches!(
                host::offline(&request(prefix, DEMO, &[]), DEADLINE),
                Err(HostError::OperationFailed)
            ));
        }
        let check = [2, 0, 0, 2, 0];
        let mut short_package = request(check, DEMO, &[]);
        short_package.pop();
        for body in [
            &check[..],
            &short_package,
            &request(check, DEMO, b"unexpected check payload"),
        ] {
            assert!(matches!(
                host::offline(body, DEADLINE),
                Err(HostError::OperationFailed)
            ));
        }
        let bad_fixture = reply(&request([2, 1, 0, 2, 0], DEMO, &[]));
        assert_eq!(bad_fixture["result"]["failed"], "fixture");
    }

    fn upload_boundaries() {
        let mut package = [DEMO, b"\n--"].concat();
        let mut fixture = FIXTURE.to_vec();
        package.resize(4 * 1024 * 1024, b'x');
        fixture.resize(512 * 1024, b' ');
        let test = [2, 1, 0, 4, 0];
        let result = reply(&request(test, &package, &fixture));
        let cases = result["result"]["tested"]["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 3);
        assert!(
            cases
                .iter()
                .all(|case| case["outcome"] == json!({"Ok": null}))
        );

        fixture.push(b' ');
        assert!(matches!(
            host::offline(&request(test, DEMO, &fixture), DEADLINE),
            Err(HostError::OperationFailed)
        ));
        fixture.pop();
        package.push(b'x');
        assert!(matches!(
            host::offline(&request(test, &package, &fixture), DEADLINE),
            Err(HostError::OperationFailed)
        ));
    }

    fn max_shape_result_survives_large_reports_and_escaping() {
        let (manifest, _) = std::str::from_utf8(DEMO).unwrap().split_once("]]").unwrap();
        let manifest = manifest
            .replacen(
                "]\n",
                r#"
    { id = "audio.device.mute", type = "bool", access = "read", readback = "exact" },
    { id = "audio.amplifier.mode", type = "choice", values = ["class_h", "class_ab"], access = "read", readback = "exact" },
    { id = "audio.digital_filter", type = "choice", values = ["fast_ll"], access = "read", readback = "exact" },
    { id = "audio.mic.gain", type = "integer", unit = "decibel", min = -12, max = 12, step = 1, access = "read", readback = "exact" },
    { id = "audio.channel_balance", type = "integer", unit = "percent", min = -50, max = 50, step = 1, access = "read", readback = "exact" },
    { id = "audio.eq.peq", type = "peq", access = "read", readback = "exact" },
]
"#,
                1,
            )
            .replace(
                "example.pureaural-demo",
                &format!("example.{}", "a".repeat(72)),
            )
            .replace("input_bytes = 64", "input_bytes = 4096")
            .replace("output_bytes = 64", "output_bytes = 4096");
        let package = format!(
            r#"{manifest}]]
local function noisy()
    return string.rep(string.char(0, 27, 92, 34, 9), 150)
end
for n = 1, 40 do rigpanel.log("error", noisy()) end
local function fail()
    error(noisy())
end
return {{
    read = function(hid, cap)
        if cap ~= "audio.device.volume" then fail() end
        local report = buffer.create(4096)
        buffer.writeu8(report, 0, 0x4b)
        for _ = 1, 27 do
            hid.query(report, function() return true end)
        end
        return 20
    end,
    encode = function() return {{}} end,
}}
"#
        );
        let frame = format!("4b{}", "00".repeat(4095));
        let mut exchanges = vec![json!({"query": {"request": frame, "replies": [frame]}}); 26];
        let different = format!("{}aa{}", &frame[..600], &frame[602..]);
        exchanges.push(json!({"query": {"request": different, "replies": []}}));
        let fixture = json!({
            "version": 1,
            "cases": [
                {"capability": "device.firmware_version", "before": {"firmware_version": "0.1"}, "exchanges": []},
                {"capability": "audio.device.volume", "before": {"integer": 20}, "write": {"integer": 25}, "exchanges": exchanges},
                {"capability": "audio.output.gain", "before": {"choice": "low"}, "write": {"choice": "high"}, "exchanges": []},
                {"capability": "audio.device.mute", "before": {"bool": false}, "exchanges": []},
                {"capability": "audio.amplifier.mode", "before": {"choice": "class_h"}, "exchanges": []},
                {"capability": "audio.digital_filter", "before": {"choice": "fast_ll"}, "exchanges": []},
                {"capability": "audio.mic.gain", "before": {"integer": 0}, "exchanges": []},
            ],
        });
        let body = request(
            [2, 1, 0, 0, 1],
            package.as_bytes(),
            &serde_json::to_vec(&fixture).unwrap(),
        );
        // Check wire bytes independently of how serde_json stores the parsed object.
        let report = reply(&body);
        let cases = report["result"]["tested"]["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 9);
        assert_eq!(
            report["result"]["tested"]["plugin_id"]
                .as_str()
                .unwrap()
                .len(),
            80
        );
        assert_eq!(
            cases[1]["outcome"],
            json!({"Err": {"phase": "read", "error": "invalid_response"}})
        );
        assert_eq!(
            cases[8]["outcome"],
            json!({"Err": {"phase": "fixture", "error": "invalid_descriptor"}})
        );
        let diagnostics = &report["diagnostics"];
        assert_eq!(diagnostics["truncated"], true);
        for (name, max_bytes, max_entries) in [
            ("trace", 16 * 1024, 96),
            ("logs", 4 * 1024, 32),
            ("errors", 4 * 1024, 4),
        ] {
            let slot = &diagnostics[name];
            assert!(serde_json::to_vec(slot).unwrap().len() <= max_bytes);
            let len = slot["entries"].as_array().unwrap().len();
            assert!(
                (1..=max_entries).contains(&len),
                "unexpected {name} count {len}"
            );
            assert_eq!(slot["truncated"], true, "{name}");
        }
        let events = diagnostics["trace"]["entries"].as_array().unwrap();
        let output = &events[0]["kind"]["frame"];
        assert_eq!(output["len"], 4096);
        assert_eq!(output["hex"].as_str().unwrap().len(), 512);
        assert_eq!(output["truncated"], true);
        let diff = events
            .iter()
            .find(|event| event["kind"]["event"] == "difference")
            .expect("first difference must survive truncation");
        assert_eq!(diff["kind"]["offset"], 300);
        assert_eq!(diff["kind"]["window_start"], 292);
        assert_eq!(diff["kind"]["actual_hex"], "00".repeat(17));
        assert_eq!(
            diff["kind"]["expected_hex"],
            format!("{}aa{}", "00".repeat(8), "00".repeat(8))
        );
    }

    fn check_and_test_keep_both_files_frozen() {
        let scratch = tempfile::tempdir().unwrap();
        let package = scratch.path().join("demo.rgp.luau");
        let fixture = scratch.path().join("demo.json");
        fs::write(&package, DEMO).unwrap();
        fs::write(&fixture, FIXTURE).unwrap();
        let snapshot = OfflineSnapshot::read(&package, Some(&fixture)).unwrap();
        assert!(matches!(
            snapshot.check(LogLevel::Debug, None).unwrap().result,
            OfflineResult::Checked(_)
        ));
        fs::write(&package, b"no manifest").unwrap();
        fs::write(&fixture, b"invalid JSON").unwrap();
        let OfflineResult::Tested(tested) = snapshot
            .test(OfflineOptions::default(), None)
            .unwrap()
            .result
        else {
            panic!("test read the edited files instead of the frozen inputs");
        };
        assert_eq!(tested.cases.len(), 3);
        assert!(tested.cases.iter().all(|case| case.outcome.is_ok()));
    }

    pub fn main() -> ExitCode {
        if let Some(code) = rigpanel_platform::worker_entry() {
            return code;
        }
        v2_and_legacy();
        println!("passed: RGP0 v2 and legacy rejection");
        rejects_invalid_headers_and_sections();
        println!("passed: malformed RGP0 v2 header and payload boundaries");
        upload_boundaries();
        println!("passed: RGP0 maximum package and fixture upload");
        max_shape_result_survives_large_reports_and_escaping();
        println!("passed: RGP0 max-shaped result and bounded diagnostics");
        check_and_test_keep_both_files_frozen();
        println!("passed: RGP0 check and test keep the package and fixture frozen");
        ExitCode::SUCCESS
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    suite::main()
}

#[cfg(not(windows))]
fn main() {}
