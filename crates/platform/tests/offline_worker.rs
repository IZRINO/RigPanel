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
            [2, 0, 0, 2, 3],    // Trace in candidate check mode
            [2, 1, 0, 2, 4],    // reserved options bit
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
        assert!(tested.cases.iter().all(|case| case.outcome().is_ok()));
    }

    fn direct_fixture_uses_standard_targets_timing_and_clean_timeout() {
        let (manifest, _) = std::str::from_utf8(DEMO).unwrap().split_once("]]").unwrap();
        let manifest = manifest.replacen(
            "]\n",
            r#"
    { id = "audio.amplifier.mode", type = "choice", values = ["class_h", "class_ab"], access = "adjust", readback = "exact" },
    { id = "audio.mic.gain", type = "integer", unit = "decibel", min = -12, max = 12, step = 3, access = "adjust", readback = "exact" },
]
"#,
            1,
        );
        let fixture_source = format!(
            r#"{manifest}]]
local function frame(...) return buffer.fromstring(string.char(75, ...)) end
local function read_report(hid, report, matches)
    local result = hid.try_query(report, matches)
    if result == nil then
        result = hid.query(report, matches)
        if buffer.tostring(result) ~= buffer.tostring(hid.query(report, matches)) then
            rigpanel.err("invalid_response")
        end
    end
    return result
end
local function matches(_) return true end
local function read_byte(hid, report)
    return buffer.readu8(read_report(hid, report, matches), 1)
end
local function read_scalar(hid, opcode, size)
    return read_report(hid, frame(128, opcode), function(result)
        return buffer.readu8(result, 1) == 128
            and buffer.readu8(result, 2) == opcode
            and buffer.readu8(result, 3) == size
    end)
end
return {{
    read = function(hid, id)
        if id == "device.firmware_version" then
            return "0." .. tostring(read_byte(hid, frame(1)))
        end
        if id == "audio.device.volume" then
            return read_byte(hid, frame(2))
        end
        if id == "audio.amplifier.mode" then
            local value = buffer.readu8(read_scalar(hid, 0x1d, 0), 4)
            return value == 0 and "class_h" or "class_ab"
        end
        if id == "audio.mic.gain" then
            local word = buffer.readi16(read_scalar(hid, 0x02, 2), 4)
            if word % 256 ~= 0 then rigpanel.err("invalid_response") end
            return word / 256
        end
        return read_byte(hid, frame(3)) == 0 and "low" or "high"
    end,
    encode = function(id, value)
        if id == "audio.amplifier.mode" then
            return {{frame(1, 0x1d, 1, value == "class_ab" and 1 or 0)}}
        end
        if id == "audio.mic.gain" then
            local word = value * 256
            local report = frame(1, 0x02, 2, 0, 0)
            buffer.writei16(report, 4, word)
            return {{report, frame(1, 0x04)}}
        end
        local code = id == "audio.device.volume" and value or (value == "low" and 90 or 91)
        return {{{{ report = frame(code), after_ms = 20 }}}}
    end,
}}
"#
        );
        let response = |code: u8| format!("4b{code:02x}{}", "00".repeat(62));
        let query =
            |request, code| json!({"query": {"request": request, "replies": [response(code)]}});
        let steps = |request, initial, desired, written| {
            vec![
                query(request, initial),
                json!({"send": {"request": written, "after_ms": 20}}),
                json!({"clean_input_timeout": {"request": request}}),
                query(request, desired),
                query(request, desired),
            ]
        };
        let scalar = |request, prefix: &str| {
            json!({
                "query": {"request": request, "replies": [format!(
                    "{prefix}{}", "00".repeat(64 - prefix.len() / 2)
                )]}
            })
        };
        let amplifier = vec![
            scalar("4b801d", "4b801d0000"),
            json!({"send":{"request":"4b011d0101"}}),
            json!({"clean_input_timeout":{"request":"4b801d"}}),
            scalar("4b801d", "4b801d0001"),
            scalar("4b801d", "4b801d0001"),
        ];
        let microphone = vec![
            scalar("4b8002", "4b8002020000"),
            json!({"send":{"request":"4b01020200fd"}}),
            json!({"send":{"request":"4b0104"}}),
            json!({"clean_input_timeout":{"request":"4b8002"}}),
            scalar("4b8002", "4b80020200fd"),
            scalar("4b8002", "4b80020200fd"),
        ];
        let mut fixture = json!({
            "version": 2,
            "cases": [
                {"target": {"standard": "device.firmware_version"}, "before": {"firmware_version": "0.5"}, "exchanges": [query("4b01", 5)]},
                {"target": {"standard": "audio.device.volume"}, "before": {"integer": 20}, "write": {"integer": 25}, "reject": [{"integer": -1}], "exchanges": steps("4b02", 20, 25, "4b19")},
                {"target": {"standard": "audio.output.gain"}, "before": {"choice": "low"}, "write": {"choice": "high"}, "reject": [{"choice": "wrong"}], "exchanges": steps("4b03", 0, 1, "4b5b")},
                {"target": {"standard": "audio.amplifier.mode"}, "before": {"choice": "class_h"}, "write": {"choice": "class_ab"}, "reject": [{"choice": "wrong"}], "exchanges": amplifier},
                {"target": {"standard": "audio.mic.gain"}, "before": {"integer": 0}, "write": {"integer": -3}, "reject": [{"integer": -1}], "exchanges": microphone},
            ],
        });
        let run = |fixture: &Value| {
            reply(&request(
                [2, 1, 0, 2, 1],
                fixture_source.as_bytes(),
                &serde_json::to_vec(fixture).unwrap(),
            ))
        };
        let passed = run(&fixture);
        let cases = passed["result"]["tested"]["cases"].as_array().unwrap();
        assert_eq!(cases.len(), 5);
        assert!(
            cases
                .iter()
                .all(|case| case["outcome"] == json!({"Ok":null}))
        );
        assert!(
            passed["diagnostics"]["trace"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .any(|event| event["kind"]["event"] == "timeout")
        );
        let mut inconsistent = fixture.clone();
        inconsistent["cases"][3]["exchanges"][4] = scalar("4b801d", "4b801d00010001");
        inconsistent["cases"][4]["exchanges"][5] = scalar("4b8002", "4b80020200fa");
        let report = run(&inconsistent);
        for (index, id, expected) in [(3, "audio.amplifier.mode", 1), (4, "audio.mic.gain", 2)] {
            assert_eq!(
                report["result"]["tested"]["cases"][index]["outcome"],
                json!({"Err":{"phase":"readback", "error":"invalid_response"}})
            );
            let sends = report["diagnostics"]["trace"]["entries"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|entry| {
                    entry["capability"] == id
                        && entry["kind"]["operation"] == "send"
                        && entry["kind"]["submitted"] == true
                })
                .count();
            assert_eq!(sends, expected);
        }
        fixture["cases"][1]["exchanges"][1]["send"]["after_ms"] = json!(19);
        assert_eq!(
            run(&fixture)["result"]["tested"]["cases"][1]["outcome"]["Err"]["phase"],
            "write"
        );
        fixture["cases"][1]["target"] = json!({"plugin_setting": "gain"});
        assert_eq!(run(&fixture)["result"]["failed"], "fixture");
    }

    const CASES: &[(&str, &str, fn())] = &[
        (
            "v2_and_legacy",
            "RGP0 v2 and legacy rejection",
            v2_and_legacy,
        ),
        (
            "rejects_invalid_headers_and_sections",
            "malformed RGP0 v2 header and payload boundaries",
            rejects_invalid_headers_and_sections,
        ),
        (
            "upload_boundaries",
            "RGP0 maximum package and fixture upload",
            upload_boundaries,
        ),
        (
            "max_shape_result_survives_large_reports_and_escaping",
            "RGP0 max-shaped result and bounded diagnostics",
            max_shape_result_survives_large_reports_and_escaping,
        ),
        (
            "check_and_test_keep_both_files_frozen",
            "RGP0 check and test keep the package and fixture frozen",
            check_and_test_keep_both_files_frozen,
        ),
        (
            "direct_fixture_uses_standard_targets_timing_and_clean_timeout",
            "RGP0 standard direct targets, fake timing and clean timeout",
            direct_fixture_uses_standard_targets_timing_and_clean_timeout,
        ),
    ];

    struct RunnerArgs {
        list: bool,
        exact: bool,
        ignored: bool,
        filters: Vec<String>,
    }

    fn parse_runner_args(mut args: impl Iterator<Item = String>) -> Result<RunnerArgs, String> {
        let mut parsed = RunnerArgs {
            list: false,
            exact: false,
            ignored: false,
            filters: Vec::new(),
        };
        while let Some(arg) = args.next() {
            match arg.as_str() {
                "--list" => parsed.list = true,
                "--exact" => parsed.exact = true,
                "--ignored" => parsed.ignored = true,
                "--nocapture" | "--quiet" => {}
                "--test-threads" => {
                    let count = args
                        .next()
                        .ok_or_else(|| "missing value for --test-threads".to_owned())?;
                    if !count.parse::<usize>().is_ok_and(|n| n > 0) {
                        return Err(format!("invalid --test-threads value: {count}"));
                    }
                }
                other
                    if other
                        .strip_prefix("--test-threads=")
                        .is_some_and(|n| n.parse::<usize>().is_ok_and(|n| n > 0)) => {}
                other if other.starts_with("--") => {
                    return Err(format!("unsupported test runner argument: {other}"));
                }
                _ => parsed.filters.push(arg),
            }
        }
        Ok(parsed)
    }

    fn matches_filter(name: &str, args: &RunnerArgs) -> bool {
        args.filters.is_empty()
            || args.filters.iter().any(|filter| {
                if args.exact {
                    name == filter
                } else {
                    name.contains(filter)
                }
            })
    }

    pub fn main() -> ExitCode {
        if let Some(code) = rigpanel_platform::worker_entry() {
            return code;
        }
        let args = match parse_runner_args(std::env::args().skip(1)) {
            Ok(args) => args,
            Err(error) => {
                eprintln!("{error}");
                return ExitCode::FAILURE;
            }
        };
        if args.ignored {
            return ExitCode::SUCCESS;
        }
        let selected: Vec<_> = CASES
            .iter()
            .copied()
            .filter(|(name, _, _)| matches_filter(name, &args))
            .collect();
        if args.list {
            for (name, _, _) in selected {
                println!("{name}: test");
            }
            return ExitCode::SUCCESS;
        }
        let mut passed = 0usize;
        let mut failed = 0usize;
        for (name, description, test) in selected {
            match std::panic::catch_unwind(std::panic::AssertUnwindSafe(test)) {
                Ok(()) => {
                    passed += 1;
                    println!("passed: {name} ({description})");
                }
                Err(_) => {
                    failed += 1;
                    eprintln!("failed: {name} ({description})");
                }
            }
        }
        let status = if failed == 0 { "ok" } else { "FAILED" };
        println!("test result: {status}. {passed} passed; {failed} failed");
        if failed == 0 {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        }
    }
}

#[cfg(windows)]
fn main() -> std::process::ExitCode {
    suite::main()
}

#[cfg(not(windows))]
fn main() {}
