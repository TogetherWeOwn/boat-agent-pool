use boat_agent_pool::{Placement, Snapshot};
use serde_json::{Value, json};
use std::io::Write;
use std::process::{Command, Output, Stdio};

const READY: &str = include_str!("fixtures/ready.json");
const BLOCKED: &str = include_str!("fixtures/blocked.json");

fn run(input: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_boat-agent-pool"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child
        .stdin
        .take()
        .unwrap()
        .write_all(input.as_bytes())
        .unwrap();
    child.wait_with_output().unwrap()
}

fn report(input: &str) -> Value {
    let output = run(input);
    assert!(output.status.success());
    assert!(output.stderr.is_empty());
    serde_json::from_slice(&output.stdout).unwrap()
}

#[test]
fn selects_idle_ready_and_running_hosts_with_spare_capacity() {
    let mut data: Value = serde_json::from_str(READY).unwrap();
    data["hosts"][0]["limit"] = json!(12);
    for state in ["idle", "ready", "running"] {
        data["hosts"][0]["state"] = json!(state);
        assert_eq!(
            report(&data.to_string()),
            json!({
                "placement":{"kind":"host","id":"a"},
                "hosts":[{"id":"a","state":"ready"}]
            }),
            "{state}"
        );
    }
}

#[test]
fn archived_and_unknown_hosts_stay_ineligible_with_spare_capacity() {
    let mut data: Value = serde_json::from_str(READY).unwrap();
    data["hosts"][0]["limit"] = json!(12);
    for (state, reason) in [("archived", "stopped"), ("unknown", "unavailable")] {
        data["hosts"][0]["state"] = json!(state);
        assert_eq!(
            report(&data.to_string()),
            json!({
                "placement":{"kind":"wait","next_reset":null},
                "hosts":[{"id":"a","state":reason}]
            }),
            "{state}"
        );
    }
}

#[test]
fn local_wins_then_first_ready_alias_in_sorted_order() {
    let mut data = json!({
        "now":100, "local_available":true,
        "hosts":[
            {"id":"z","peer":"q","state":"running","agents":0,"limit":1,"reset":99},
            {"id":"b","peer":"p","state":"running","agents":1,"limit":2,"reset":100},
            {"id":"a","peer":"r","state":"running","agents":0,"limit":0,"reset":null}
        ],
        "peers":[{"id":"q","reachable":true},{"id":"p","reachable":true},{"id":"r","reachable":true}]
    });
    let local: Snapshot = serde_json::from_value(data.clone()).unwrap();
    assert_eq!(local.inventory().placement, Placement::Local);
    data["local_available"] = json!(false);
    let result = report(&data.to_string());
    assert_eq!(
        result,
        json!({
            "placement":{"kind":"host","id":"b"},
            "hosts":[{"id":"a","state":"busy"},{"id":"b","state":"ready"},{"id":"z","state":"ready"}]
        })
    );
    data["hosts"].as_array_mut().unwrap().reverse();
    data["peers"].as_array_mut().unwrap().reverse();
    assert_eq!(report(&data.to_string()), result);
}

#[test]
fn explains_each_blocker_and_waits_for_the_earliest_reset() {
    let expected = json!({
        "placement":{"kind":"wait","next_reset":101},
        "hosts":[
            {"id":"a","state":"stopped"},
            {"id":"b","state":"stale_link"},
            {"id":"c","state":"unreachable"},
            {"id":"d","state":"busy"},
            {"id":"e","state":"unknown_capacity"},
            {"id":"f","state":"unavailable"},
            {"id":"g","state":"duplicate_host"},
            {"id":"h","state":"duplicate_peer"},
            {"id":"i","state":"shared_peer"},
            {"id":"j","state":"shared_peer"},
            {"id":"k","state":"reset_wait","until":200},
            {"id":"l","state":"reset_wait","until":101}
        ]
    });
    for state in ["idle", "ready", "running"] {
        assert_eq!(
            report(&BLOCKED.replace("running", state)),
            expected,
            "{state}"
        );
    }
    let mut data: Value = serde_json::from_str(BLOCKED).unwrap();
    data["hosts"].as_array_mut().unwrap().reverse();
    data["peers"].as_array_mut().unwrap().reverse();
    assert_eq!(report(&data.to_string()), expected);
}

#[test]
fn waits_without_a_deadline_when_no_host_is_configured() {
    assert_eq!(
        report(r#"{"now":100,"local_available":false,"hosts":[],"peers":[]}"#),
        json!({"placement":{"kind":"wait","next_reset":null},"hosts":[]})
    );
}

#[test]
fn rejects_malformed_snapshots_without_printing_input() {
    for invalid in [
        "private-value".to_owned(),
        READY.replace("\"a\"", "\"private.example\""),
        READY.replace("\"p\"", "\"private/peer\""),
        READY.replace("\"agents\":0,", ""),
        READY.replace(",\"reset\":null", ""),
        READY.replace("\"agents\":0", "\"agents\":-1"),
        READY.replace("\"limit\":1", "\"limit\":1,\"limit\":2"),
        READY.replace("\"now\":100", "\"now\":100,\"private-value\":true"),
        READY.replace(r#"{"id":"p","reachable":true}"#, r#"["p",true]"#),
        r#"[100,true,[],[]]"#.to_owned(),
        format!("{READY}{READY}"),
    ] {
        let output = run(&invalid);
        assert!(!output.status.success(), "accepted {invalid}");
        assert!(output.stdout.is_empty());
        assert_eq!(output.stderr, b"invalid inventory snapshot\n");
    }
}
